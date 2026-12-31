use std::process::ExitCode;

use clap::Parser;
use jog::cli::Cli;
use jog::options::JogOptions;
use jog::runner;

fn main() -> ExitCode {
    let cli = Cli::parse();

    let options = match JogOptions::try_from(cli) {
        Ok(opts) => opts,
        Err(err) => {
            eprintln!("jog: {err}");
            return err.exit_code();
        }
    };

    match runner::run(&options) {
        Ok(outcome) => outcome.exit_code(),
        Err(err) => {
            eprintln!("jog: {err}");
            err.exit_code()
        }
    }
}
