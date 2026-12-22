mod cache;
mod cli;
mod config;
mod error;
mod issue_key;
mod keys;
mod links;
mod list;
mod open;
mod process;
mod project;
mod reconcile;
mod records;
mod rex;
mod state;
mod token;
mod wt;
mod xdg;

use std::process::ExitCode;

fn main() -> ExitCode {
    cli::run()
}
