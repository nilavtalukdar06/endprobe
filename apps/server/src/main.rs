mod cli;
mod compat;
mod db;
mod error;
mod models;
mod prompts;
mod resources;
mod schemas;
mod security;
mod server;
mod services;
mod settings;
mod tools;

use error::Result;

fn main() {
    let arguments: Vec<_> = std::env::args_os()
        .skip(1)
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    let program = std::env::current_exe().unwrap_or_else(|_| "endprobe".into());
    match cli::action(&arguments, &program.to_string_lossy()) {
        cli::Action::Connect => {}
        cli::Action::Listen => return finish(listen()),
        cli::Action::Print(shown) => {
            println!("{shown}");
            return;
        }
        cli::Action::Refuse(problem) => {
            eprintln!("{problem}");
            std::process::exit(2);
        }
    }
    finish(start());
}

fn finish(result: Result<()>) {
    if let Err(error) = result {
        eprintln!("endprobe could not start: {error}");
        std::process::exit(1);
    }
    std::process::exit(0);
}

fn listen() -> Result<()> {
    db::init()?;
    services::listener::run()
}

fn start() -> Result<()> {
    db::init()?;
    services::runs::runner::cancel_abandoned_runs()?;
    server::run()
}
