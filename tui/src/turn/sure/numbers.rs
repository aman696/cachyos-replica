//! The numbers of two calculations, compared by kestrel and not by Qwen.

use super::report::{line, marked};

/// Relative difference that rounding can explain.
const TOLERANCE: f64 = 0.005;
pub(super) const MARK: &str = "RESULT";
/// Units that can have a prefix such as "m" or "k".
const BASES: [&str; 20] = ["V", "A", "W", "Hz", "F", "H", "J", "s", "m", "g", "N", "Pa", "Ω", "ohm", "ohms", "eV", "C", "Wh", "Ah", "L"];

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Value {
    /// What it is, such as "I_total".
    pub(super) name: String,
    /// As Qwen wrote it, with its unit.
    pub(super) text: String,
    pub(super) unit: String,
    number: f64,
    /// Written without a point or an exponent: a count has to be the same exactly.
    whole: bool,
}

/// The lines "RESULT: name = number unit".
pub(super) fn results(text: &str) -> Vec<Value> {
    text.lines().filter_map(|l| value(marked(l, MARK)?)).collect()
}

fn value(s: &str) -> Option<Value> {
    let s = s.replace(['*', '`', '$'], "");
    let (name, right) = s.rsplit_once(['=', '≈']).unwrap_or(("", &s));
    let right = right.trim().trim_start_matches(['~', '≈', ' ']);
    let (number, len, whole) = number(right)?;
    // "3.3 V (rounded)"
    let unit = right[len..].split(['(', ',', ';']).next().unwrap_or("").trim().trim_end_matches(['.', ')']).to_string();
    let text = line(format!("{} {}", right[..len].trim(), unit).trim());
    Some(Value { name: line(name), text, unit, number, whole })
}

/// The number at the start of `s`, the bytes it takes, and whether it is written as a whole number.
fn number(s: &str) -> Option<(f64, usize, bool)> {
    let (a, n, whole) = plain_number(s)?;
    let after = &s[n..];
    let rest = after.trim_start();
    // a fraction
    if let Some(r) = rest.strip_prefix('/') {
        if let Some((b, m, true)) = plain_number(r).filter(|b| b.0 != 0.0 && whole) {
            return Some((a / b, s.len() - r.len() + m, false));
        }
    }
    // 1.5 × 10^-3
    for sign in ["×", "x", "*", "·"] {
        let Some(r) = rest.strip_prefix(sign).map(str::trim_start).and_then(|r| r.strip_prefix("10")) else { continue };
        let raised: String = r.chars().map_while(|c| match c {
            '^' | '{' | '}' => Some(' '),
            '⁻' | '−' | '-' => Some('-'),
            '⁰' => Some('0'),
            '¹' => Some('1'),
            '²' => Some('2'),
            '³' => Some('3'),
            '⁴'..='⁹' => char::from_digit(c as u32 - '⁰' as u32, 10),
            c if c.is_ascii_digit() => Some(c),
            _ => None,
        }).collect();
        let used: usize = r.chars().take(raised.chars().count()).map(char::len_utf8).sum();
        if let Ok(e) = raised.replace(' ', "").parse::<i32>() {
            return Some((a * 10f64.powi(e), s.len() - r.len() + used, false));
        }
    }
    Some((a, n, whole))
}

fn plain_number(s: &str) -> Option<(f64, usize, bool)> {
    let mut at = s.len() - s.trim_start().len();
    let mut text = String::new();
    if let Some(sign) = s[at..].chars().next().filter(|c| matches!(c, '-' | '−' | '+')) {
        text.push(if sign == '+' { '+' } else { '-' });
        at += sign.len_utf8();
    }
    let digits: String = s[at..].chars().take_while(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '_')).collect();
    let digits = digits.trim_end_matches(['.', ',']);
    if !digits.contains(|c: char| c.is_ascii_digit()) {
        return None;
    }
    at += digits.len();
    // 1,234.5 has thousands, 0,25 a decimal comma
    let thousands = digits.split(',').skip(1).all(|p| p.split('.').next().unwrap_or("").len() == 3) && !digits.starts_with("0,");
    text.push_str(&digits.replace('_', "").replace(',', if thousands { "" } else { "." }));
    let mut whole = !text.contains('.');
    if let Some(e) = s[at..].strip_prefix(['e', 'E']) {
        let sign = usize::from(e.starts_with(['-', '+']));
        let n = e[sign..].chars().take_while(char::is_ascii_digit).count();
        if n > 0 {
            text.push('e');
            text.push_str(&e[..sign + n]);
            at += 1 + sign + n;
            whole = false;
        }
    }
    text.parse().ok().filter(|v: &f64| v.is_finite()).map(|v| (v, at, whole))
}

/// The only number in a few words, with its unit: "about 5 V at most".
pub(super) fn only_number(s: &str) -> Option<Value> {
    let words: Vec<&str> = s.split_whitespace().collect();
    let digits = |w: &str| w.trim_start_matches(['-', '−', '(', '~', '≈']).starts_with(|c: char| c.is_ascii_digit());
    let at = words.iter().position(|w| digits(w)).filter(|_| words.iter().filter(|w| digits(w)).count() == 1)?;
    let unit = words.get(at + 1).map(|w| w.trim_end_matches(['.', ',', ')'])).filter(|w| is_unit(w)).unwrap_or("");
    value(&format!("{} {}", words[at].trim_start_matches(['(', '~', '≈']), unit))
}

fn is_unit(w: &str) -> bool {
    w == "%" || scale(w) != (1.0, w.to_string()) || BASES.contains(&w)
}

/// The factor of a unit and the unit without its prefix: "mA" is 0.001 and "A".
fn scale(unit: &str) -> (f64, String) {
    let u = unit.trim();
    if let Some((a, b)) = u.split_once('/') {
        let ((x, a), (y, b)) = (scale(a), scale(b));
        return (x / y, format!("{}/{}", a, b));
    }
    let known = match u.to_lowercase().as_str() {
        // how a number is written is no unit
        "" | "fraction" | "decimal" | "float" | "exact" | "approx" | "approximately" | "rounded" => Some((1.0, "")),
        "%" | "percent" => Some((0.01, "")),
        "ohm" | "ohms" | "ω" => Some((1.0, "Ω")),
        "volt" | "volts" => Some((1.0, "V")),
        "amp" | "amps" | "ampere" | "amperes" => Some((1.0, "A")),
        "watt" | "watts" => Some((1.0, "W")),
        "hertz" => Some((1.0, "Hz")),
        "farad" | "farads" => Some((1.0, "F")),
        "joule" | "joules" => Some((1.0, "J")),
        "sec" | "second" | "seconds" => Some((1.0, "s")),
        "min" | "minute" | "minutes" => Some((60.0, "s")),
        "hour" | "hours" | "hr" => Some((3600.0, "s")),
        "day" | "days" => Some((86400.0, "s")),
        "metre" | "metres" | "meter" | "meters" => Some((1.0, "m")),
        _ if u == "h" => Some((3600.0, "s")),
        _ => None,
    };
    if let Some((f, base)) = known {
        return (f, base.into());
    }
    let same = |b: &str| if b.starts_with("ohm") { "Ω".to_string() } else { b.to_string() };
    if BASES.contains(&u) {
        return (1.0, same(u));
    }
    let mut c = u.chars();
    let factor = match c.next() {
        Some('p') => 1e-12,
        Some('n') => 1e-9,
        Some('µ' | 'μ' | 'u') => 1e-6,
        Some('m') => 1e-3,
        Some('c') => 1e-2,
        Some('k' | 'K') => 1e3,
        Some('M') => 1e6,
        Some('G') => 1e9,
        _ => return (1.0, u.into()),
    };
    let rest = c.as_str();
    if BASES.contains(&rest) { (factor, same(rest)) } else { (1.0, u.into()) }
}

impl Value {
    pub(super) fn same(&self, other: &Value) -> bool {
        let ((x, a), (y, b)) = (scale(&self.unit), scale(&other.unit));
        // a unit that one of them left out
        let (x, y) = if a == b { (x * self.number, y * other.number) } else if self.unit.is_empty() || other.unit.is_empty() { (self.number, other.number) } else { return false };
        if self.whole && other.whole && a.is_empty() && b.is_empty() {
            return x == y;
        }
        (x - y).abs() <= TOLERANCE * x.abs().max(y.abs())
    }

    fn key(&self) -> String {
        self.name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
    }
}

/// Each value of `a` with that of `b` for the same thing: by its name, or by its place if there are as many.
pub(super) fn pairs<'a>(a: &'a [Value], b: &'a [Value]) -> Vec<(&'a Value, Option<&'a Value>)> {
    a.iter().enumerate().map(|(i, v)| {
        // the second result of a name belongs to the second one of that name
        let nth = a[..i].iter().filter(|o| o.key() == v.key()).count();
        (v, b.iter().filter(|o| o.key() == v.key()).nth(nth).or(if a.len() == b.len() { b.get(i) } else { None }))
    }).collect()
}

/// Are all values of `a` in `b`, and the same?
pub(super) fn all_same(a: &[Value], b: &[Value]) -> bool {
    !a.is_empty() && pairs(a, b).iter().all(|(v, o)| o.is_some_and(|o| v.same(o)))
}

/// "I = 21.8 mA, U = 7.2 V"
pub(super) fn list(values: &[Value]) -> String {
    values.iter().map(|v| if v.name.is_empty() { v.text.clone() } else { format!("{} = {}", v.name, v.text) }).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(s: &str) -> Value {
        value(s).unwrap_or_else(|| panic!("{}", s))
    }

    #[test]
    fn numbers_as_qwen_writes_them() {
        for (s, want, unit) in [
            ("I = 21.8182 mA", 21.8182, "mA"), ("= -3", -3.0, ""), ("x = −1,234.5 V", -1234.5, "V"), ("x = 0,25", 0.25, ""), ("p = 1/6", 1.0 / 6.0, ""), ("C = 1.5e-3 F", 1.5e-3, "F"),
            ("C = 1.5 × 10^-3 F", 1.5e-3, "F"), ("C = 2×10⁻⁹ F", 2e-9, "F"), ("n = 12,870", 12870.0, ""), ("V at R=5k = **3.3 V** (rounded)", 3.3, "V"), ("p ≈ 51.7747 %", 51.7747, "%"), ("t = 20 s.", 20.0, "s"),
            ("42", 42.0, ""), ("v = 5 m/s", 5.0, "m/s"), ("I = 2.1 A)", 2.1, "A"),
        ] {
            let v = one(s);
            assert!((v.number - want).abs() <= want.abs() * 1e-12 && v.unit == unit, "{}: {:?}", s, v);
        }
        assert!(value("x = none").is_none() && value("").is_none() && value("x = ?").is_none());
        assert_eq!(results("Text = 5\n**RESULT:** a = 1 V\nRESULT: b = ? V\n- RESULT: c = 2").iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["a", "c"]);
    }

    #[test]
    fn what_counts_as_the_same() {
        for (a, b) in [("21.8182 mA", "0.0218182 A"), ("21.82 mA", "21.8182 mA"), ("4.7 kΩ", "4700 ohm"), ("0.5177", "51.77 %"), ("90 min", "1.5 h"), ("36 km/h", "10 m/s"), ("3.3", "3.3 V"), ("0", "0.0"), ("1592 Hz", "1591.55 Hz"), ("1/3", "0.333333"), ("100 nF", "0.1 uF")] {
            assert!(one(a).same(&one(b)) && one(b).same(&one(a)), "{} {}", a, b);
        }
        for (a, b) in [("1001", "1000"), ("21.8 mA", "21.8 A"), ("5 V", "5 A"), ("-3", "3"), ("0.02", "0.0202"), ("2.2 kΩ", "2.2 MΩ"), ("0", "0.1")] {
            assert!(!one(a).same(&one(b)), "{} {}", a, b);
        }
    }

    #[test]
    fn the_only_number_in_a_few_words() {
        assert!(only_number("about 5 V").unwrap().same(&only_number("5000 mV at most").unwrap()));
        assert!(only_number("5 apples").unwrap().same(&only_number("(5) pieces").unwrap()) && !only_number("in 1969").unwrap().same(&only_number("1968.").unwrap()));
        assert!(only_number("3 or 4").is_none() && only_number("yes").is_none());
    }

    #[test]
    fn values_are_paired_by_name_or_place() {
        let r = |s: &str| results(&s.split('|').map(|p| format!("RESULT: {}\n", p)).collect::<String>());
        assert!(all_same(&r("I = 2 A|U = 5 V"), &r("U = 5 V|i = 2.0 A")));
        assert!(all_same(&r("I = 2 A"), &r("current = 2 A")));
        assert!(!all_same(&r("I = 2 A|U = 5 V"), &r("I = 2 A")) && !all_same(&[], &[]) && !all_same(&r("I = 2 A|U = 5 V"), &r("I = 2 A|U = 6 V")));
        assert_eq!(list(&r("I = 2 A|7")), "I = 2 A, 7");
        // the same thing twice, once as a fraction and once as a decimal number
        let twice = r("P = 3/7 fraction|P = 0.428571 float");
        assert!(all_same(&twice, &twice) && all_same(&twice, &r("P = 0.428571 decimal|P = 3/7")) && !all_same(&twice, &r("P = 3/7 fraction|P = 0.52 float")));
    }
}
