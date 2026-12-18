use std::process::ExitCode;

use clap::Parser;

fn main() -> ExitCode {
    let cli = todo::Cli::parse();
    match todo::run(&cli) {
        Ok(output) => {
            print!("{output}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("todo: {e}");
            ExitCode::FAILURE
        }
    }
}
