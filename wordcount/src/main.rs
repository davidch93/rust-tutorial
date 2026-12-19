use std::io;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let (selection, files) = match wordcount::parse_args(&args) {
        Ok(parsed) => parsed,
        Err(message) => {
            eprintln!("wordcount: {message}");
            eprintln!("usage: wordcount [-lwc] [--] [FILE]...");
            return ExitCode::from(2);
        }
    };
    match wordcount::run(
        selection,
        &files,
        io::stdin().lock(),
        &mut io::stdout().lock(),
        &mut io::stderr().lock(),
    ) {
        Ok(0) => ExitCode::SUCCESS,
        Ok(_) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("wordcount: {e}");
            ExitCode::FAILURE
        }
    }
}
