//! Writing numbers the way Java does, plainly and with a pattern such as `#,##0.00`.
use crate::error::{EsError, Res};

/// A number as Java writes it: 0.5, 1.0, 1.0E7.
pub fn java_number(v: f64) -> String { if v.is_finite() && v != 0.0 { spelled(&serde_json::to_string(&v).expect("it's a number")) } else { odd(v) } }
/// The same for one with 32 bits.
pub fn java_single(v: f32) -> String { if v.to_bits() == 1 { "1.4E-45".into() } else if v.is_finite() && v != 0.0 { spelled(&serde_json::to_string(&v).expect("it's a number")) } else { odd(f64::from(v)) } }
fn odd(v: f64) -> String { if v.is_infinite() { if v > 0.0 { "Infinity".into() } else { "-Infinity".into() } } else { format!("{v:?}") } }
/// The digits as JSON has them, in Java's form. (Rust's own `{}` has other last digits for a number right between two.)
fn spelled(json: &str) -> String {
    let (sign, s) = json.strip_prefix('-').map_or(("", json), |s| ("-", s));
    let (n, e) = s.split_once(['e', 'E']).map_or((s, 0), |(n, e)| (n, e.parse::<i32>().unwrap_or(0)));
    let (whole, part) = n.split_once('.').unwrap_or((n, ""));
    let all = format!("{whole}{part}");
    // Where the point is in what's left without the zeros around it.
    let digits = all.trim_start_matches('0');
    let point = whole.len() as i32 + e - (all.len() - digits.len()) as i32;
    let digits = digits.trim_end_matches('0');
    let zeros = |n: i32| "0".repeat(n.max(0) as usize);
    let or = |s: &str| if s.is_empty() { "0".to_string() } else { s.to_string() };
    if !(-2..=7).contains(&point) { return format!("{sign}{}.{}E{}", &digits[..1], or(&digits[1..]), point - 1) }
    if point <= 0 { return format!("{sign}0.{}{digits}", zeros(-point)) }
    let at = (point as usize).min(digits.len());
    format!("{sign}{}{}.{}", &digits[..at], zeros(point - digits.len() as i32), or(&digits[at..]))
}

/// Java's `DecimalFormat`: digits, grouping, percent, and text around them.
#[derive(Clone, Debug, PartialEq)]
pub struct Decimal { before: String, after: String, negative: Option<(String, String)>, whole: usize, least: usize, most: usize, point: bool, group: usize, times: f64 }

impl Decimal {
    pub fn parse(pattern: &str) -> Res<Self> {
        let bad = || EsError::bad(format!("Malformed pattern \"{pattern}\""));
        let mut at = pattern.chars().peekable();
        let first = part(&mut at, pattern)?;
        let negative = match at.next() { None => None, Some(_) => { let n = part(&mut at, pattern)?; if at.next().is_some() { return Err(bad()) } Some((n.before, n.after)) } };
        let Part { before, after, digits, times } = first;
        // Without anything in it, it's as many digits as it takes, in groups of three.
        if pattern.is_empty() { return Ok(Decimal { before, after, negative: None, whole: 0, least: 0, most: usize::MAX, point: false, group: 3, times }) }
        if digits.contains('E') { return Err(EsError::unsupported(format!("[E] in the number format [{pattern}]"))) }
        let (whole, fraction) = digits.split_once('.').map_or((digits.as_str(), None), |(w, f)| (w, Some(f)));
        let fraction = fraction.unwrap_or_default();
        let plain: String = whole.chars().filter(|c| *c != ',').collect();
        // Zeros are in the middle: after the # of the whole part, and before those of the fraction.
        if fraction.contains([',', '.']) || plain.trim_start_matches('#').contains('#') || fraction.trim_start_matches('0').contains('0') || whole.ends_with(',') { return Err(bad()) }
        let mut least = fraction.chars().filter(|c| *c == '0').count();
        let mut zeros = plain.chars().filter(|c| *c == '0').count();
        // At least one digit before the point, unless it's a pattern without a point.
        if zeros == 0 && least == 0 && digits.contains('.') { if plain.is_empty() { least = 1 } else { zeros = 1 } }
        let group = whole.rsplit_once(',').map_or(0, |(_, g)| g.len());
        Ok(Decimal { before, after, negative, whole: zeros, least, most: fraction.len(), point: digits.ends_with('.'), group, times })
    }
    pub fn show(&self, v: f64) -> String {
        if v.is_nan() { return "NaN".into() }
        let v = v * self.times;
        let text = if v.is_infinite() { None } else {
            // Java has no more digits than it takes to tell the number from others.
            let short = v.abs().to_string();
            Some(if short.split_once('.').map_or(0, |(_, f)| f.len()) <= self.most { short } else { format!("{:.*}", self.most, v.abs()) })
        };
        self.dressed(text, v.is_sign_negative())
    }
    /// A whole number, with all of its digits.
    pub fn show_whole(&self, n: i64) -> String { self.dressed(Some((i128::from(n).abs() * self.times as i128).to_string()), n < 0) }
    /// The digits of a number, or none for infinity, with everything around them.
    fn dressed(&self, text: Option<String>, negative: bool) -> String {
        let number = if let Some(text) = text {
            let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
            let fraction = format!("{:0<1$}", fraction.trim_end_matches('0'), self.least);
            let mut whole = format!("{:0>1$}", whole.trim_start_matches('0'), self.whole);
            if whole.is_empty() && fraction.is_empty() { whole = "0".into() }
            if self.group > 0 {
                let n = whole.len();
                whole = whole.char_indices().flat_map(|(i, c)| ((i > 0 && (n - i) % self.group == 0).then_some(',')).into_iter().chain([c])).collect();
            }
            if fraction.is_empty() && !self.point { whole } else { format!("{whole}.{fraction}") }
        } else { "∞".into() };
        match (&self.negative, negative) {
            (_, false) => format!("{}{number}{}", self.before, self.after),
            (None, true) => format!("-{}{number}{}", self.before, self.after),
            (Some((b, a)), true) => format!("{b}{number}{a}"),
        }
    }
}

struct Part { before: String, after: String, digits: String, times: f64 }
/// Up to a `;`, which comes before what negative numbers look like.
fn part(at: &mut std::iter::Peekable<std::str::Chars>, pattern: &str) -> Res<Part> {
    let (mut p, mut quoted) = (Part { before: String::new(), after: String::new(), digits: String::new(), times: 1.0 }, false);
    let mut done = false;
    while let Some(c) = at.next_if(|c| *c != ';' || quoted) {
        if c == '\'' { if at.next_if_eq(&'\'').is_none() { quoted = !quoted; continue } }
        else if !quoted && "#0,.".contains(c) || !quoted && c == 'E' && !p.digits.is_empty() && !done && at.peek() == Some(&'0') {
            if done { return Err(EsError::bad(format!("Unquoted special character '{c}' in pattern \"{pattern}\""))) }
            p.digits.push(c);
            continue;
        }
        if !p.digits.is_empty() { done = true }
        let c = match c {
            '%' | '\u{2030}' if !quoted => { if p.times != 1.0 { return Err(EsError::bad(format!("Too many percent/per mille characters in pattern \"{pattern}\""))) } p.times = if c == '%' { 100.0 } else { 1000.0 }; c }
            '\u{a4}' if !quoted => return Err(EsError::unsupported(format!("[\u{a4}] in the number format [{pattern}]"))),
            c => c,
        };
        if done { p.after.push(c) } else { p.before.push(c) }
    }
    if quoted { return Err(EsError::bad(format!("Unterminated quote in pattern \"{pattern}\""))) }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn as_java_writes_them() {
        for (v, text) in [(0.0, "0.0"), (-0.0, "-0.0"), (1.0, "1.0"), (-12.5, "-12.5"), (0.001, "0.001"), (0.00099, "9.9E-4"), (9999999.0, "9999999.0"), (1e7, "1.0E7"), (12345678.9, "1.23456789E7"), (1e23, "1.0E23"), (1e-300, "1.0E-300"), (100.0, "100.0"), (0.012, "0.012"), (164.208526611328125, "164.20852661132812"), (f64::NEG_INFINITY, "-Infinity")] { assert_eq!(java_number(v), text) }
        for (v, text) in [(1.4999999f32, "1.4999999"), (3.4028235e38, "3.4028235E38"), (2.0, "2.0"), (441489.125, "441489.12")] { assert_eq!(java_single(v), text) }
        for (pattern, v, text) in [("#,##0.00", 1390.9, "1,390.90"), ("0.0%", 1390.9, "139090.0%"), ("abc", 1390.9, "abc1391"), ("$#", 355.0, "$355"), ("$#", -355.0, "-$355"), ("0.0", 0.25, "0.2"), ("0.0", 0.35, "0.3"), ("#.##", 0.5, "0.5"), ("#", 0.0, "0"), (".##", 0.5, ".5"),
            ("000.0", 5.0, "005.0"), ("0.##;(0.##)", -2.5, "(2.5)"), ("#,###", 1234567.0, "1,234,567"), ("0.###", 2.0, "2"), ("'#'0", 3.0, "#3"), ("#.", 618.41, "618."), ("0.0", 1e15, "1000000000000000.0"), ("", 1234.5678, "1,234.5678"), ("", -0.25, "-.25"), ("0.000000000000000000000", 0.1, "0.100000000000000000000"), ("0.0", 0.05, "0.1"), ("0.0", 0.15, "0.1")] {
            assert_eq!(Decimal::parse(pattern).unwrap().show(v), text, "{pattern} {v}");
        }
        assert!(Decimal::parse("0.0E0").is_err() && Decimal::parse("0#").is_err() && Decimal::parse("'0").is_err());
        assert_eq!([java_number(1e7), java_number(0.001), java_number(12.0), java_number(0.0001)], ["1.0E7", "0.001", "12.0", "1.0E-4"]);
    }
}
