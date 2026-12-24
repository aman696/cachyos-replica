//! What was typed into a terminal since the last line that surely ended. A command can be sent in pieces, so the rules for
//! commands always look at all of it.

/// Pieces and bytes that are kept.
const PIECES: usize = 32;
const KEEP: usize = 32 * 1024;
/// Bytes of one line. The kernel cuts a line after 4095, and then another command would run than the one that was checked.
pub(super) const LINE: usize = 4000;

#[derive(Default)]
pub(super) struct Typed {
    /// As it was sent, with a line end for each Enter.
    pieces: Vec<String>,
    /// A key was sent that may have changed the line, so nobody knows what the next Enter runs.
    pub(super) unseen: bool,
    /// The start of an unfinished command was too long to keep, so from now on every Enter needs a yes.
    lost: bool,
}

impl Typed {
    /// All that is not finished, and `new`.
    pub(super) fn whole(&self, new: &str) -> String {
        self.pieces.concat() + new
    }

    /// Every way in which a program can get `new`: after all that was sent before, or only after a part of that, because
    /// Ctrl-C or the program itself has thrown the start away. A backslash at the end of a line joins it with the next one.
    pub(super) fn readings(&self, new: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for i in 0..=self.pieces.len() {
            let s = self.pieces[i..].concat() + new;
            let joined = s.replace("\\\n", "");
            for s in [s, joined] {
                if !s.trim().is_empty() && !out.contains(&s) {
                    out.push(s);
                }
            }
        }
        out
    }

    /// The bytes of its longest line, together with `new`.
    pub(super) fn longest(&self, new: &str) -> usize {
        self.whole(new).split('\n').map(str::len).max().unwrap_or(0)
    }

    /// `new` was sent. After an Enter nothing is kept, unless the command can go on in the next line.
    pub(super) fn add(&mut self, new: &str) {
        if new.contains('\n') {
            self.unseen = self.lost;
        }
        if !new.is_empty() {
            self.pieces.push(new.to_string());
        }
        let whole = self.whole("");
        if whole.ends_with('\n') && !goes_on(&whole) {
            self.pieces.clear();
        }
        if self.pieces.len() > PIECES {
            let first = self.pieces.remove(0);
            self.pieces[0].insert_str(0, &first);
        }
        if whole.len() > KEEP {
            self.pieces.clear();
            (self.lost, self.unseen) = (true, true);
        }
    }
}

/// Can a shell or a program wait for more after this text? Asked for every line of it as the first one, because quotes in
/// what other programs read (don't) say nothing. Better too often: then only more text is looked at than needed.
fn goes_on(text: &str) -> bool {
    let starts = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).filter(|i| *i < text.len());
    starts.into_iter().any(|i| open_end(&text[i..]))
}

fn open_end(text: &str) -> bool {
    let line = text.strip_suffix('\n').unwrap_or(text);
    if (line.len() - line.trim_end_matches('\\').len()) % 2 == 1 || line.trim_end().ends_with(['|', '(', '{', '[']) || line.trim_end().ends_with("&&") {
        return true;
    }
    let (mut quote, mut depth, mut chars) = (None, 0i32, text.chars());
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if q == c => quote = None,
            (Some('\''), _) => {}
            (_, '\\') => drop(chars.next()),
            (Some(_), _) => {}
            (None, '\'' | '"' | '`') => quote = Some(c),
            (None, '(' | '{' | '[') => depth += 1,
            (None, ')' | '}' | ']') => depth -= 1,
            _ => {}
        }
    }
    quote.is_some() || depth > 0 || open_heredoc(text)
}

/// `<<EOF` without a line EOF after it.
fn open_heredoc(text: &str) -> bool {
    text.match_indices("<<").any(|(i, _)| {
        let rest = text[i + 2..].trim_start_matches('-');
        let (line, body) = rest.split_once('\n').unwrap_or((rest, ""));
        let mark: String = line.trim_start().chars().take_while(|c| !c.is_whitespace() && !";|&<>()".contains(*c)).filter(|c| !"'\"\\".contains(*c)).collect();
        !mark.is_empty() && !body.split('\n').any(|l| l.trim_start_matches('\t') == mark)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(parts: &[&str]) -> Typed {
        let mut t = Typed::default();
        parts.iter().for_each(|p| t.add(p));
        t
    }

    #[test]
    fn pieces_are_read_together_and_apart() {
        let t = typed(&["ls\n", "cu", "rl"]);
        assert_eq!(t.whole(" x"), "curl x");
        assert_eq!(t.readings(" x"), ["curl x", "rl x", " x"]);
        assert!(t.readings("\n").contains(&"curl\n".to_string()) && !t.readings("\n").contains(&"\n".to_string()));
        assert!(typed(&["cu\\\n"]).readings("rl x").contains(&"curl x".to_string()));
        assert_eq!(typed(&["ab", "c\nde"]).longest("f"), 3);
    }

    #[test]
    fn what_can_go_on_is_kept() {
        for open in [
            "curl \\\n", "curl x |\n", "make &&\n", "echo 'a\n", "echo \"a\n", "x=$(date\n", "python3 - <<EOF\nimport os\n", "cat <<'E'\nx\n", "cat <<-E\n", "f() {\n", "print(\n", "don't\n",
            "echo \"a\\\"\n", "a = [\n", "say \"it's\"; echo 'b\n", "it's\necho 'b\n",
        ] {
            assert_eq!(typed(&[open]).whole(""), open);
        }
        for done in ["ls\n", "echo 'a' \"b\"\n", "cat <<EOF\nx\nEOF\n", "cat <<-E\n\tE\n", "echo \\\\\n", "x=$(date)\n", "a || b\n", "sleep 1 &\n"] {
            assert_eq!(typed(&[done]).whole(""), "", "{:?}", done);
        }
    }

    #[test]
    fn nothing_grows_without_end() {
        let mut t = typed(&["curl"]);
        (0..100).for_each(|_| t.add(" -s"));
        assert!(t.pieces.len() == PIECES && t.whole("").starts_with("curl -s -s"), "the start is still there");
        assert!(!t.unseen);
        let line = format!("{}\\\n", " -s".repeat(1000));
        (0..12).for_each(|_| t.add(&line));
        assert!(t.unseen && t.whole("").len() < KEEP, "the start is lost, and that counts");
        let mut t = typed(&["it's\n"]);
        t.unseen = true;
        t.add("\n");
        assert!(!t.unseen);
    }
}
