//! The commands, and the contract they all share.

use std::fmt::Display;
use std::io::{self, Write};
use std::process::{self, ExitCode};

use clap::{Parser, Subcommand};
use serde::Serialize;
use serde_json::json;

use crate::error::{Error, Kind};
use crate::wt::Wt;

/// The version of the contract between the binary and the Rex plugin.
const PROTOCOL: u32 = 1;

const EXIT_CODES: &str = "\
Exit codes:
  0  ok
  1  error
  2  usage";

/// Follows a piece of work from an Issue to a Worktree, its Tabs, its PR and its cleanup
#[derive(Parser)]
#[command(after_help = EXIT_CODES, disable_help_subcommand = true)]
struct Cli {
    #[command(subcommand)]
    command: Command,

    /// Print JSON on stdout, errors included
    #[arg(long, global = true)]
    json: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Show the protocol, the wt version found and whether it is supported
    #[command(after_help = EXIT_CODES)]
    Version,
}

pub fn run() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => return reject(&error),
    };
    let result = match cli.command {
        Command::Version => version(cli.json),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            if cli.json {
                print_json_error(&error);
            } else {
                eprintln!("error: {}", error.message);
            }
            ExitCode::from(error.exit_code())
        }
    }
}

/// Handles arguments clap didn't turn into a command: `--help`, or wrong usage.
fn reject(error: &clap::Error) -> ExitCode {
    // Parsing failed, so whether `--json` was given has to come from the raw arguments.
    let json = std::env::args_os().any(|arg| arg == "--json");
    if !(json && error.use_stderr()) {
        error.exit();
    }
    let rendered = error.render().to_string();
    let message = rendered.split("\n\n").next().unwrap_or_default();
    let message = message.strip_prefix("error: ").unwrap_or(message);
    let error = Error::new(Kind::Usage, message);
    print_json_error(&error);
    ExitCode::from(error.exit_code())
}

fn print_json_error(error: &Error) {
    print(&json!({ "error": error }));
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
