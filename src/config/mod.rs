use std::{
    ffi::OsString,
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

#[cfg(test)]
mod tests;
