//! Entry point of the `colosseum-cli` executable.

use std::process::ExitCode;

fn main() -> ExitCode {
    colosseum_cli::run()
}
