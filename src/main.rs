mod background;
mod cache;
mod cleanup;
mod cli;
mod clock;
mod config;
mod daemon;
mod error;
mod forge;
mod forget;
mod github;
mod graphql;
mod guess;
mod http;
mod issue_branch;
mod issue_key;
mod links;
mod list;
mod lock;
mod mismatch;
mod open;
mod parallel;
mod process;
mod project;
mod reconcile;
mod records;
mod refresh;
mod rex;
mod session_link;
mod start;
mod state;
mod tabs;
mod token;
mod tracker;
mod worktrees;
mod wt;
mod xdg;
mod zoxide;

use std::process::ExitCode;

fn main() -> ExitCode {
    cli::run()
}
