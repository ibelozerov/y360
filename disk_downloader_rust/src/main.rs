#![forbid(unsafe_code)]

mod api;
mod app;
mod cli;
mod paths;
mod run_log;
mod settings;
mod transfer;

use std::process::ExitCode;

fn main() -> ExitCode {
    let result = run_log::start().and_then(|()| cli::run());
    let code = match result {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(error) => {
            eprintln!("{error:#}");
            run_log::record(format_args!("{error:#}"));
            if error.is::<cli::InputError>() { 2 } else { 1 }
        }
    };
    run_log::record(format_args!("Завершение работы; код: {code}"));
    ExitCode::from(code)
}
