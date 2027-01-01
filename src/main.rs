use std::process::ExitCode;

use clap::Parser;
use jog::options::JogOptions;
use jog::runner;

fn main() -> ExitCode {
    let options = JogOptions::parse();

    match runner::run(&options) {
        Ok(outcome) => outcome.exit_code(),
        Err(err) => {
            eprintln!("jog: {err}");
            err.exit_code()
        }
    }
}
