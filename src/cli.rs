//! The commands, and the contract they all share.

use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::fmt::Display;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{self, ExitCode};
use std::str::FromStr;

use clap::builder::NonEmptyStringValueParser;
use clap::{Args, Parser, Subcommand};
use serde::Serialize;
use serde_json::json;

use crate::background::{self, TimeLimit};
use crate::cleanup::{
    self, Basis, BranchOutcome, Checked, Entry, HookChoice, Outcome, Plan, Report, Scope,
};
use crate::clock::{self, Time};
use crate::config::Config;
use crate::daemon::{self, AlreadyRunning};
use crate::error::{Error, Kind};
use crate::forge::{ChecksState, Mergeability, PrState, PullRequest, Reviews};
use crate::forget::{self, Forgotten};
use crate::guess::{self, Guesses, Match, Named, Origin, Unmatched};
use crate::issue_branch;
use crate::links::{self, Linked, Target};
use crate::list::{self, Details, Issue, Listed, PrLookup, SourceRow};
use crate::open::{self, Request};
use crate::project;
use crate::records::{self, SessionRecorded};
use crate::refresh::{self, Due, Trigger};
use crate::session_link;
use crate::start;
use crate::wt::{Hook, Hooks, Wt};

/// The version of the contract between the binary and the Rex plugin.
const PROTOCOL: u32 = 1;

const EXIT_CODES: &str = "\
Exit codes:
  0  ok
  1  error
  2  usage
  6  protocol mismatch";

/// How the daemon exits when a newer moira wrote the state, so that systemd can
/// tell it from a crash and doesn't start it again.
const STATE_TOO_NEW: u8 = 7;

const DAEMON_EXIT_CODES: &str = "\
Exit codes:
  0  ok, also when another one is already running
  1  error, also when Rex isn't running or ends
  2  usage
  6  protocol mismatch
  7  a newer moira wrote the state";

/// Follows a piece of work from an Issue to a Worktree, its Tabs, its PR and its cleanup
#[derive(Parser)]
#[command(after_help = EXIT_CODES, disable_help_subcommand = true)]
struct Cli {
    #[command(subcommand)]
    command: Command,

    /// Print JSON on stdout, errors included
    #[arg(long, global = true)]
    json: bool,

    /// Fail unless moira speaks this protocol, for the Rex plugin
    // Read by `asked_protocol`. It is here for the help and to be accepted.
    #[arg(long = "protocol", value_name = "N", global = true)]
    _protocol: Option<u32>,
}

#[derive(Subcommand)]
enum Command {
    /// List every Project with its Worktrees, their PRs and my Issues, as last fetched, and the repos zoxide knows
    #[command(after_help = EXIT_CODES)]
    List {
        /// List only this Project, given by name or path
        #[arg(long, value_name = "PROJECT", value_parser = NonEmptyStringValueParser::new())]
        project: Option<String>,

        /// Answer from the cache alone, without asking `wt` or fetching what is old
        #[arg(long, hide = true)]
        cached: bool,

        /// Only say in `refresh_due` whether something is old, instead of fetching it
        #[arg(long, hide = true)]
        no_refresh: bool,
    },
    /// Fetch my Issues, and the Issues and PRs of the Worktrees now, and wait for them
    #[command(after_help = EXIT_CODES)]
    Refresh {
        /// Refresh only this Project, given by name or path
        #[arg(long, value_name = "PROJECT", value_parser = NonEmptyStringValueParser::new())]
        project: Option<String>,

        /// Fetch only what is old, from sources that are free and can take it. This is how `moira list` and the dashboard start it
        #[arg(long, hide = true)]
        if_old: bool,
    },
    /// Make or find the Worktree of an Issue or a branch
    #[command(after_help = EXIT_CODES)]
    Open {
        /// The key of an Issue, such as ENG-12 or '#42', or else a branch, which is created if it doesn't exist
        #[arg(value_name = "KEY|BRANCH", value_parser = NonEmptyStringValueParser::new())]
        target: String,

        /// Take the argument as a branch, even if it looks like a key
        #[arg(long)]
        as_branch: bool,

        /// The branch for the first Worktree of an Issue, instead of the suggested one
        #[arg(long, value_name = "BRANCH", conflicts_with = "as_branch", value_parser = NonEmptyStringValueParser::new())]
        branch: Option<String>,

        /// The Project, given by name or path, instead of the one moira runs in
        #[arg(long, value_name = "PROJECT", value_parser = NonEmptyStringValueParser::new())]
        project: Option<String>,

        /// Where a new branch starts, instead of the default branch
        #[arg(long, value_name = "BASE", value_parser = NonEmptyStringValueParser::new())]
        base: Option<String>,

        /// Run the project's worktrunk hooks, even those nobody approved
        #[arg(long, conflicts_with = "no_hooks")]
        approve_hooks: bool,

        /// Skip every worktrunk hook
        #[arg(long)]
        no_hooks: bool,

        /// Don't open a Tab for the Worktree
        #[arg(long)]
        no_tab: bool,

        /// Don't Start the Issue when its Worktree is new
        #[arg(long)]
        no_start: bool,
    },
    /// Move an Issue forward to its start state and assign it to me, without a Worktree
    #[command(after_help = EXIT_CODES)]
    Start {
        /// The key of the Issue, such as ENG-12 or '#42'
        #[arg(value_parser = NonEmptyStringValueParser::new())]
        key: String,

        /// The Project, given by name or path, instead of the one moira runs in, or each one that shares the Issue
        #[arg(long, value_name = "PROJECT", value_parser = NonEmptyStringValueParser::new())]
        project: Vec<String>,
    },
    /// Suggest a branch for the first Worktree of an Issue, for the Rex plugin
    #[command(after_help = EXIT_CODES)]
    Suggest {
        /// The key of the Issue, such as ENG-12 or '#42'
        #[arg(value_parser = NonEmptyStringValueParser::new())]
        key: String,

        /// The Project, given by name or path, instead of the one moira runs in, or each one that shares the Issue
        #[arg(long, value_name = "PROJECT", value_parser = NonEmptyStringValueParser::new())]
        project: Vec<String>,
    },
    /// Run a program without waiting for it, for the Rex plugin, and say which file gets its answer
    #[command(hide = true)]
    Background {
        /// Run it here, and put its answer in this file
        #[arg(long, value_name = "FILE", hide = true)]
        answer: Option<PathBuf>,

        /// Let it take over 10 minutes
        #[arg(long)]
        no_timeout: bool,

        /// The program and its arguments
        #[arg(last = true, required = true, value_name = "PROGRAM")]
        program: Vec<OsString>,
    },
    /// Store which Issue a Worktree is for
    #[command(after_help = EXIT_CODES)]
    Link {
        /// The key of the Issue, such as ENG-12 or '#42'
        #[arg(value_parser = NonEmptyStringValueParser::new(), required_unless_present = "guess")]
        key: Option<String>,

        /// Look for the Issues of all Worktrees without a stored link, and ask about each one found
        #[arg(long, conflicts_with_all = ["key", "branch"])]
        guess: bool,

        #[command(flatten)]
        target: TargetArgs,
    },
    /// Clear the stored Issue Link of a Worktree
    #[command(after_help = EXIT_CODES)]
    Unlink(TargetArgs),
    /// Remove the Worktrees that are finished, with their branches and Tabs, if nothing gets lost
    #[command(after_help = EXIT_CODES)]
    Cleanup {
        /// Remove the Worktrees of these branches, finished or not, instead of the finished ones
        #[arg(value_name = "BRANCH", value_parser = NonEmptyStringValueParser::new())]
        branches: Vec<String>,

        /// The Project, given by name or path, instead of the one moira runs in
        #[arg(long, value_name = "PROJECT", conflicts_with = "all", value_parser = NonEmptyStringValueParser::new())]
        project: Option<String>,

        /// Remove those of every Project
        #[arg(long)]
        all: bool,

        /// Only show what would be removed or kept, and why
        #[arg(long)]
        dry_run: bool,

        /// Remove without asking. This doesn't approve hooks
        #[arg(long, conflicts_with = "dry_run")]
        yes: bool,

        /// Run the projects' worktrunk hooks, even those nobody approved
        #[arg(long, conflicts_with = "no_hooks")]
        approve_hooks: bool,

        /// Skip every worktrunk hook
        #[arg(long)]
        no_hooks: bool,

        /// Decide by what the last refresh found out instead of fetching, for the dashboard
        #[arg(long, hide = true, requires = "dry_run")]
        cached: bool,

        /// Also say about the Worktrees that aren't finished whether they could be removed, for the dashboard
        #[arg(long, hide = true, requires = "dry_run", conflicts_with = "branches")]
        include_unfinished: bool,

        /// Leave out a branch without a Worktree instead of failing, for the dashboard
        #[arg(long, hide = true, requires = "branches")]
        skip_missing: bool,

        /// Remove the only branch as a dry run with this `checked_at` had it, without fetching again, for the dashboard
        #[arg(long, value_name = "TIME", hide = true, requires_all = ["branches", "project", "yes"])]
        checked_at: Option<Time>,

        /// The last commit in that dry run. Any other keeps the Worktree
        #[arg(long, value_name = "COMMIT", hide = true, requires = "checked_at")]
        head: Option<String>,

        /// Never delete the branch
        #[arg(long, hide = true, requires = "checked_at")]
        keep_branch: bool,

        /// Run these unapproved hooks, as a dry run had them in JSON, but no others
        #[arg(long, value_name = "HOOKS", hide = true, conflicts_with_all = ["approve_hooks", "no_hooks"])]
        seen_hooks: Option<SeenHooks>,
    },
    /// Work with the Tabs of a Worktree
    #[command(after_help = EXIT_CODES, disable_help_subcommand = true)]
    Tab {
        #[command(subcommand)]
        command: TabCommand,
    },
    /// Drop what moira recorded about a removed Worktree, for the post-remove hook of worktrunk
    #[command(after_help = EXIT_CODES)]
    Forget {
        /// The branch of the Worktree
        #[arg(value_parser = NonEmptyStringValueParser::new())]
        branch: String,

        /// The Project, given by name or path, instead of the one moira runs in
        #[arg(long, value_name = "PROJECT", value_parser = NonEmptyStringValueParser::new())]
        project: Option<String>,

        /// Drop its Issue Link even if the branch is still there
        #[arg(long)]
        unlink: bool,

        /// Close its Tabs, except one that also has a pane outside the Worktree
        #[arg(long)]
        close_tab: bool,
    },
    /// Work with a Project's Rex session
    #[command(after_help = EXIT_CODES, disable_help_subcommand = true)]
    Session {
        #[command(subcommand)]
        command: SessionCommand,
    },
    /// Follow Rex for as long as it runs and refresh what is old, as the only copy
    #[command(after_help = DAEMON_EXIT_CODES)]
    Daemon,
    /// Work with the config file
    #[command(after_help = EXIT_CODES, disable_help_subcommand = true)]
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Show the protocol, the wt version found and whether it is supported
    #[command(after_help = EXIT_CODES)]
    Version,
}

#[derive(Args)]
struct TargetArgs {
    /// The branch of the Worktree, instead of the one checked out here
    #[arg(long, value_name = "BRANCH", value_parser = NonEmptyStringValueParser::new())]
    branch: Option<String>,

    /// The Project, given by name or path, instead of the one moira runs in
    #[arg(long, value_name = "PROJECT", value_parser = NonEmptyStringValueParser::new())]
    project: Option<String>,
}

impl TargetArgs {
    fn target(&self) -> Target<'_> {
        Target {
            branch: self.branch.as_deref(),
            project: self.project.as_deref(),
        }
    }
}

#[derive(Subcommand)]
enum TabCommand {
    /// Record a Rex window as a Tab of a Worktree, for the Rex plugin
    #[command(after_help = EXIT_CODES)]
    Record {
        /// The branch of the Worktree
        #[arg(value_parser = NonEmptyStringValueParser::new())]
        branch: String,

        /// The full ID of the window
        #[arg(long, value_name = "ID", value_parser = window_id)]
        window: String,

        /// The Project, given by name or path, instead of the one moira runs in
        #[arg(long, value_name = "PROJECT", value_parser = NonEmptyStringValueParser::new())]
        project: Option<String>,
    },
}

#[derive(Subcommand)]
enum SessionCommand {
    /// Change the session where the Project's new Tabs open
    #[command(after_help = EXIT_CODES)]
    Use(SessionArgs),
    /// Record the Project's session unless it has a living one, for the Rex plugin
    #[command(after_help = EXIT_CODES)]
    Record(SessionArgs),
    /// Give a Project without a living session the only one with all its panes in it, for the Rex plugin
    #[command(after_help = EXIT_CODES)]
    Link {
        /// The Project, given by name or path, instead of the one moira runs in
        #[arg(long, value_name = "PROJECT", value_parser = NonEmptyStringValueParser::new())]
        project: Option<String>,
    },
}

#[derive(Args)]
struct SessionArgs {
    /// The full ID of the session
    #[arg(value_name = "ID", value_parser = session_id)]
    session: String,

    /// The Project, given by name or path, instead of the one moira runs in
    #[arg(long, value_name = "PROJECT", value_parser = NonEmptyStringValueParser::new())]
    project: Option<String>,
}

/// Hooks the user saw and wants to run.
#[derive(Clone)]
struct SeenHooks(Vec<Hook>);

impl FromStr for SeenHooks {
    type Err = serde_json::Error;

    fn from_str(argument: &str) -> Result<Self, Self::Err> {
        serde_json::from_str(argument).map(Self)
    }
}

fn window_id(argument: &str) -> Result<String, String> {
    full_id("window:", argument)
}

fn session_id(argument: &str) -> Result<String, String> {
    full_id("session:", argument)
}

/// Accepts only full IDs: Rex would also look for a label or a position.
fn full_id(prefix: &str, argument: &str) -> Result<String, String> {
    match argument.strip_prefix(prefix) {
        Some(id) if !id.is_empty() => Ok(argument.to_owned()),
        _ => Err(format!("a full ID starts with `{prefix}`")),
    }
}

#[derive(Subcommand)]
enum ConfigCommand {
    /// Check a config file's syntax, names and duplicate keys, not whether its paths or tokens exist
    #[command(after_help = EXIT_CODES)]
    Check {
        /// The file to check, which doesn't have to be moira's own
        file: PathBuf,
    },
}

pub fn run() -> ExitCode {
    // Before parsing: another protocol can have other commands and flags.
    if let Some(protocol) = asked_protocol()
        && protocol != PROTOCOL
    {
        return fail(
            &Error::protocol_mismatch(protocol, PROTOCOL),
            asked_for_json(),
        );
    }
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => return reject(&error),
    };
    match execute(&cli) {
        Ok(code) => code,
        Err(error) => fail(&error, cli.json),
    }
}

fn fail(error: &Error, json: bool) -> ExitCode {
    report(error, json);
    ExitCode::from(error.exit_code())
}

fn report(error: &Error, json: bool) {
    if json {
        print(&json!({ "error": error }));
    } else {
        eprintln!("error: {}", error.message);
        for hook in &error.hooks {
            eprintln!("  {hook}");
        }
    }
}

/// The options among the raw arguments, for when clap didn't parse them.
fn raw_options() -> impl Iterator<Item = String> {
    env::args_os()
        .skip(1)
        .map(|argument| argument.to_string_lossy().into_owned())
        .take_while(|argument| argument != "--")
}

fn asked_for_json() -> bool {
    raw_options().any(|argument| argument == "--json")
}

/// The number after `--protocol`. Clap reports a missing or wrong one.
fn asked_protocol() -> Option<u32> {
    let mut options = raw_options().skip_while(|option| !option.starts_with("--protocol"));
    match options.next()?.strip_prefix("--protocol=") {
        Some(number) => number.parse().ok(),
        None => options.next()?.parse().ok(),
    }
}

fn execute(cli: &Cli) -> Result<ExitCode, Error> {
    let command = &cli.command;
    // Without the user's own config, which can be broken or missing.
    if let Command::Config { command } = command {
        let ConfigCommand::Check { file } = command;
        check_config(file, cli.json)?;
        return Ok(ExitCode::SUCCESS);
    }
    // A config from a newer moira must not hide that the state is too new.
    if let Command::Daemon = command {
        return Ok(run_daemon(cli.json));
    }
    // It is only the messenger.
    if let Command::Background {
        answer,
        no_timeout,
        program,
    } = command
    {
        let limit = if *no_timeout {
            TimeLimit::None
        } else {
            TimeLimit::Normal
        };
        run_in_background(program, limit, answer.as_deref(), cli.json)?;
        return Ok(ExitCode::SUCCESS);
    }
    let config = Config::load()?;
    match command {
        Command::List {
            project,
            cached: true,
            ..
        } => list_cached(&config, project.as_deref(), cli.json),
        Command::List {
            project,
            no_refresh,
            ..
        } => list(&config, project.as_deref(), !no_refresh, cli.json),
        Command::Open {
            target,
            as_branch,
            branch,
            project,
            base,
            approve_hooks,
            no_hooks,
            no_tab,
            no_start,
        } => {
            let request = Request {
                target: match branch {
                    Some(branch) => open::Target::NewFor {
                        key: target,
                        branch,
                    },
                    None if *as_branch => open::Target::Branch(target),
                    None => open::Target::KeyOrBranch(target),
                },
                project: project.as_deref(),
                base: base.as_deref(),
                hooks: choose_hooks(*approve_hooks, *no_hooks),
                start: !no_start,
                // Without JSON, nothing would come of it.
                ask_rex: cli.json && !no_tab,
            };
            let in_rex = env::var_os("REX_BLOCK").is_some_and(|block| !block.is_empty());
            // The plugin itself calls moira with `--json`, so that never hands off.
            open(&config, &request, cli.json, in_rex && !no_tab && !cli.json)
        }
        Command::Link {
            guess: true,
            target,
            ..
        } => return guess(&config, target.project.as_deref(), cli.json),
        Command::Link { key, target, .. } => {
            let key = key.as_deref().expect("clap requires it without --guess");
            print_linked(&links::link(&config, &target.target(), key)?, cli.json);
            Ok(())
        }
        Command::Unlink(target) => {
            print_linked(&links::unlink(&config, &target.target())?, cli.json);
            Ok(())
        }
        Command::Cleanup {
            branches,
            project,
            all,
            dry_run,
            yes,
            approve_hooks,
            no_hooks,
            cached,
            include_unfinished,
            skip_missing,
            checked_at,
            head,
            keep_branch,
            seen_hooks,
        } => {
            let scope = match project {
                Some(project) => Scope::Project(project),
                None if *all => Scope::All,
                None => Scope::Current,
            };
            let basis = match checked_at {
                Some(at) => Basis::Checked(Checked {
                    at: *at,
                    head: head.clone(),
                    keeps_branch: *keep_branch,
                }),
                None if *cached => Basis::Cached,
                None => Basis::Fetched,
            };
            let request = cleanup::Request {
                branches,
                scope,
                includes_unfinished: *include_unfinished,
                skips_missing: *skip_missing,
                basis,
            };
            let hooks = match (seen_hooks, choose_hooks(*approve_hooks, *no_hooks)) {
                (Some(SeenHooks(seen)), _) => Some(HookChoice::Run(seen.clone())),
                (None, Hooks::Approved) => None,
                (None, hooks) => Some(HookChoice::Use(hooks)),
            };
            let mode = CleanupMode {
                dry_run: *dry_run,
                yes: *yes,
                hooks,
                json: cli.json,
            };
            return cleanup(&config, &request, &mode);
        }
        Command::Forget {
            branch,
            project,
            unlink,
            close_tab,
        } => {
            let request = forget::Request {
                project: project.as_deref(),
                branch,
                unlink: *unlink,
                close_tabs: *close_tab,
            };
            print_forgotten(&forget::forget(&config, &request)?, cli.json);
            Ok(())
        }
        Command::Tab {
            command:
                TabCommand::Record {
                    branch,
                    window,
                    project,
                },
        } => record_tab(&config, project.as_deref(), branch, window, cli.json),
        Command::Session { command } => session(&config, command, cli.json),
        Command::Start { key, project } => {
            return start(&config, project, key, cli.json);
        }
        Command::Suggest { key, project } => suggest(&config, project, key, cli.json),
        Command::Refresh { project, if_old } => {
            return refresh(&config, project.as_deref(), *if_old, cli.json);
        }
        Command::Daemon | Command::Config { .. } | Command::Background { .. } => {
            unreachable!("handled above")
        }
        Command::Version => version(cli.json),
    }?;
    Ok(ExitCode::SUCCESS)
}

fn print_forgotten(forgotten: &Forgotten, json: bool) {
    for warning in &forgotten.warnings {
        eprintln!("warning: {warning}");
    }
    if json {
        return print(&json!(forgotten));
    }
    let Forgotten {
        project, branch, ..
    } = forgotten;
    if forgotten.has_worktree {
        return print(&format_args!(
            "{branch} has a Worktree in {project}, so nothing was forgotten"
        ));
    }
    let mut parts = Vec::new();
    match forgotten.tabs.len() {
        0 => {}
        1 => parts.push("1 Tab".to_owned()),
        count => parts.push(format!("{count} Tabs")),
    }
    parts.extend(
        forgotten
            .issue
            .iter()
            .map(|key| format!("the link to {key}")),
    );
    if parts.is_empty() {
        return print(&format_args!(
            "Nothing to forget about {branch} in {project}"
        ));
    }
    let parts = parts.join(" and ");
    print(&format_args!("Forgot {parts} of {branch} in {project}"));
}

fn choose_hooks(approve: bool, skip: bool) -> Hooks {
    match (approve, skip) {
        (true, _) => Hooks::All,
        (_, true) => Hooks::Skip,
        _ => Hooks::Approved,
    }
}

fn run_daemon(json: bool) -> ExitCode {
    match daemon::run() {
        Ok(AlreadyRunning) => {
            if json {
                print(&json!({ "already_running": true }));
            } else {
                print(&"already running");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            report(&error, json);
            ExitCode::from(match error.kind {
                Kind::StateTooNew => STATE_TOO_NEW,
                _ => error.exit_code(),
            })
        }
    }
}

/// Handles arguments clap didn't turn into a command: `--help`, or wrong usage.
fn reject(error: &clap::Error) -> ExitCode {
    if !(asked_for_json() && error.use_stderr()) {
        error.exit();
    }
    let rendered = error.render().to_string();
    let message = rendered.split("\n\n").next().unwrap_or_default();
    let message = message.strip_prefix("error: ").unwrap_or(message);
    fail(&Error::new(Kind::Usage, message), true)
}

/// Prints a line on stdout. Where `println!` would panic, such as on a full
/// disk or a closed pipe, it exits 1.
fn print(line: &dyn Display) {
    if let Err(error) = writeln!(io::stdout(), "{line}") {
        // Nothing is left to do if stderr is gone too.
        let _ = writeln!(io::stderr(), "error: can't write to stdout: {error}");
        process::exit(1);
    }
}

fn run_in_background(
    program: &[OsString],
    limit: TimeLimit,
    answer: Option<&Path>,
    json: bool,
) -> Result<(), Error> {
    let failed = |error: io::Error| {
        let message = format!("can't run a program in the background: {error}");
        Error::new(Kind::BackgroundFailed, message)
    };
    if let Some(file) = answer {
        return background::run(program, limit, file).map_err(failed);
    }
    let answer = background::start(program, limit).map_err(failed)?;
    if json {
        print(&json!({ "answer": answer }));
    } else {
        print(&answer.display());
    }
    Ok(())
}

fn suggest(config: &Config, projects: &[String], key: &str, json: bool) -> Result<(), Error> {
    let suggestion = issue_branch::suggest(config, projects, key)?;
    if json {
        print(&json!(suggestion));
        return Ok(());
    }
    for warning in &suggestion.warnings {
        eprintln!("warning: {warning}");
    }
    match (&suggestion.worktree, &suggestion.branch) {
        (Some(worktree), _) => {
            let (key, branch, project) = (&suggestion.key, &worktree.branch, &worktree.project);
            print(&format_args!(
                "{key} has the Worktree {branch} in {project}"
            ));
        }
        (None, Some(branch)) => print(branch),
        (None, None) => {}
    }
    Ok(())
}

fn check_config(file: &Path, json: bool) -> Result<(), Error> {
    Config::check(file)?;
    if json {
        print(&json!({ "valid": true }));
    } else {
        print(&format_args!("{} is valid", file.display()));
    }
    Ok(())
}

fn list_cached(config: &Config, project: Option<&str>, json: bool) -> Result<(), Error> {
    let listed = list::list_cached(config, project)?;
    say_listed(&listed, json);
    Ok(())
}

/// Says what is known, and then has another process fetch what is old if it `refreshes`.
fn list(config: &Config, project: Option<&str>, refreshes: bool, json: bool) -> Result<(), Error> {
    let listed = list::list(config, project)?;
    say_listed(&listed, json);
    if refreshes && listed.refresh_due {
        let listed = listed.projects.first().filter(|_| project.is_some());
        let path = listed.map(|project| project.path.as_str());
        if let Err(error) = refresh::detached::start(path) {
            eprintln!("warning: can't start a refresh: {error}");
        }
    }
    Ok(())
}

fn say_listed(listed: &Listed, json: bool) {
    if json {
        print(&json!(listed));
    } else {
        print_listed(listed);
    }
}

fn print_listed(listed: &Listed) {
    let Listed {
        projects,
        sources,
        folders,
        ..
    } = listed;
    if projects.is_empty() {
        print(&project::NONE_YET);
    }
    for project in projects {
        let mut line = vec![project.name.as_str()];
        line.extend(project.branch.as_deref());
        line.push(&project.path);
        if project.missing {
            line.push("missing");
        }
        let old = if project.old { "  old" } else { "" };
        print(&format_args!("{}{old}", line.join("  ")));
        for row in &project.worktrees {
            let list::Worktree { branch, path, .. } = row;
            let issue = row.issue.as_ref().map(describe_issue).unwrap_or_default();
            let pr = describe_pr(row.pr.as_ref(), &row.pr_lookup);
            print(&format_args!("  {branch}  {path}{issue}{pr}{old}"));
        }
        for worktree in &project.unmanaged {
            print(&format_args!(
                "  (detached)  {}  unmanaged{old}",
                worktree.path
            ));
        }
        let has_worktree = |key: &str| {
            let mut issues = project
                .worktrees
                .iter()
                .filter_map(|row| row.issue.as_ref());
            issues.any(|issue| issue.key == key)
        };
        for issue in &project.issues {
            if !has_worktree(&issue.key) {
                let details = describe_details(&issue.details);
                print(&format_args!("  (no Worktree)  {}{details}", issue.key));
            }
        }
        if let Some(error) = &project.error {
            eprintln!("warning: {}: {}", project.name, error.message);
        }
    }
    for folder in folders {
        print(&format_args!("(no Project)  {}", folder.path));
    }
    for row in sources {
        let SourceRow {
            source,
            age,
            never_fetched,
            is_due,
            ..
        } = row;
        match age {
            Some(age) => {
                let age = describe_age(*age);
                let never = if never_fetched.is_empty() {
                    String::new()
                } else {
                    format!(", never for {}", never_fetched.join(", "))
                };
                print(&format_args!("{source}  fetched {age}{never}"));
            }
            None if *is_due => print(&format_args!(
                "{source}  never fetched, moira is fetching it now"
            )),
            None => print(&format_args!("{source}  never fetched, use moira refresh")),
        }
        for warning in row.warnings() {
            eprintln!("warning: {source}: {warning}");
        }
    }
}

fn describe_age(seconds: u64) -> String {
    match seconds {
        0..60 => "just now".to_owned(),
        60..3600 => format!("{} min ago", seconds / 60),
        _ => format!("{} h ago", seconds / 3600),
    }
}

/// Exits 1 if a source failed, after saying how each one went.
fn refresh(
    config: &Config,
    project: Option<&str>,
    if_old: bool,
    json: bool,
) -> Result<ExitCode, Error> {
    let trigger = if if_old {
        let max_age = config.refresh.max_age();
        max_age.map(|max_age| Trigger::Automatic {
            due: Due {
                max_age,
                started: None,
            },
            daemon: None,
        })
    } else {
        Some(Trigger::Typed { at: clock::now() })
    };
    let refresh = |trigger| refresh::refresh(config, project, trigger);
    let sources = trigger.map_or(Ok(Vec::new()), refresh)?;
    let failed = sources.iter().any(|source| source.error.is_some());
    let code = ExitCode::from(u8::from(failed));
    if json {
        print(&json!({ "sources": sources }));
        return Ok(code);
    }
    if sources.is_empty() && !if_old {
        print(&"No Project has a Tracker or a Forge moira can read.");
    }
    for refreshed in &sources {
        let source = &refreshed.source;
        match &refreshed.error {
            Some(error) => eprintln!("error: {source}: {}", error.message),
            None => print(&format_args!("{source}  refreshed")),
        }
        for warning in &refreshed.warnings {
            eprintln!("warning: {source}: {warning}");
        }
    }
    Ok(code)
}

/// Exits 1 if a part failed, after saying how each one went.
fn start(config: &Config, projects: &[String], key: &str, json: bool) -> Result<ExitCode, Error> {
    let report = start::start(config, projects, key)?;
    let failures = report.writes.failures();
    let code = ExitCode::from(u8::from(!failures.is_empty()));
    if json {
        print(&json!(report));
        return Ok(code);
    }
    for success in report.writes.successes() {
        print(&success);
    }
    for warning in &report.warnings {
        eprintln!("warning: {warning}");
    }
    for failure in failures {
        eprintln!("error: {failure}");
    }
    Ok(code)
}

/// The Issue as the end of a Worktree's line.
fn describe_issue(issue: &Issue) -> String {
    let notes: Vec<&str> = [(issue.guess, "guess"), (issue.shared, "several Worktrees")]
        .into_iter()
        .filter_map(|(applies, note)| applies.then_some(note))
        .collect();
    let details = issue.details.as_ref().map(describe_details);
    let details = details.unwrap_or_default();
    if notes.is_empty() {
        return format!("  {}{details}", issue.key);
    }
    format!("  {} ({}){details}", issue.key, notes.join(", "))
}

/// The PR as the end of a Worktree's line. Nothing if there is none.
fn describe_pr(pr: Option<&PullRequest>, lookup: &PrLookup) -> String {
    let Some(pr) = pr else {
        let why = match lookup {
            PrLookup::Failed { .. } => "  PR unknown",
            PrLookup::Never => "  PR not fetched yet",
            PrLookup::NoForge | PrLookup::Done => "",
        };
        return why.to_owned();
    };
    let mut notes = vec![match pr.state {
        PrState::Open if pr.draft => "draft",
        PrState::Open => "open",
        PrState::Merged => "merged",
        PrState::Closed => "closed",
    }];
    // The rest doesn't matter once it is over.
    if pr.state == PrState::Open {
        notes.extend(pr.reviews.map(|reviews| match reviews {
            Reviews::Approved => "approved",
            Reviews::ChangesRequested => "changes requested",
            Reviews::ReviewRequired => "review required",
        }));
        if pr.mergeability == Mergeability::Conflict {
            notes.push("conflict");
        }
        notes.extend(pr.checks.as_ref().map(|checks| match checks.state {
            ChecksState::Passed => "checks passed",
            ChecksState::Failed => "checks failed",
            ChecksState::Pending => "checks pending",
            ChecksState::Cancelled => "checks cancelled",
        }));
    }
    if matches!(lookup, PrLookup::Failed { .. }) {
        notes.push("not up to date");
    }
    format!("  PR #{} {}", pr.number, notes.join(", "))
}

/// The title, the Tracker's state and the State category, which often has the same name.
fn describe_details(details: &Details) -> String {
    let Details {
        title,
        state,
        category,
        ..
    } = details;
    if details.is_state_named_like_category() {
        return format!("  {title}  {state}");
    }
    format!("  {title}  {state} ({category})")
}

fn print_linked(linked: &Linked, json: bool) {
    let branch = &linked.branch;
    match &linked.key {
        _ if json => print(&json!(linked)),
        Some(key) => print(&format_args!("{branch} is for {key}")),
        None => print(&format_args!("{branch} has no stored Issue Link")),
    }
}

/// Asks about each Issue found for a Worktree without a stored link, if somebody is
/// there to answer. Exits 1 if the Tracker or the Forge failed or a link couldn't be
/// stored, after the rest.
fn guess(config: &Config, project: Option<&str>, json: bool) -> Result<ExitCode, Error> {
    let guesses = guess::find(config, project)?;
    let code = |has_failed| ExitCode::from(u8::from(has_failed));
    let has_failed = !guesses.errors.is_empty();
    if json {
        print(&json!(guesses));
        return Ok(code(has_failed));
    }
    for error in &guesses.errors {
        eprintln!("error: {}", error.message);
    }
    for missing in &guesses.not_found {
        let origin = describe_origin(missing.origin);
        eprintln!(
            "warning: {}: {} ({origin})",
            missing.branch, missing.error.message
        );
    }
    if guesses.matches.is_empty() && guesses.unmatched.is_empty() {
        print(&"No Worktree is without a stored Issue Link");
    }
    let all_stored = offer_matches(&guesses);
    print_unmatched(&guesses);
    Ok(code(has_failed || !all_stored))
}

/// Shows each match, and stores those the user confirms. False if one of these
/// couldn't be stored.
fn offer_matches(guesses: &Guesses) -> bool {
    let mut asks = can_ask();
    if !asks && !guesses.matches.is_empty() {
        eprintln!("warning: this only shows the matches: run it in a terminal to store them");
    }
    let path = &guesses.project_path;
    let mut all_stored = true;
    for found in &guesses.matches {
        let Match {
            branch,
            key,
            title,
            origin,
        } = found;
        let title = describe_title(title.as_deref());
        let origin = describe_origin(*origin);
        print(&format_args!("{branch}  {key}  {title}  ({origin})"));
        if !asks {
            continue;
        }
        match confirm(&format!("Link {branch} to {key}?")) {
            Some(true) => match links::store_confirmed(path, branch, key) {
                Ok(None) => print(&format_args!("{branch} is for {key}")),
                Ok(Some(reason)) => eprintln!("warning: {reason}"),
                Err(error) => {
                    all_stored = false;
                    let message = links::not_linked(&error, path, branch, key);
                    eprintln!("error: {message}");
                }
            },
            Some(false) => {}
            // Nobody answers the others either.
            None => asks = false,
        }
    }
    all_stored
}

fn print_unmatched(guesses: &Guesses) {
    let project = match guesses.is_current {
        true => String::new(),
        false => format!(" --project {}", links::quoted(&guesses.project_path)),
    };
    for Unmatched { branch, several } in &guesses.unmatched {
        if several.is_empty() {
            print(&format_args!("{branch}  no Issue found"));
        } else {
            print(&format_args!("{branch}  its PR names several Issues:"));
            for Named { key, title } in several {
                let title = describe_title(title.as_deref());
                print(&format_args!("  {key}  {title}"));
            }
        }
        let branch = links::quoted(branch);
        print(&format_args!(
            "  to link it: moira link KEY --branch {branch}{project}"
        ));
    }
}

fn describe_title(title: Option<&str>) -> &str {
    title.unwrap_or("title unknown")
}

fn describe_origin(origin: Origin) -> String {
    match origin {
        Origin::BranchName => "from the branch's name".to_owned(),
        Origin::Tracker => "the Tracker ties it to the branch".to_owned(),
        Origin::PrTitle { pr } => format!("from the title of PR #{pr}"),
        Origin::PrBody { pr } => format!("from the body of PR #{pr}"),
    }
}

/// Whether somebody is there to answer.
fn can_ask() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

/// Asks the user in the terminal. Anything but a yes is a no, and None is the end of
/// the input.
fn confirm(question: &str) -> Option<bool> {
    let answer = ask(&format!("{question} [y/N] "))?;
    Some(answer == "y" || answer == "yes")
}

/// Returns the answer in lower case, or None at the end of the input.
fn ask(prompt: &str) -> Option<String> {
    let mut stdout = io::stdout();
    let asked = write!(stdout, "{prompt}").and_then(|()| stdout.flush());
    let mut answer = String::new();
    let read = asked.and_then(|()| io::stdin().read_line(&mut answer));
    if !read.is_ok_and(|length| length > 0) {
        print(&"");
        return None;
    }
    Some(answer.trim().to_lowercase())
}

/// `hand_off` has the Rex plugin open the Tab.
fn open(config: &Config, request: &Request, json: bool, hand_off: bool) -> Result<(), Error> {
    let opened = open::open(config, request)?;
    if json {
        print(&json!(opened));
        return Ok(());
    }
    let said = if opened.created { "Created" } else { "Found" };
    print(&format_args!(
        "{said} Worktree {} at {}",
        opened.branch, opened.path
    ));
    let warn = |warnings: &[String]| {
        for warning in warnings {
            eprintln!("warning: {warning}");
        }
    };
    for success in opened.writes.successes() {
        print(&success);
    }
    warn(&opened.warnings);
    warn(&opened.writes.failures());
    if hand_off {
        // A user who cancelled a question of the plugin knows that there is no Tab.
        warn(&open::hand_off(&opened.destination())?.unwrap_or_default());
    }
    Ok(())
}

/// How far cleanup goes, and whom it asks.
struct CleanupMode {
    dry_run: bool,
    /// Nobody has to confirm the removal.
    yes: bool,
    /// What the flags say about the hooks. Without any, the user is asked.
    hooks: Option<HookChoice>,
    json: bool,
}

/// Exits 1 if moira couldn't look at a Project, a removal failed, or a Worktree the user
/// named is kept.
fn cleanup(
    config: &Config,
    request: &cleanup::Request,
    mode: &CleanupMode,
) -> Result<ExitCode, Error> {
    let asks = !mode.json && can_ask();
    if !(mode.dry_run || mode.yes || asks) {
        return Err(Error::new(
            Kind::Usage,
            "nobody can confirm this: use --dry-run to see what would be removed, or --yes to \
             remove it",
        ));
    }
    let mut plan = cleanup::plan(config, request)?;
    // Whoever has to confirm it sees all of it first.
    let shows_plan = !mode.json && (mode.dry_run || !mode.yes);
    if shows_plan {
        print_report(&plan.report, |_| true);
    }
    if !mode.dry_run {
        let choices = choose_for_projects(&plan, mode, asks);
        plan.keep_without_hooks(&choices);
        let left = plan.report.count_to_remove();
        let question = format!(
            "Remove {left} Worktree{}?",
            if left == 1 { "" } else { "s" }
        );
        let is_confirmed = mode.yes || (left > 0 && confirm(&question) == Some(true));
        if is_confirmed {
            if !mode.json && !shows_plan {
                // The others come once they are removed.
                print_report(&plan.report, |entry| entry.outcome != Outcome::WouldRemove);
            }
            plan.remove(&choices, |entry| {
                if !mode.json {
                    print_entry(entry);
                }
            });
        } else if !plan.report.worktrees.is_empty() {
            print(&"Nothing was removed");
            // Then the branches the user named are kept.
            let names_branches = plan.report.names_branches;
            return Ok(ExitCode::from(u8::from(
                names_branches || plan.report.has_failed(),
            )));
        }
    }
    if mode.json {
        if mode.dry_run && mode.hooks.is_none() {
            plan.report_hooks();
        }
        print(&json!(plan.report));
    }
    Ok(ExitCode::from(u8::from(plan.report.has_failed())))
}

/// Decides about the hooks of each Project with something to remove. If nobody approved
/// them and no flag says what to do, the user is asked, if somebody is there.
fn choose_for_projects(
    plan: &Plan,
    mode: &CleanupMode,
    asks: bool,
) -> BTreeMap<String, HookChoice> {
    let projects = plan.projects_to_change().into_iter();
    projects
        .map(|project| {
            let said = mode.hooks.clone();
            let choice = said.unwrap_or_else(|| choose_for_project(plan, &project, asks));
            (project, choice)
        })
        .collect()
}

fn choose_for_project(plan: &Plan, project: &str, asks: bool) -> HookChoice {
    let Some(asked) = plan.hooks_to_ask_about(project) else {
        return HookChoice::Use(Hooks::Approved);
    };
    let (name, hooks) = (asked.project, asked.hooks);
    if let Some(error) = asked.error {
        // The plan is already on the screen, without this.
        if asks {
            eprintln!(
                "warning: {name}: can't read the hooks, so its Worktrees are kept: {}",
                error.message
            );
        }
        return HookChoice::keep_unreadable(&error);
    }
    if !asks {
        return HookChoice::keep_unapproved();
    }
    print(&format_args!("{name} has hooks nobody approved:"));
    for hook in &hooks {
        print(&format_args!("  {hook}"));
    }
    let prompt = format!("Run them, skip every hook, or keep the Worktrees of {name}? [r/s/K] ");
    match ask(&prompt).as_deref() {
        Some("r" | "run") => HookChoice::Run(hooks),
        Some("s" | "skip") => HookChoice::Use(Hooks::Skip),
        _ => HookChoice::keep_unapproved(),
    }
}

/// Prints the entries that `shows` picks, and the errors.
fn print_report(report: &Report, shows: impl Fn(&Entry) -> bool) {
    if report.worktrees.is_empty() && report.errors.is_empty() {
        print(&"No Worktree is finished");
    }
    for entry in report.worktrees.iter().filter(|entry| shows(entry)) {
        print_entry(entry);
    }
    for failed in &report.errors {
        eprintln!("error: {}: {}", failed.project, failed.error.message);
    }
}

fn print_entry(entry: &Entry) {
    print(&describe_entry(entry));
    let programs = entry.programs.join(", ");
    match entry.outcome {
        _ if programs.is_empty() => {}
        Outcome::WouldRemove => print(&format_args!(
            "  running in its Tabs, which are closed: {programs}"
        )),
        Outcome::Removed => print(&format_args!("  closed with its Tabs: {programs}")),
        Outcome::Kept | Outcome::Failed => {}
    }
    for mismatch in &entry.mismatches {
        print(&format_args!("  ⚠ {mismatch}"));
    }
}

fn describe_entry(entry: &Entry) -> String {
    // With its last commit, the user can make a branch again.
    let at = |before: &str| {
        let head = entry.head.as_deref();
        head.map_or_else(String::new, |head| {
            format!(", {before} {}", head.get(..7).unwrap_or(head))
        })
    };
    let outcome = match (entry.outcome, entry.branch_outcome) {
        (Outcome::Kept, _) => "kept".to_owned(),
        (Outcome::Failed, _) => "not removed".to_owned(),
        (Outcome::WouldRemove, Some(BranchOutcome::Deleted)) => {
            "would be removed with its branch".to_owned()
        }
        (Outcome::WouldRemove, Some(BranchOutcome::Kept)) => {
            "would be removed, but its branch is kept".to_owned()
        }
        (Outcome::WouldRemove, None) => {
            "would be removed, with its branch if that is merged".to_owned()
        }
        (Outcome::Removed, Some(BranchOutcome::Deleted)) => {
            format!("removed with its branch{}", at("which was at"))
        }
        (Outcome::Removed, Some(BranchOutcome::Kept)) => {
            format!("removed, but its branch is kept{}", at("at"))
        }
        (Outcome::Removed, None) => {
            format!("removed, but maybe not its branch{}", at("which was at"))
        }
    };
    let Entry {
        project,
        branch,
        reason,
        ..
    } = entry;
    format!("{project}  {branch}  {outcome}: {}", reason.message)
}

fn record_tab(
    config: &Config,
    project: Option<&str>,
    branch: &str,
    window: &str,
    json: bool,
) -> Result<(), Error> {
    let recorded = records::record_tab(config, project, branch, window)?;
    if json {
        print(&json!(recorded));
    } else {
        print(&format_args!(
            "{} is a Tab of {}",
            recorded.window_id, recorded.branch
        ));
    }
    Ok(())
}

fn session(config: &Config, command: &SessionCommand, json: bool) -> Result<(), Error> {
    let recorded = |used: SessionRecorded| (json!(used), used.project, Some(used.session_id));
    let (report, project, session) = match command {
        SessionCommand::Use(args) => {
            let project = args.project.as_deref();
            recorded(records::use_session(config, project, &args.session)?)
        }
        SessionCommand::Record(args) => {
            let project = args.project.as_deref();
            recorded(records::record_session(config, project, &args.session)?)
        }
        SessionCommand::Link { project } => {
            let linked = session_link::link(config, project.as_deref())?;
            (json!(linked), linked.project, linked.session_id)
        }
    };
    match session {
        _ if json => print(&report),
        Some(session) => print(&format_args!("{project} uses {session}")),
        None => print(&format_args!(
            "{project} has no session, and it isn't clear which one to link: \
             choose one with `moira session use`"
        )),
    }
    Ok(())
}

#[derive(Serialize)]
struct VersionReport {
    protocol: u32,
    wt: WtReport,
}

#[derive(Serialize)]
struct WtReport {
    version: String,
    supported: bool,
}

fn version(json: bool) -> Result<(), Error> {
    let wt = Wt::find()?;
    let report = VersionReport {
        protocol: PROTOCOL,
        wt: WtReport {
            version: wt.version.to_string(),
            supported: wt.is_supported(),
        },
    };
    if json {
        print(&json!(report));
    } else {
        let supported = if report.wt.supported {
            "supported"
        } else {
            "not supported"
        };
        print(&format_args!("protocol {}", report.protocol));
        print(&format_args!("wt {} ({supported})", report.wt.version));
    }
    Ok(())
}
