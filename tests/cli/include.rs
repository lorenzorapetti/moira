//! `include` in `config.toml`: several files read as if they were one.

use std::fs;
use std::os::unix::fs::symlink;

use serde_json::json;

use crate::sandbox::{Run, Sandbox};

const WORK: &str = "[tracker.work]\nkind = \"linear\"\n";

/// A sandbox with the Project `home/moira` and this `config.toml`.
fn sandbox(config: &str) -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.repo("home/moira");
    sandbox.config(config);
    sandbox
}

/// The path of a file next to `config.toml`.
fn beside(sandbox: &Sandbox, name: &str) -> String {
    sandbox.path(&format!("config/moira/{name}"))
}

/// Writes a file next to `config.toml`.
fn add(sandbox: &Sandbox, name: &str, content: &str) {
    fs::write(beside(sandbox, name), content).unwrap();
}

/// A table for the Project `home/moira` with these lines.
fn binding(sandbox: &Sandbox, lines: &str) -> String {
    format!("[project.{:?}]\n{lines}\n", sandbox.path("home/moira"))
}

fn list(sandbox: &Sandbox) -> Run {
    sandbox.moira_in("home/moira", &["list", "--json"])
}

/// The name `moira list` has for the only Project.
fn name(sandbox: &Sandbox) -> String {
    let run = list(sandbox);
    assert_eq!(run.stderr, "");
    run.json()["projects"][0]["name"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// The message of the `config` error that stops moira.
fn failure(sandbox: &Sandbox) -> String {
    let run = list(sandbox);
    assert_eq!(run.code, Some(1), "{run:?}");
    let error = &run.json()["error"];
    assert_eq!(error["kind"], "config", "{run:?}");
    error["message"].as_str().unwrap().to_owned()
}

#[test]
fn a_file_is_found_by_an_absolute_home_or_relative_path() {
    for (path, file) in [
        ("private.toml", "config/moira/private.toml"),
        ("../private.toml", "config/private.toml"),
        ("~/private.toml", "home/private.toml"),
        ("ABSOLUTE", "state/private.toml"),
    ] {
        let sandbox = sandbox("");
        fs::create_dir_all(sandbox.dir(file).parent().unwrap()).unwrap();
        fs::write(sandbox.dir(file), binding(&sandbox, "name = \"Fates\"")).unwrap();
        let path = path.replace("ABSOLUTE", &sandbox.path(file));
        sandbox.config(&format!("include = [{path:?}]\n"));

        assert_eq!(name(&sandbox), "Fates", "{path}");
    }
}

/// home-manager links the config from the Nix store.
#[test]
fn a_relative_path_is_beside_the_link_and_not_its_target() {
    let sandbox = sandbox("include = [\"private.toml\"]\n");
    add(
        &sandbox,
        "private.toml",
        &binding(&sandbox, "name = \"Fates\""),
    );
    let link = sandbox.dir("config/moira/config.toml");
    fs::create_dir(sandbox.dir("store")).unwrap();
    fs::rename(&link, sandbox.dir("store/config.toml")).unwrap();
    symlink(sandbox.dir("store/config.toml"), &link).unwrap();

    assert_eq!(name(&sandbox), "Fates");
}

#[test]
fn files_can_use_what_others_define() {
    let sandbox = sandbox("");
    let mut config = "include = [\"accounts.toml\", \"projects.toml\"]\n".to_owned();
    config += "[[state_category]]\nname = \"Review\"\nkind = \"started\"\n";
    sandbox.config(&config);
    let map = "[tracker.work.state_map]\n\"In Review\" = \"Review\"\n";
    add(&sandbox, "accounts.toml", &format!("{WORK}{map}"));
    let lines = "account = \"work\"\nscope = [\"ENG\"]";
    add(&sandbox, "projects.toml", &binding(&sandbox, lines));

    let run = sandbox.moira_in("home/moira", &["link", "ENG-12"]);

    assert!(!run.stderr.contains("has no Tracker"), "{run:?}");
    assert_eq!(list(&sandbox).code, Some(0));
}

#[test]
fn a_table_can_be_spread_over_files() {
    let sandbox = sandbox(&format!("include = [\"private.toml\"]\n{WORK}"));
    let token = "[tracker.work]\ntoken_command = \"pass linear\"\n";
    add(&sandbox, "private.toml", token);
    assert_eq!(list(&sandbox).code, Some(0));

    // Neither file has the kind.
    sandbox.config("include = [\"private.toml\"]\n[tracker.work]\nstart_on_open = true\n");
    assert_eq!(
        failure(&sandbox),
        format!(
            "{} and {}: [tracker.work]: kind is missing",
            beside(&sandbox, "config.toml"),
            beside(&sandbox, "private.toml")
        )
    );
}

#[test]
fn the_last_file_wins() {
    let sandbox = sandbox("");
    let named = |name: &str| binding(&sandbox, &format!("name = {name:?}"));
    add(&sandbox, "one.toml", &named("One"));
    add(&sandbox, "two.toml", &named("Two"));
    for (include, winner) in [
        ("[]", "Main"),
        ("[\"one.toml\"]", "One"),
        ("[\"one.toml\", \"two.toml\"]", "Two"),
        ("[\"two.toml\", \"one.toml\"]", "One"),
    ] {
        sandbox.config(&format!("include = {include}\n{}", named("Main")));
        assert_eq!(name(&sandbox), winner, "{include}");
    }
}

#[test]
fn include_takes_an_array_of_paths() {
    for include in ["\"private.toml\"", "[1]", "[\"\"]", "true"] {
        let sandbox = sandbox(&format!("include = {include}\n"));
        let start = format!("{}: line 1: ", beside(&sandbox, "config.toml"));
        let message = failure(&sandbox);
        assert!(message.starts_with(&start), "{message}");
    }
}

#[test]
fn an_error_names_the_file_it_is_in() {
    let main = "include = [\"one.toml\", \"two.toml\"]\n";
    let category = "[[state_category]]\nname = \"Todo\"\nkind = \"open\"\n";
    for (config, one, two, files, problem) in [
        ("", "", "\n[refresh", "two", "line 2: "),
        (
            "",
            "\n[colors]",
            "",
            "one",
            "line 2: unknown field `colors`",
        ),
        (
            "",
            "",
            "include = []",
            "two",
            "include: only the main config",
        ),
        (
            "[project.\"/moira\"]\naccount = \"lab\"",
            WORK,
            "",
            "config",
            "[project.\"/moira\"]: there is no [tracker.lab]",
        ),
        // The value that counts is in the last file.
        (
            "[state_map]\nQA = \"Done\"",
            "[state_map]\nQA = \"Testing\"",
            "[state_map]\nReview = \"Done\"",
            "one",
            "[state_map]: \"QA\" maps to \"Testing\", which isn't a state_category",
        ),
        // Case doesn't matter in the name of a state or a host.
        (
            "[state_map]\nQA = \"Done\"",
            "[state_map]\nqa = \"Testing\"",
            "",
            "one",
            "[state_map]: \"qa\" maps to \"Testing\", which isn't a state_category",
        ),
        (
            "[state_map]\nQA = \"Done\"\nqa = \"Done\"",
            "[state_map]\nQA = \"Done\"",
            "",
            "config",
            "[state_map]: \"qa\" is there twice",
        ),
        (
            "[forge.\"GIT.example.com\"]\ntoken_file = \"/token\"",
            "[forge.\"git.example.com\"]\ntoken_command = \"pass token\"",
            "",
            "config one",
            "[forge.\"git.example.com\"]: use either token_file or token_command",
        ),
        (
            "[tracker.work]\nkind = \"linear\"\ntoken_file = \"/token\"",
            "[tracker.work]\nstart_on_open = false",
            "[tracker.work]\ntoken_command = \"pass token\"",
            "config two",
            "[tracker.work]: use either token_file or token_command",
        ),
        (
            "[keys.common]\nquit = \"z\"",
            "[keys.dashboard]\nstart = \"y\"",
            "[keys.dashboard]\nrefresh = \"y\"",
            "one two",
            "[keys.dashboard]: \"y\" is the key of both start and refresh",
        ),
        (
            "",
            "[keys.dashbord]\nstart = \"s\"",
            "",
            "one",
            "[keys.dashbord]: unknown screen",
        ),
        (
            "",
            category,
            category,
            "one two",
            "[[state_category]]: only one file can have them",
        ),
    ] {
        let sandbox = sandbox(&format!("{main}{config}\n"));
        add(&sandbox, "one.toml", one);
        add(&sandbox, "two.toml", two);

        let files: Vec<_> = files
            .split(' ')
            .map(|name| beside(&sandbox, &format!("{name}.toml")))
            .collect();
        let start = format!("{}: {problem}", files.join(" and "));
        let message = failure(&sandbox);
        assert!(message.starts_with(&start), "{message}\n{start}");
    }
}

#[test]
fn an_error_in_an_included_file_does_not_repeat_a_token() {
    let sandbox = sandbox("include = [\"private.toml\"]\n");
    for line in [
        "token = \"hunter2\"",
        "token_file = \"hunter2\"",
        "token = hunter2",
        "state_map = \"hunter2\"",
    ] {
        add(&sandbox, "private.toml", &format!("{WORK}{line}\n"));
        let message = failure(&sandbox);
        assert!(message.contains("private.toml: line 3: "), "{message}");
        assert!(!message.contains("hunter2"), "{message}");
    }
}

#[test]
fn a_file_that_cannot_be_read_stops_moira() {
    let sandbox = sandbox("include = [\"private.toml\"]\n");
    // Permissions wouldn't stop root.
    fs::create_dir(beside(&sandbox, "private.toml")).unwrap();

    let start = format!("can't read {}: ", beside(&sandbox, "private.toml"));
    let message = failure(&sandbox);
    assert!(message.starts_with(&start), "{message}");
}

#[test]
fn a_missing_file_only_warns_and_so_does_what_needs_it() {
    let sandbox = sandbox("");
    let lines = "name = \"Fates\"\naccount = \"work\"\nscope = [\"ENG\"]\n\
                 forge = \"git.example.com/acme/shop\"\nstate_map = { QA = \"Testing\" }";
    let config = binding(&sandbox, lines);
    sandbox.config(&format!("include = [\"private.toml\"]\n{config}"));

    let run = list(&sandbox);

    let file = beside(&sandbox, "config.toml");
    let missing = beside(&sandbox, "private.toml");
    let warning = format!("warning: {file}: include: {missing} doesn't exist\n");
    assert_eq!(run.stderr, warning);
    assert_eq!(run.code, Some(0));
    assert_eq!(run.json()["projects"][0]["name"], "Fates");
    let run = sandbox.moira_in("home/moira", &["link", "ENG-12"]);
    assert!(run.stderr.contains("has no Tracker"), "{run:?}");

    // With the file there, the same names are errors.
    add(&sandbox, "private.toml", "");
    assert!(failure(&sandbox).contains("there is no [tracker.work]"));
}

/// An included file wins, so it can put right what is wrong without it.
#[test]
fn what_a_missing_file_could_replace_only_fails_with_all_files() {
    for (config, private, problem) in [
        (
            "[keys.dashboard]\nopen = \"r\"",
            "[keys.dashboard]\nrefresh = \"z\"",
            "\"r\" is the key of both open and refresh",
        ),
        (
            "[tracker.hub]\nkind = \"github\"\n\
             [project.\"PATH\"]\naccount = \"hub\"\nscope = [\"acme\"]",
            "[project.\"PATH\"]\nscope = [\"acme/shop\"]",
            "a GitHub scope is one repository",
        ),
        (
            "[[state_category]]\nname = \"Review\"\nkind = \"started\"\n\
             [state_map]\nQA = \"Testing\"",
            "[state_map]\nQA = \"Review\"",
            "\"QA\" maps to \"Testing\"",
        ),
    ] {
        let sandbox = sandbox("");
        let at_home = |toml: &str| toml.replace("PATH", &sandbox.path("home/moira"));
        sandbox.config(&at_home(&format!(
            "include = [\"private.toml\"]\n{config}\n"
        )));

        let run = list(&sandbox);
        assert_eq!(run.code, Some(0), "{run:?}");
        assert!(run.stderr.contains("private.toml doesn't exist"), "{run:?}");
        // A wrong scope is none, so the Project has no Tracker.
        let run = sandbox.moira_in("home/moira", &["link", "#12"]);
        assert!(run.stderr.contains("has no Tracker"), "{run:?}");

        add(&sandbox, "private.toml", "");
        let message = failure(&sandbox);
        assert!(message.contains(problem), "{message}");

        add(&sandbox, "private.toml", &at_home(private));
        assert_eq!(list(&sandbox).code, Some(0), "{private}");
    }
}

#[test]
fn a_warning_names_the_file_it_is_in() {
    let sandbox = sandbox("include = [\"private.toml\"]\n");
    add(&sandbox, "private.toml", "[project.\"/gone/moira\"]\n");
    assert_eq!(
        list(&sandbox).stderr,
        format!(
            "warning: {}: [project.\"/gone/moira\"]: this path doesn't exist\n",
            beside(&sandbox, "private.toml")
        )
    );
}

#[test]
fn check_reads_the_included_files_too() {
    let sandbox = Sandbox::without_wt();
    let check = || sandbox.moira(&["config", "check", "new.toml", "--json"]);
    let bound = "[project.\"/moira\"]\naccount = \"work\"\n";
    let config = format!("include = [\"private.toml\"]\n{bound}[tracker.lab]\nkind = \"orbit\"\n");
    fs::write(sandbox.dir("home/new.toml"), config).unwrap();

    // Without the file, it can define all that is missing.
    let run = check();
    assert_eq!(run.json(), json!({"valid": true}));
    let warning = "warning: new.toml: include: private.toml doesn't exist\n";
    assert_eq!(run.stderr, warning);
    assert_eq!(run.code, Some(0));

    // What is there is still checked.
    for wrong in [
        "[colors]",
        "[tracker.lab]\ntoken_file = \"/token\"\ntoken_command = \"pass token\"",
    ] {
        let config = format!("include = [\"private.toml\"]\n{wrong}\n");
        fs::write(sandbox.dir("home/new.toml"), config).unwrap();
        assert_eq!(check().code, Some(1), "{wrong}");
    }

    fs::write(
        sandbox.dir("home/new.toml"),
        "include = [\"private.toml\"]\n",
    )
    .unwrap();
    fs::write(
        sandbox.dir("home/private.toml"),
        "[tracker.lab]\nkind = \"orbit\"",
    )
    .unwrap();
    let run = check();
    let message = &run.json()["error"]["message"];
    assert_eq!(message, "private.toml: [tracker.lab]: base_url is missing");
    assert_eq!(run.code, Some(1));
}
