/// Split one submitted line without expansion, comments or shell execution.
pub(super) fn split(line: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut chars = line.chars();
    let mut word = None;
    let mut quote = None;
    while let Some(ch) = chars.next() {
        if ch.is_whitespace() && quote.is_none() {
            if let Some(value) = word.take() {
                words.push(value);
            }
            continue;
        }
        let current = word.get_or_insert_with(String::new);
        match ch {
            '\\' if quote != Some('\'') => {
                current.push(chars.next().ok_or("Missing character after backslash")?);
            }
            c if Some(c) == quote => quote = None,
            '\'' | '"' if quote.is_none() => quote = Some(ch),
            _ => current.push(ch),
        }
    }
    if quote.is_some() {
        return Err("Unclosed quote".into());
    }
    words.extend(word);
    Ok(words)
}
