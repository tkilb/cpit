use std::process::ExitCode;

use clap::Parser;
use cpit::cli::{execute, Cli};

fn main() -> ExitCode {
    let cli = Cli::parse();
    let code = execute(cli);
    ExitCode::from(code as u8)
}
