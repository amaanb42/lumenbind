#![cfg(target_os = "linux")]

use std::process::ExitCode;

fn main() -> ExitCode {
    match lumenbind::cli::run(std::env::args_os()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("lumenbind: {error}");
            ExitCode::from(error.exit_code())
        }
    }
}
