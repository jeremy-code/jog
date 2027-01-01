use std::process::ExitCode;

use clap::Parser;
use jog::options::JogOptions;
use jog::runner;

fn main() -> ExitCode {
    match runner::run(&JogOptions::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("jog: {err}");
            err.exit_code()
        }
    }
}
