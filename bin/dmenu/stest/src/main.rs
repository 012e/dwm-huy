use clap::Parser;
use std::io::{stdin, stdout};
use std::process::ExitCode;
use stest::config::Config;
use stest::App;

/// The stest program filters a list of files by their properties, in a way that is analogous to
/// bash's builtin test, except that files that pass all tests are printed to stdout.
fn main() -> ExitCode {
    let config = Config::parse();
    let mut stdin = stdin().lock();
    let mut stdout = stdout().lock();
    match App::new(config).run(&mut stdin, &mut stdout) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("stest: {error}");
            ExitCode::from(2)
        }
    }
}
