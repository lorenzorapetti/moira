//! `moira background`, with which the dashboard waits for programs without freezing.

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};

use crate::sandbox::{Sandbox, wait_until};

/// Runs a shell script in the background. Returns where its answer will be.
fn start(sandbox: &Sandbox, script: &str) -> PathBuf {
    let args = ["background", "--json", "--", "sh", "-c", script];
    let run = sandbox.moira(&args);
    assert_eq!(run.code, Some(0), "{run:?}");
    run.json()["answer"].as_str().unwrap().into()
}

fn answer(path: &PathBuf) -> Value {
    wait_until("the answer is there", || path.exists());
    // It comes all at once, so it is never half there.
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn the_answer_of_a_program_comes_in_a_file_once_it_ended() {
    let sandbox = Sandbox::new();
    let go = sandbox.path("home/go");

    let path = start(
        &sandbox,
        &format!("until [ -e {go} ]; do sleep 0.01; done; echo out; echo err >&2; exit 3"),
    );
    std::thread::sleep(Duration::from_millis(50));
    assert!(!path.exists());
    fs::write(sandbox.dir("home/go"), "").unwrap();

    let expected = json!({"code": 3, "stdout": "out\n", "stderr": "err\n"});
    assert_eq!(answer(&path), expected);
    assert!(path.starts_with(sandbox.dir("runtime/moira")));
}

#[test]
fn it_keeps_the_options_of_the_program() {
    let sandbox = Sandbox::new();
    let moira = env!("CARGO_BIN_EXE_moira");
    let args = ["background", "--json", "--", moira, "--protocol=9", "list"];
    let path: PathBuf = sandbox.moira(&args).json()["answer"]
        .as_str()
        .unwrap()
        .into();
    assert_eq!(answer(&path)["code"], 6);
}

#[test]
fn a_program_that_is_not_there_is_an_answer_too() {
    let sandbox = Sandbox::new();
    let run = sandbox.moira(&["background", "--json", "--", "no-such-program"]);
    let path: PathBuf = run.json()["answer"].as_str().unwrap().into();
    let answer = answer(&path);
    assert_eq!(answer["code"], Value::Null);
    let error = answer["stderr"].as_str().unwrap();
    assert!(error.contains("can't run no-such-program"), "{error}");
}

#[test]
fn answers_nobody_took_are_dropped() {
    let sandbox = Sandbox::new();
    let old = start(&sandbox, "true");
    answer(&old);
    let day_ago = std::time::SystemTime::now() - Duration::from_secs(24 * 60 * 60);
    fs::File::options()
        .write(true)
        .open(&old)
        .unwrap()
        .set_modified(day_ago)
        .unwrap();

    let new = start(&sandbox, "true");

    assert!(!old.exists());
    answer(&new);
}
