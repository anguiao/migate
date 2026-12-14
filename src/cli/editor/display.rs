use super::completion::Menu;
use crossterm::{
    cursor::{MoveToColumn, MoveUp},
    queue,
    terminal::{self, Clear, ClearType},
};
use reedline::LineBuffer;
use std::io::{self, Write};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[derive(Default)]
pub(super) struct Display {
    cursor_row: u16,
}

fn wrap(text: &str, width: usize) -> Vec<&str> {
    let mut lines = Vec::new();
    let (mut start, mut col) = (0, 0);
    for (i, ch) in text.char_indices() {
        let size = ch.width().unwrap_or(0);
        if col + size > width {
            lines.push(&text[start..i]);
            start = i;
            col = 0;
        }
        col += size;
    }
    lines.push(&text[start..]);
    lines
}

impl Display {
    pub fn draw(
        &mut self,
        prompt: &str,
        color: bool,
        buffer: &LineBuffer,
        menu: Option<&Menu>,
        search: Option<&str>,
        finished: bool,
    ) -> io::Result<()> {
        let (cols, rows) = terminal::size()?;
        let width = usize::from(cols.saturating_sub(1).max(2));
        let height = usize::from(rows.max(1));
        let text = format!("{prompt}{}", buffer.get_buffer());
        let lines = wrap(&text, width);
        let cursor = prompt.len() + buffer.insertion_point();
        let mut offset = 0;
        let row = lines
            .iter()
            .position(|l| {
                offset += l.len();
                cursor < offset
            })
            .unwrap_or(lines.len() - 1);
        let column = lines[row][..lines[row].len() + cursor - offset].width();
        let start = if finished {
            0
        } else {
            (row + 1).saturating_sub(height)
        };
        let end = if finished {
            lines.len()
        } else {
            lines.len().min(start + height)
        };
        let mut out = io::stdout().lock();
        if self.cursor_row > 0 {
            queue!(out, MoveUp(self.cursor_row))?
        }
        queue!(out, MoveToColumn(0), Clear(ClearType::FromCursorDown))?;
        for (i, line) in lines[start..end].iter().enumerate() {
            if i > 0 {
                write!(out, "\r\n")?
            }
            if color && start + i == 0 && line.starts_with(prompt) {
                write!(out, "\x1b[36m{prompt}\x1b[0m{}", &line[prompt.len()..])?;
            } else {
                write!(out, "{line}")?
            }
        }
        if finished {
            write!(out, "\r\n")?;
            return out.flush();
        }
        let limit = (height - (end - start)).min(9);
        let mut extra = 0;
        if let Some(menu) = menu {
            extra = draw_menu(&mut out, menu, width, limit, color)?;
        } else if let Some(query) = search
            && limit > 0
        {
            write!(
                out,
                "\r\n{}",
                wrap(&format!("reverse search: {query}"), width)[0]
            )?;
            extra = 1;
        }
        let up = end - 1 - row + extra;
        if up > 0 {
            queue!(out, MoveUp(up as u16))?
        }
        queue!(out, MoveToColumn(column as u16))?;
        self.cursor_row = (row - start) as u16;
        out.flush()
    }
}

fn draw_menu(
    out: &mut impl Write,
    menu: &Menu,
    width: usize,
    limit: usize,
    color: bool,
) -> io::Result<usize> {
    let names = menu
        .rows
        .iter()
        .map(|r| r.name.width())
        .max()
        .unwrap()
        .min(width / 3);
    let ids = menu
        .rows
        .iter()
        .map(|r| r.id.width())
        .max()
        .unwrap()
        .min(width / 3);
    let footer = "↑↓ select · Enter complete · Esc cancel";
    let show_footer = limit > 2 && width >= footer.width();
    let capacity = limit - usize::from(show_footer);
    let mut used = 0;
    let start = (menu.selected + 1).saturating_sub(capacity.max(1));
    let mut entries = std::collections::VecDeque::new();
    for (i, r) in menu.rows.iter().enumerate().skip(start) {
        let selected = i == menu.selected;
        let marker = if selected { "›" } else { " " };
        let text = format!(
            "{marker} {}{}{}{}{}",
            r.name,
            " ".repeat(2 + names.saturating_sub(r.name.width())),
            r.id,
            " ".repeat(2 + ids.saturating_sub(r.id.width())),
            r.detail
        );
        let lines = wrap(text.trim_end(), width)
            .into_iter()
            .take(capacity)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if i > menu.selected && used + lines.len() > capacity {
            break;
        }
        used += lines.len();
        entries.push_back((selected, lines));
        while used > capacity {
            used -= entries.pop_front().unwrap().1.len()
        }
        if used == capacity && i >= menu.selected {
            break;
        }
    }
    for (selected, lines) in entries {
        for line in lines {
            if selected && color {
                write!(out, "\r\n\x1b[7m{line}\x1b[0m")?
            } else {
                write!(out, "\r\n{line}")?
            }
        }
    }
    if show_footer {
        write!(out, "\r\n{footer}")?;
        used += 1;
    }
    Ok(used)
}
