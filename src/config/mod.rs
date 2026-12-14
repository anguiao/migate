use std::{
    error::Error,
    ffi::OsString,
    fmt,
    path::{Path, PathBuf},
};

pub fn data_dir(
    value: Option<OsString>,
    home: Option<PathBuf>,
    cwd: &Path,
) -> Result<PathBuf, &'static str> {
    let path = match value {
        Some(value) if value.is_empty() => return Err("MIGATE_DATA_DIR cannot be empty"),
        Some(value) => PathBuf::from(value),
        None => home
            .filter(|path| !path.as_os_str().is_empty())
            .ok_or("Cannot determine the home directory. Set MIGATE_DATA_DIR")?
            .join(".migate"),
    };
    Ok(cwd.join(path))
}

pub fn matter_port(value: Option<OsString>) -> Result<u16, &'static str> {
    match value {
        None => Ok(rs_matter::MATTER_PORT),
        Some(value) => value
            .to_str()
            .and_then(|value| value.parse().ok())
            .ok_or("MIGATE_MATTER_PORT must be an integer from 0 to 65535"),
    }
}

pub const USAGE: &str = "Usage: migate [--data-dir <PATH>] [attach | auth <login|check|logout> | <command> [arguments...]]";

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Command {
    Bridge,
    Attach,
    Online(Vec<String>),
    Auth(AuthCommand),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthCommand {
    Login,
    Check,
    Logout,
}

impl AuthCommand {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Login => "login",
            Self::Check => "check",
            Self::Logout => "logout",
        }
    }

    pub(crate) fn from_words(words: &[&str]) -> Option<Self> {
        match words {
            ["auth", name] => Self::parse(name),
            _ => None,
        }
    }

    fn parse(name: &str) -> Option<Self> {
        match name {
            "login" => Some(Self::Login),
            "check" => Some(Self::Check),
            "logout" => Some(Self::Logout),
            _ => None,
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct Config {
    pub data_dir: PathBuf,
    pub matter_port: u16,
    pub command: Command,
}

#[derive(Debug, Eq, PartialEq)]
pub struct ConfigError(String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}\n{USAGE}", self.0)
    }
}

impl Error for ConfigError {}

impl Config {
    /// Arguments exclude the executable name. Environment and cwd are injected.
    pub fn parse(
        args: impl IntoIterator<Item = OsString>,
        env_data_dir: Option<OsString>,
        env_matter_port: Option<OsString>,
        home: Option<OsString>,
        cwd: &Path,
    ) -> Result<Self, ConfigError> {
        let mut args = args.into_iter().peekable();
        let cli_data_dir = if args.next_if(|arg| arg == "--data-dir").is_some() {
            Some(
                args.next()
                    .filter(|value| !value.as_encoded_bytes().starts_with(b"--"))
                    .ok_or_else(|| ConfigError("--data-dir requires a path".into()))?,
            )
        } else {
            None
        };
        let command = match args.next() {
            None => Command::Bridge,
            Some(value) if value == "attach" => Command::Attach,
            Some(value) if value == "auth" => {
                let value = args
                    .next()
                    .ok_or_else(|| ConfigError("auth requires a command".into()))?;
                let command = value.to_str().and_then(AuthCommand::parse).ok_or_else(|| {
                    ConfigError(format!("Invalid auth command: {}", value.to_string_lossy()))
                })?;
                Command::Auth(command)
            }
            Some(value)
                if value
                    .to_str()
                    .is_some_and(crate::terminal::bridge::is_command) =>
            {
                let words = std::iter::once(value)
                    .chain(args.by_ref())
                    .map(|word| {
                        if word == "--data-dir" {
                            return Err(ConfigError("--data-dir must precede the command".into()));
                        }
                        word.into_string().map_err(|_| {
                            ConfigError("Command arguments must be valid UTF-8".into())
                        })
                    })
                    .collect::<Result<_, _>>()?;
                Command::Online(words)
            }
            Some(value) => {
                return Err(ConfigError(format!(
                    "Invalid argument: {}",
                    value.to_string_lossy()
                )));
            }
        };
        if let Some(value) = args.next() {
            return Err(ConfigError(format!(
                "Invalid argument: {}",
                value.to_string_lossy()
            )));
        }
        if cli_data_dir.as_ref().is_some_and(|value| value.is_empty()) {
            return Err(ConfigError("Data directory cannot be empty".into()));
        }
        Ok(Self {
            data_dir: data_dir(cli_data_dir.or(env_data_dir), home.map(PathBuf::from), cwd)
                .map_err(|message| ConfigError(message.into()))?,
            matter_port: matter_port(env_matter_port)
                .map_err(|message| ConfigError(message.into()))?,
            command,
        })
    }
}

#[cfg(test)]
mod tests;
