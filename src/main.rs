mod cli;
mod error;
mod wt;

use std::process::ExitCode;

fn main() -> ExitCode {
    cli::run()
}
