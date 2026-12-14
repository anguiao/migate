use std::ops::Range;

/// Split one submitted line without expansion, comments or shell execution.
pub(super) fn split(line: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    scan(line, |_, value| words.push(value))?;
    Ok(words)
}

/// An unfinished quote or escape is expected while completing a token.
pub(super) fn at_cursor(line: &str, cursor: usize) -> (Vec<String>, Range<usize>, String) {
    let mut before = Vec::new();
    let mut span = cursor..cursor;
    let _ = scan(line, |range, value| {
        if range.end < cursor {
            before.push(value);
        } else if range.start <= cursor {
            span = range;
        }
    });
    let mut prefix = String::new();
    let _ = scan(&line[span.start..cursor], |_, value| prefix = value);
    (before, span, prefix)
}

fn scan(line: &str, mut emit: impl FnMut(Range<usize>, String)) -> Result<(), String> {
    let mut chars = line.char_indices();
    let mut start = None;
    let mut word = String::new();
    let mut quote = None;
    while let Some((i, ch)) = chars.next() {
        if ch.is_whitespace() && quote.is_none() {
            if let Some(offset) = start.take() {
                emit(offset..i, std::mem::take(&mut word));
            }
            continue;
        }
        let offset = *start.get_or_insert(i);
        match ch {
            '\\' if quote != Some('\'') => {
                let Some((_, escaped)) = chars.next() else {
                    emit(offset..line.len(), word);
                    return Err("Missing character after backslash".into());
                };
                word.push(escaped);
            }
            c if Some(c) == quote => quote = None,
            '\'' | '"' if quote.is_none() => quote = Some(ch),
            _ => word.push(ch),
        }
    }
    if let Some(offset) = start {
        emit(offset..line.len(), word)
    }
    if quote.is_some() {
        return Err("Unclosed quote".into());
    }
    Ok(())
}
