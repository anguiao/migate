use migate::{
    RuntimeError, app,
    cli::{self, Action},
    config,
};
use std::{
    env,
    io::{self, Write},
    process::ExitCode,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), RuntimeError> {
    let action = cli::parse_shell(env::args_os().skip(1))?;
    if let Action::Print(text) = action {
        io::stdout().write_all(text.as_bytes())?;
        return Ok(());
    }
    let data_dir = config::data_dir(
        env::var_os("MIGATE_DATA_DIR"),
        env::home_dir(),
        &env::current_dir()?,
    )?;
    match action {
        Action::Run => {
            let port = config::matter_port(env::var_os("MIGATE_MATTER_PORT"))?;
            env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
                .format_timestamp_millis()
                .target(env_logger::Target::Stderr)
                .init();
            app::run_bridge(&data_dir, port)
        }
        Action::Session => cli::run_client(&data_dir, None),
        Action::Request(command) => cli::run_client(&data_dir, Some(command)),
        _ => unreachable!("session commands are not accepted by the shell parser"),
    }
}
