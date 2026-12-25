//! The front matter of a SKILL.md: `name` and `description` between two `---` lines. Other keys are skipped. It reads the
//! part of YAML that such files use: plain, quoted, folded (`>`) and literal (`|`) values.

#[derive(Debug, PartialEq)]
pub struct Front {
    pub name: Option<String>,
    pub description: Option<String>,
}

/// Err: why the file has no front matter that can be read.
pub fn parse(text: &str) -> Result<Front, String> {
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return Err("SKILL.md does not begin with ---".into());
    }
    let mut head = Vec::new();
    loop {
        match lines.next() {
            None => return Err("the part between --- and --- in SKILL.md has no end".into()),
            Some(l) if l.trim_end() == "---" => break,
            Some(l) => head.push(l.trim_end()),
        }
    }
    let mut front = Front { name: None, description: None };
    let mut i = 0;
    while i < head.len() {
        let line = head[i];
        i += 1;
        // what belongs to a value stands further in, or is empty
        let more = head[i..].iter().take_while(|l| l.is_empty() || l.starts_with([' ', '\t'])).count();
        let rest = &head[i..i + more];
        i += more;
        let Some((key, first)) = line.split_once(':') else { continue };
        let into = match key.trim_end() {
            "name" => &mut front.name,
            "description" => &mut front.description,
            _ => continue,
        };
        *into = Some(value(first.trim(), rest).map_err(|e| format!("{} in SKILL.md: {}", key.trim_end(), e))?).filter(|v| !v.is_empty());
    }
    Ok(front)
}

fn value(first: &str, rest: &[&str]) -> Result<String, String> {
    match first.chars().next() {
        Some(style @ ('>' | '|')) => Ok(block(rest, style == '>')),
        Some(quote @ ('"' | '\'')) => quoted(&joined(first, rest)[1..], quote),
        _ => Ok(without_remark(&joined(first, rest)).trim().to_string()),
    }
}

/// A value over several lines is one text.
fn joined(first: &str, rest: &[&str]) -> String {
    [first].iter().chain(rest).map(|l| l.trim()).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ")
}

fn without_remark(s: &str) -> &str {
    if s.starts_with('#') { "" } else { s.split_once(" #").map_or(s, |(v, _)| v) }
}

fn quoted(s: &str, quote: char) -> Result<String, String> {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' if quote == '\'' && chars.peek() == Some(&'\'') => {
                chars.next();
                out.push('\'');
            }
            c if c == quote => return Ok(out.trim().to_string()),
            '\\' if quote == '"' => match chars.next() {
                Some('n' | 't') => out.push(' '),
                Some(c @ ('"' | '\\' | '/')) => out.push(c),
                _ => return Err("an escape in the quotes is not known here".into()),
            },
            c => out.push(c),
        }
    }
    Err("the quotes have no end".into())
}

/// `folded`: line breaks become spaces, but an empty line stays one.
fn block(lines: &[&str], folded: bool) -> String {
    let indent = |l: &str| l.len() - l.trim_start().len();
    let left = lines.iter().filter(|l| !l.is_empty()).map(|l| indent(l)).min().unwrap_or(0);
    let mut out = String::new();
    for l in lines.iter().map(|l| l.get(left..).unwrap_or("")) {
        if l.is_empty() {
            out.push('\n');
            continue;
        }
        if !out.is_empty() && !out.ends_with('\n') {
            out.push(if folded { ' ' } else { '\n' });
        }
        out.push_str(l);
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn description(yaml: &str) -> Result<String, String> {
        parse(&format!("---\nname: x\n{}\nmetadata:\n  description: wrong\n  version: \"64\"\n---\nbody", yaml)).map(|f| {
            assert_eq!(f.name.as_deref(), Some("x"), "{}", yaml);
            f.description.unwrap_or_default()
        })
    }

    #[test]
    fn values_as_skills_write_them() {
        for (yaml, want) in [
            ("description: Fix a defect: when it is wrong", "Fix a defect: when it is wrong"),
            ("description: Plain over\n  two lines # a remark", "Plain over two lines"),
            ("description: C# code", "C# code"),
            ("description: \"Say \\\"hi\\\": now\" # remark", "Say \"hi\": now"),
            ("description: 'It''s here'", "It's here"),
            ("description: \"over\n  two lines\"", "over two lines"),
            ("description: >-\n  one\n  two\n\n  three", "one two\nthree"),
            ("description: >\n    one\n    two", "one two"),
            ("description: |\n  one\n    two\n", "one\n  two"),
            ("description:\n  on the next line", "on the next line"),
            ("description:", ""),
            ("license: MIT\ndescription: a\nallowed-tools:\n  - Bash", "a"),
            ("\ndescription: größe", "größe"),
        ] {
            assert_eq!(description(yaml).as_deref(), Ok(want), "{}", yaml);
        }
    }

    #[test]
    fn broken_front_matter_is_an_error_and_no_panic() {
        for text in ["", "# Title", "---", "---\nname: x\n", "--\nname: x\n--\n"] {
            assert!(parse(text).is_err(), "{:?}", text);
        }
        for yaml in ["description: \"no end", "description: 'no end", "description: \"\\", "description: \"\\x41\""] {
            assert!(description(yaml).is_err(), "{:?}", yaml);
        }
        assert_eq!(parse("\u{feff}---\r\nname: x\r\n---\r\n").unwrap().name.as_deref(), Some("x"));
        assert_eq!(parse("---\n: \n:::\n\"\n---\n").unwrap(), Front { name: None, description: None });
    }
}
