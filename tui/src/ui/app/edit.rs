//! Where the cursor goes in the draft: by character, word and line. All positions are bytes at the border of a character.

pub(super) fn prev_char(s: &str, i: usize) -> usize {
    s[..i].char_indices().next_back().map_or(0, |(p, _)| p)
}

pub(super) fn next_char(s: &str, i: usize) -> usize {
    s[i..].chars().next().map_or(i, |c| i + c.len_utf8())
}

fn in_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Start of the word before the cursor.
pub(super) fn prev_word(s: &str, i: usize) -> usize {
    s[..i].trim_end_matches(|c| !in_word(c)).trim_end_matches(in_word).len()
}

/// End of the word after the cursor.
pub(super) fn next_word(s: &str, i: usize) -> usize {
    s.len() - s[i..].trim_start_matches(|c| !in_word(c)).trim_start_matches(in_word).len()
}

/// Like `prev_word`, but only spaces end a word, as with Ctrl-W in a shell.
pub(super) fn prev_space(s: &str, i: usize) -> usize {
    s[..i].trim_end().trim_end_matches(|c: char| !c.is_whitespace()).len()
}

pub(super) fn line_start(s: &str, i: usize) -> usize {
    s[..i].rfind('\n').map_or(0, |p| p + 1)
}

pub(super) fn line_end(s: &str, i: usize) -> usize {
    s[i..].find('\n').map_or(s.len(), |p| i + p)
}

/// Characters between the start of the line and the cursor.
pub(super) fn column(s: &str, i: usize) -> usize {
    s[line_start(s, i)..i].chars().count()
}

/// This column in the line that starts at `start`, or the end of a shorter line.
fn at_column(s: &str, start: usize, column: usize) -> usize {
    let line = &s[start..line_end(s, start)];
    start + line.char_indices().nth(column).map_or(line.len(), |(p, _)| p)
}

/// The same column one line up; None in the first line.
pub(super) fn line_up(s: &str, i: usize, column: usize) -> Option<usize> {
    let end = line_start(s, i).checked_sub(1)?;
    Some(at_column(s, line_start(s, end), column))
}

/// The same column one line down; None in the last line.
pub(super) fn line_down(s: &str, i: usize, column: usize) -> Option<usize> {
    let end = line_end(s, i);
    (end < s.len()).then(|| at_column(s, end + 1, column))
}
