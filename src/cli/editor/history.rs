use super::Editor;
use crate::cli::words;
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Seek, Write},
    os::unix::fs::OpenOptionsExt,
};

const LIMIT: usize = 1000;

impl Editor {
    // Keep one inode for all clients, including across truncation.
    fn locked(&self) -> io::Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&self.path)?;
        file.lock()?;
        Ok(file)
    }

    pub fn history(&self) -> io::Result<Vec<String>> {
        entries(&mut self.locked()?)
    }

    pub(super) fn record(&self, line: &str) -> io::Result<()> {
        if let Ok(words) = words::split(line)
            && (words.is_empty() || matches!(words[0].as_str(), "exit" | "history"))
        {
            return Ok(());
        }
        let mut file = self.locked()?;
        let lines = entries(&mut file)?;
        if lines.last().is_some_and(|last| last == line) {
            return Ok(());
        }
        if lines.len() >= LIMIT {
            file.rewind()?;
            let mut text = lines[lines.len() + 1 - LIMIT..].join("\n");
            text.push('\n');
            file.write_all(text.as_bytes())?;
            file.set_len(text.len() as u64)?;
        }
        writeln!(file, "{line}")
    }

    pub(super) fn clear_history(&self) -> io::Result<()> {
        self.locked()?.set_len(0)
    }
}

fn entries(file: &mut File) -> io::Result<Vec<String>> {
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(text
        .lines()
        .filter(|line| !line.chars().any(char::is_control))
        .map(String::from)
        .collect())
}
