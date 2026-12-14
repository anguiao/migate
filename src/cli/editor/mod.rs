//! Blocking input for a connected interactive client.
mod completion;
mod display;
mod history;

use crate::{
    app::catalog::{Candidate, Operation},
    management::Target,
};
use completion::{Menu, complete};
use crossterm::{
    cursor::MoveTo,
    event::{self, Event, KeyCode as Key, KeyEventKind, KeyModifiers},
    execute,
    terminal::{self, Clear, ClearType},
};
use display::Display;
use reedline::LineBuffer;
use std::{io, path::PathBuf};

pub struct Editor {
    path: PathBuf,
    color: bool,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Input {
    Line(String),
    Interrupt,
    Eof,
}

struct RawMode;
impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
    }
}

pub fn clear_screen() -> io::Result<()> {
    execute!(io::stdout(), Clear(ClearType::All), MoveTo(0, 0))
}

impl Editor {
    pub fn new(path: PathBuf, color: bool) -> Self {
        Self { path, color }
    }

    /// The provider receives operation, device for function lookup, and the
    /// selected binding target for sensor source lookup. None means all devices.
    pub fn read_line(
        &self,
        mut provider: impl FnMut(
            Option<Operation>,
            Option<String>,
            Option<Target>,
        ) -> io::Result<Vec<Candidate>>,
    ) -> io::Result<Input> {
        let input = self.edit("migate> ", Some(&mut provider))?;
        if let Input::Line(line) = &input {
            self.record(line)?
        }
        Ok(input)
    }

    pub fn confirm_clear(&self) -> io::Result<bool> {
        if let Input::Line(answer) = self.edit("Clear all command history? [y/N] ", None)?
            && (answer.trim().eq_ignore_ascii_case("y")
                || answer.trim().eq_ignore_ascii_case("yes"))
        {
            self.clear_history()?;
            return Ok(true);
        }
        Ok(false)
    }

    fn edit(&self, prompt: &str, mut provider: Option<&mut Provider<'_>>) -> io::Result<Input> {
        terminal::enable_raw_mode()?;
        let _raw = RawMode;
        let mut display = Display::default();
        let mut buffer = LineBuffer::new();
        let mut menu: Option<Menu> = None;
        let mut navigation = Navigation::default();
        let input = loop {
            display.draw(
                prompt,
                self.color,
                &buffer,
                menu.as_ref(),
                navigation.search.as_deref(),
                false,
            )?;
            let Event::Key(key) = event::read()? else {
                continue;
            };
            if key.kind == KeyEventKind::Release {
                continue;
            }
            let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
            match key.code {
                Key::Char('c') if ctrl => break Input::Interrupt,
                Key::Char('d') if ctrl && buffer.is_empty() => break Input::Eof,
                Key::Char('l') if ctrl => {
                    clear_screen()?;
                    display = Display::default();
                    continue;
                }
                Key::Esc => {
                    if navigation.search.is_some() {
                        buffer.set_buffer(navigation.draft.clone())
                    }
                    navigation = Navigation::default();
                    menu = None;
                    continue;
                }
                Key::Enter => {
                    if let Some(active) = menu.take() {
                        active.accept(&mut buffer);
                        continue;
                    }
                    break Input::Line(buffer.get_buffer().to_owned());
                }
                Key::Up | Key::Down | Key::Tab | Key::BackTab if menu.is_some() => {
                    menu.as_mut()
                        .unwrap()
                        .step(matches!(key.code, Key::Down | Key::Tab));
                    continue;
                }
                Key::Tab if provider.is_some() => {
                    let active = complete(
                        buffer.get_buffer(),
                        buffer.insertion_point(),
                        *provider.as_mut().unwrap(),
                    )?;
                    match active.rows.len() {
                        0 => {}
                        1 => active.accept(&mut buffer),
                        _ => menu = Some(active),
                    }
                    navigation = Navigation::default();
                    continue;
                }
                Key::Char('r') if ctrl && provider.is_some() => {
                    navigation.find(&mut buffer, &self.history()?, None);
                    menu = None;
                    continue;
                }
                Key::Up | Key::Down if provider.is_some() => {
                    navigation.browse(&mut buffer, &self.history()?, key.code == Key::Up);
                    continue;
                }
                Key::Char(_) | Key::Backspace if navigation.search.is_some() && !ctrl => {
                    navigation.find(&mut buffer, &self.history()?, Some(key.code));
                    continue;
                }
                Key::Left => buffer.move_left(),
                Key::Right => buffer.move_right(),
                Key::Home => buffer.move_to_start(),
                Key::End => buffer.move_to_end(),
                Key::Char('a') if ctrl => buffer.move_to_start(),
                Key::Char('e') if ctrl => buffer.move_to_end(),
                Key::Delete => buffer.delete_right_grapheme(),
                Key::Char('d') if ctrl => buffer.delete_right_grapheme(),
                Key::Backspace => buffer.delete_left_grapheme(),
                Key::Char(ch) if !ctrl && !ch.is_control() => buffer.insert_char(ch),
                _ => continue,
            }
            navigation = Navigation::default();
            if let Some(mut active) = menu.take()
                && matches!(key.code, Key::Char(_) | Key::Backspace | Key::Delete)
            {
                active.filter(&buffer);
                if !active.rows.is_empty() {
                    menu = Some(active)
                }
            }
        };
        display.draw(prompt, self.color, &buffer, None, None, true)?;
        Ok(input)
    }
}

type Provider<'a> =
    dyn FnMut(Option<Operation>, Option<String>, Option<Target>) -> io::Result<Vec<Candidate>> + 'a;

#[derive(Default)]
struct Navigation {
    draft: String,
    depth: usize,
    search: Option<String>,
}

impl Navigation {
    fn browse(&mut self, buffer: &mut LineBuffer, entries: &[String], up: bool) {
        if self.depth == 0 {
            self.draft = buffer.get_buffer().into()
        }
        self.search = None;
        self.depth = if up {
            self.depth + 1
        } else {
            self.depth.saturating_sub(1)
        }
        .min(entries.len());
        buffer.set_buffer(
            entries
                .get(entries.len() - self.depth)
                .unwrap_or(&self.draft)
                .clone(),
        );
    }

    fn find(&mut self, buffer: &mut LineBuffer, entries: &[String], key: Option<Key>) {
        if self.search.is_none() {
            self.draft = buffer.get_buffer().into();
            self.depth = 0;
        }
        let query = self.search.get_or_insert_default();
        if let Some(key) = key {
            self.depth = 0;
            match key {
                Key::Backspace => {
                    query.pop();
                }
                Key::Char(c) => query.push(c),
                _ => unreachable!(),
            }
        }
        let mut matches = entries
            .iter()
            .rev()
            .filter(|line| line.contains(query.as_str()));
        if let Some(found) = matches.nth(self.depth) {
            self.depth += 1;
            buffer.set_buffer(found.clone());
        } else if self.depth == 0 || entries.is_empty() {
            buffer.clear()
        }
    }
}

#[cfg(test)]
mod tests;
