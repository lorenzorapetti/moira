mod cache;
mod cli;
mod error;
mod list;
mod process;
mod project;
mod state;
mod wt;
mod xdg;

use std::process::ExitCode;

fn main() -> ExitCode {
    cli::run()
}
