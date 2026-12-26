//! Java's regular expressions, written the way Rust's are. In Java `\w`, `\d`, `\s` and `\b` only know ASCII, a dot stops
//! at more line breaks, and `$` also matches before the last one.
use crate::error::{EsError, Res};
use fancy_regex::{Captures, Regex, RegexBuilder};
use std::sync::{Arc, OnceLock};

#[derive(Clone, Copy, Default)]
struct Flags { any_case: bool, dot_all: bool, lines: bool, spaced: bool }

#[derive(Clone)]
pub struct Pattern { regex: Regex, pub groups: usize, plain: String, all: Arc<OnceLock<Option<Regex>>> }
impl Pattern {
    /// `flags` are names with `|` between them.
    pub fn new(pattern: &str, flags: &str) -> Res<Self> { Self::build(pattern, flags, false) }
    /// One that has to match all of a text.
    pub fn whole(pattern: &str) -> Res<Self> { Self::build(pattern, "", true) }
    fn build(pattern: &str, flags: &str, whole: bool) -> Res<Self> {
        let (mut f, mut literal) = (Flags::default(), false);
        for name in flags.split('|').map(str::trim).filter(|n| !n.is_empty()) {
            match name.to_uppercase().as_str() {
                "CASE_INSENSITIVE" => f.any_case = true,
                "MULTILINE" => f.lines = true,
                "DOTALL" => f.dot_all = true,
                "LITERAL" => literal = true,
                "COMMENTS" => f.spaced = true,
                "UNICODE_CASE" | "CANON_EQ" | "UNIX_LINES" | "UNICODE_CHARACTER_CLASS" | "UNICODE_CHAR_CLASS" => return Err(EsError::unsupported(format!("the regular expression flag [{name}]"))),
                _ => return Err(EsError::bad(format!("Unknown regex flag [{name}]"))),
            }
        }
        let mut p = Parser { rest: pattern.chars().collect(), at: 0, out: String::new(), pattern };
        if literal { for c in pattern.chars() { p.letter(c, f) } } else { p.group(f, true)? }
        let plain = p.out;
        let regex = RegexBuilder::new(&if whole { format!("\\A(?:{plain})\\z") } else { plain.clone() }).build().map_err(|e| EsError::bad(format!("[{pattern}] isn't a regular expression Speir can read: {e}")))?;
        Ok(Pattern { groups: regex.captures_len() - 1, regex, plain, all: Default::default() })
    }
    /// Every match in turn. After one that is empty the search goes on a letter further, as in Java.
    pub fn each<'t>(&self, text: &'t str, mut f: impl FnMut(&Captures<'t, str>)) {
        let mut at = 0;
        while at <= text.len() && let Some(Some(m)) = told(self.regex.captures_from_pos(text, at)) {
            let Some(all) = m.get(0) else { break };
            at = if all.range().is_empty() { all.end() + text[all.end()..].chars().next().map_or(1, char::len_utf8) } else { all.end() };
            f(&m);
        }
    }
    pub fn has(&self, text: &str) -> bool { told(self.regex.is_match(text)).unwrap_or(false) }
    /// Whether it matches all of a text, or what each group has of it then.
    pub fn all(&self, text: &str) -> bool { self.groups_of_all(text).is_some() }
    pub fn groups_of_all(&self, text: &str) -> Option<Groups> {
        let all = self.all.get_or_init(|| RegexBuilder::new(&format!("\\A(?:{})\\z", self.plain)).build().ok()).as_ref()?;
        told(all.captures(text)).flatten().map(|m| places(&m))
    }
    /// The first match from a place on, as the places of its groups.
    pub fn groups_from(&self, text: &str, at: usize) -> Option<Groups> { if at > text.len() { return None } told(self.regex.captures_from_pos(text, at)).flatten().map(|m| places(&m)) }
    pub fn group_named(&self, name: &str) -> Option<usize> { self.regex.capture_names().position(|n| n == Some(name)) }
}

/// One that takes too many steps gives up. A script has to know, as that isn't the same as not matching.
fn told<T, E>(r: Result<T, E>) -> Option<T> { if r.is_err() { crate::painless::limits::gave_up() } r.ok() }

/// Where each group of a match is: the first is all of it.
pub type Groups = Vec<Option<(usize, usize)>>;
fn places(m: &Captures<str>) -> Groups { (0..m.len()).map(|i| m.get(i).map(|g| (g.start(), g.end()))).collect() }

/// What a match is replaced with: `$1` and `${name}` are groups, a backslash makes the next character plain.
#[derive(Clone)]
pub struct Replacement(Vec<Part>);
#[derive(Clone)]
enum Part { Text(String), Group(usize) }
impl Replacement {
    pub fn new(s: &str, p: &Pattern) -> Res<Self> {
        let (mut out, mut text, mut rest) = (vec![], String::new(), s.chars().peekable());
        while let Some(c) = rest.next() {
            match c {
                '\\' => text.push(rest.next().ok_or_else(|| EsError::bad("character to be escaped is missing"))?),
                '$' => {
                    let mut n = match rest.next() {
                        Some(d) if d.is_ascii_digit() => d as usize - 48,
                        Some('{') => {
                            let name: String = rest.by_ref().take_while(|c| *c != '}').collect();
                            p.regex.capture_names().position(|n| n == Some(name.as_str())).ok_or_else(|| EsError::bad(format!("No group with name {{{name}}}")))?
                        }
                        _ => return Err(EsError::bad(format!("Illegal group reference in [{s}]"))),
                    };
                    while let Some(d) = rest.peek().and_then(|c| c.to_digit(10)) && n * 10 + d as usize <= p.groups { n = n * 10 + d as usize; rest.next(); }
                    if n > p.groups { return Err(EsError::bad(format!("No group {n}"))) }
                    if !text.is_empty() { out.push(Part::Text(std::mem::take(&mut text))) }
                    out.push(Part::Group(n));
                }
                c => text.push(c),
            }
        }
        if !text.is_empty() { out.push(Part::Text(text)) }
        Ok(Replacement(out))
    }
    /// How long what it writes is.
    pub fn size(&self, m: &Captures<str>) -> usize { self.0.iter().map(|p| match p { Part::Text(s) => s.len(), Part::Group(n) => m.get(*n).map_or(0, |g| g.as_str().len()) }).fold(0, usize::saturating_add) }
    pub fn write(&self, m: &Captures<str>, out: &mut String) {
        for p in &self.0 { match p { Part::Text(s) => out.push_str(s), Part::Group(n) => out.push_str(m.get(*n).map_or("", |g| g.as_str())) } }
    }
}

const WORD: &str = "0-9A-Za-z_";
const SPACE: &str = "\\x09-\\x0D\\x20";
const FLAT: &str = "\\x09\\x20\\xA0\\u{1680}\\u{180e}\\u{2000}-\\u{200a}\\u{202f}\\u{205f}\\u{3000}";
const LINE: &str = "\\x0A-\\x0D\\x85\\u{2028}\\u{2029}";
const BREAK: &str = "\\x0A\\x0D\\x85\\u{2028}\\u{2029}";

struct Parser<'p> { rest: Vec<char>, at: usize, out: String, pattern: &'p str }
impl Parser<'_> {
    fn peek(&self) -> Option<char> { self.rest.get(self.at).copied() }
    fn next(&mut self) -> Res<char> { let c = self.peek().ok_or_else(|| EsError::bad(format!("[{}] ends too soon", self.pattern)))?; self.at += 1; Ok(c) }
    fn take(&mut self, s: &str) -> bool { let yes = self.rest[self.at..].iter().take(s.len()).copied().eq(s.chars()); if yes { self.at += s.len() } yes }
    fn cant(&self, what: &str) -> EsError { EsError::unsupported(format!("{what} in the regular expression [{}]", self.pattern)) }
    fn plain(&mut self, c: char) { if c.is_ascii_alphanumeric() || c == '_' || !c.is_ascii() { self.out.push(c) } else { self.out.push_str(&format!("\\x{:02X}", c as u32)) } }
    fn letter(&mut self, c: char, f: Flags) {
        if f.any_case && c.is_ascii_alphabetic() { self.out.push_str(&format!("[{}{}]", c.to_ascii_lowercase(), c.to_ascii_uppercase())) } else { self.plain(c) }
    }
    /// The start or the end of the text. How often doesn't matter for those, except that none at all is always there.
    fn edge(&mut self, what: &str) {
        let often = self.peek().filter(|c| "*+?".contains(*c));
        if often.is_some() { self.at += 1; if self.peek().is_some_and(|c| c == '+' || c == '?') { self.at += 1 } }
        if often.is_none_or(|c| c == '+') { self.out.push_str(what) } else { self.out.push_str("(?:)") }
    }
    /// Up to the bracket that closes this group, or the end.
    fn group(&mut self, mut f: Flags, top: bool) -> Res<()> {
        while let Some(c) = self.peek() {
            self.at += 1;
            match c {
                ')' if !top => { self.out.push(')'); return Ok(()) }
                ')' => return Err(EsError::bad(format!("Unmatched closing ')' in [{}]", self.pattern))),
                '(' => self.open(&mut f)?,
                '[' => { let c = self.class(f)?; self.out.push_str(&c) }
                '\\' => self.escape(f)?,
                '.' => self.out.push_str(&if f.dot_all { "[\\x{0}-\\x{10FFFF}]".to_string() } else { format!("[^{BREAK}]") }),
                '^' if f.lines => self.out.push_str(&format!("(?:\\A|(?<=\\x0D\\x0A)|(?<=[{BREAK}])(?<!(?=\\x0D\\x0A)\\x0D)(?!\\z))")),
                '^' => self.edge("\\A"),
                '$' if f.lines => return Err(self.cant("[$] with the flag MULTILINE")),
                '$' => self.edge(&format!("(?=(?:\\x0D\\x0A|[{BREAK}])?\\z)")),
                '|' | '*' | '+' | '?' => self.out.push(c),
                '{' => {
                    self.out.push('{');
                    loop { let c = self.next()?; self.out.push(c); if c == '}' { break } if !c.is_ascii_digit() && c != ',' { return Err(EsError::bad(format!("Illegal repetition in [{}]", self.pattern))) } }
                }
                c if f.spaced && c.is_ascii_whitespace() => {}
                '#' if f.spaced => while self.peek().is_some_and(|c| c != '\n') { self.at += 1 },
                c => self.letter(c, f),
            }
        }
        if top { Ok(()) } else { Err(EsError::bad(format!("Unclosed group in [{}]", self.pattern))) }
    }
    fn open(&mut self, f: &mut Flags) -> Res<()> {
        if !self.take("?") { self.out.push('('); return self.group(*f, false) }
        for kind in [":", "=", "!", "<=", "<!", ">"] {
            if self.take(kind) { self.out.push_str("(?"); self.out.push_str(kind); return self.group(*f, false) }
        }
        if self.take("<") {
            self.out.push_str("(?<");
            loop { let c = self.next()?; self.out.push(c); if c == '>' { break } }
            return self.group(*f, false);
        }
        let (mut now, mut on) = (*f, true);
        loop {
            match self.next()? {
                '-' => on = false,
                'i' => now.any_case = on,
                's' => now.dot_all = on,
                'm' => now.lines = on,
                'x' => now.spaced = on,
                ')' => { *f = now; return Ok(()) }
                ':' => { self.out.push_str("(?:"); return self.group(now, false) }
                c => return Err(self.cant(&format!("the flag [{c}]"))),
            }
        }
    }
    fn hex(&mut self, n: usize) -> Res<char> {
        let mut v = 0;
        for _ in 0..n { v = v * 16 + self.next()?.to_digit(16).ok_or_else(|| EsError::bad(format!("Illegal hexadecimal escape sequence in [{}]", self.pattern)))? }
        char::from_u32(v).ok_or_else(|| self.cant("half a character"))
    }
    /// An escape that stands for one character.
    fn single(&mut self, c: char) -> Res<Option<char>> {
        Ok(Some(match c {
            'n' => '\n', 't' => '\t', 'r' => '\r', 'f' => '\x0C', 'a' => '\x07', 'e' => '\x1B',
            'x' if self.peek() == Some('{') => { self.at += 1; let mut v = 0; loop { match self.next()? { '}' => break, c => v = v * 16 + c.to_digit(16).filter(|_| v < 0x110000).ok_or_else(|| EsError::bad("Illegal hexadecimal escape sequence"))? } } char::from_u32(v).ok_or_else(|| self.cant("half a character"))? }
            'x' => self.hex(2)?,
            'u' => self.hex(4)?,
            '0' => { let mut v = 0; let mut n = 0; while let Some(d) = self.peek().and_then(|c| c.to_digit(8)) && n < 3 && v * 8 + d <= 0o377 { v = v * 8 + d; n += 1; self.at += 1 } if n == 0 { return Err(EsError::bad("Illegal octal escape sequence")) } char::from_u32(v).unwrap_or('\0') }
            'c' => char::from_u32(self.next()? as u32 ^ 64).ok_or_else(|| self.cant("this control character"))?,
            c if !c.is_ascii_alphanumeric() => c,
            _ => return Ok(None),
        }))
    }
    /// An escape that stands for many characters, as the inside of a class and whether it's the opposite.
    fn set(&mut self, c: char, f: Flags) -> Res<Option<(String, bool)>> {
        Ok(Some(match c {
            'd' => ("0-9".into(), false), 'D' => ("0-9".into(), true),
            'w' => (WORD.into(), false), 'W' => (WORD.into(), true),
            's' => (SPACE.into(), false), 'S' => (SPACE.into(), true),
            'h' => (FLAT.into(), false), 'H' => (FLAT.into(), true),
            'v' => (LINE.into(), false), 'V' => (LINE.into(), true),
            'p' | 'P' => {
                let mut name: String = match self.next()? { '{' => { let mut n = String::new(); loop { match self.next()? { '}' => break, c => n.push(c) } } n } c => c.to_string() };
                if let Some((key, value)) = name.clone().split_once('=') { name = match key.to_lowercase().as_str() { "sc" | "script" => format!("Is{value}"), "gc" | "general_category" => value.into(), _ => return Err(self.cant(&format!("\\p{{{name}}}"))) } }
                let ascii = match name.as_str() {
                    "Lower" => "a-z", "Upper" => "A-Z", "ASCII" => "\\x00-\\x7F", "Alpha" => "A-Za-z", "Digit" => "0-9", "Alnum" => "0-9A-Za-z", "Punct" => "!-/:-@\\[-`{-~", "Graph" => "!-~",
                    "Print" => "\\x20-~", "Blank" => "\\x20\\x09", "Cntrl" => "\\x00-\\x1F\\x7F", "XDigit" => "0-9A-Fa-f", "Space" => SPACE,
                    _ => "",
                };
                if f.any_case && matches!(name.trim_start_matches("Is").to_lowercase().as_str(), "lower" | "upper" | "lu" | "ll" | "lt" | "lowercase" | "uppercase" | "titlecase") { return Err(self.cant(&format!("\\p{{{name}}} in either case"))) }
                if !ascii.is_empty() { (ascii.into(), c == 'P') } else {
                    const CATEGORIES: [&str; 37] = ["L", "Lu", "Ll", "Lt", "Lm", "Lo", "M", "Mn", "Mc", "Me", "N", "Nd", "Nl", "No", "P", "Pc", "Pd", "Ps", "Pe", "Pi", "Pf", "Po", "S", "Sm", "Sc", "Sk", "So", "Z", "Zs", "Zl", "Zp", "C", "Cc", "Cf", "Co", "Cn", "LC"];
                    let to = match name.strip_prefix("Is") {
                        None if CATEGORIES.contains(&name.as_str()) => name.clone(),
                        Some(n) if CATEGORIES.contains(&n) => n.into(),
                        Some(n) => match n.to_uppercase().as_str() {
                            "LETTER" => "L".into(), "PUNCTUATION" => "P".into(), "DIGIT" => "Nd".into(), "CONTROL" => "Cc".into(), "TITLECASE" => "Lt".into(),
                            "ALPHABETIC" | "IDEOGRAPHIC" | "LOWERCASE" | "UPPERCASE" | "WHITE_SPACE" | "LATIN" | "GREEK" | "CYRILLIC" | "ARMENIAN" | "HEBREW" | "ARABIC" | "DEVANAGARI" | "BENGALI" | "THAI" | "HANGUL" | "HIRAGANA" | "KATAKANA" | "HAN" | "COMMON" => n.into(),
                            _ => return Err(self.cant(&format!("\\p{{{name}}}"))),
                        },
                        None => return Err(self.cant(&format!("\\p{{{name}}}"))),
                    };
                    (format!("\\p{{{to}}}"), c == 'P')
                }
            }
            _ => return Ok(None),
        }))
    }
    fn escape(&mut self, f: Flags) -> Res<()> {
        let c = self.next()?;
        if let Some((set, not)) = self.set(c, f)? { self.out.push_str(&format!("[{}{set}]", if not { "^" } else { "" })); return Ok(()) }
        match c {
            'b' => self.out.push_str(&format!("(?:(?<=[{WORD}])(?![{WORD}])|(?<![{WORD}])(?=[{WORD}]))")),
            'B' => self.out.push_str(&format!("(?:(?<=[{WORD}])(?=[{WORD}])|(?<![{WORD}])(?![{WORD}]))")),
            'A' => self.out.push_str("\\A"),
            'z' => self.out.push_str("\\z"),
            'Z' => self.out.push_str(&format!("(?=(?:\\x0D\\x0A|[{BREAK}])?\\z)")),
            'R' => self.out.push_str(&format!("(?>\\x0D\\x0A|[{LINE}])")),
            'Q' => { while self.at < self.rest.len() && !self.take("\\E") { let c = self.next()?; self.letter(c, f) } }
            '1'..='9' if !f.any_case && !self.peek().is_some_and(|c| c.is_ascii_digit()) => self.out.push_str(&format!("(?:\\{c})")),
            c => match self.single(c)? { Some(c) => self.letter(c, f), None => return Err(self.cant(&format!("[\\{c}]"))) },
        }
        Ok(())
    }
    /// What's between square brackets, the first already read.
    fn class(&mut self, f: Flags) -> Res<String> {
        let mut out = String::from("[");
        if self.take("^") { out.push('^') }
        let put = |out: &mut String, a: char, b: char| {
            let hex = |c: char| format!("\\u{{{:X}}}", c as u32);
            out.push_str(&if a == b { hex(a) } else { format!("{}-{}", hex(a), hex(b)) });
            if f.any_case {
                for (low, high, other) in [('a', 'z', -32i32), ('A', 'Z', 32)] {
                    let (from, to) = (a.max(low), b.min(high));
                    let shift = |c: char| char::from_u32((c as i32 + other) as u32).unwrap_or(c);
                    if from <= to { out.push_str(&format!("{}-{}", hex(shift(from)), hex(shift(to)))) }
                }
            }
        };
        let mut first = true;
        loop {
            let c = self.next()?;
            let start = match c {
                ']' if !first => { out.push(']'); return Ok(out) }
                '[' => { let inner = self.class(f)?; out.push_str(&inner); first = false; continue }
                '&' if self.peek() == Some('&') => { self.at += 1; out.push_str("&&"); first = true; continue }
                '\\' => {
                    let c = self.next()?;
                    first = false;
                    if let Some((set, not)) = self.set(c, f)? { if not { out.push_str(&format!("[^{set}]")) } else { out.push_str(&set) } continue }
                    if c == 'Q' { while self.at < self.rest.len() && !self.take("\\E") { let c = self.next()?; put(&mut out, c, c) } continue }
                    self.single(c)?.ok_or_else(|| self.cant(&format!("[\\{c}] between square brackets")))?
                }
                c => c,
            };
            first = false;
            // A range, unless the dash is the last thing in the class.
            if self.peek() == Some('-') && self.rest.get(self.at + 1).is_some_and(|c| *c != ']' && *c != '[') {
                self.at += 1;
                let mut end = self.next()?;
                if end == '\\' { let c = self.next()?; end = self.single(c)?.ok_or_else(|| self.cant(&format!("a range that ends in [\\{c}]")))? }
                if end < start { return Err(EsError::bad(format!("Illegal character range in [{}]", self.pattern))) }
                put(&mut out, start, end);
            } else { put(&mut out, start, start) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn all(p: &str, flags: &str, text: &str) -> Vec<String> { let mut out = vec![]; Pattern::new(p, flags).unwrap().each(text, |m| out.push(m.get(0).unwrap().as_str().to_string())); out }
    #[test]
    fn like_java() {
        assert_eq!(all(r"\w+", "", "naïve_1 x"), ["na", "ve_1", "x"]);
        assert_eq!(all("a*", "", "baac"), ["", "aa", "", ""]);
        assert_eq!(all("[a-c&&[^b]]", "CASE_INSENSITIVE", "aBCb"), ["a", "C"]);
        assert_eq!(all(r"(?<=\p{Lower})(?=\p{Upper})|(?<=\d)(?=\D)", "", "camelCase12x").len(), 2);
        assert_eq!(all("(?i)k", "", "kK\u{212A}"), ["k", "K"]);
        assert_eq!(all("a$", "", "a\n"), ["a"]);
        let p = Pattern::new(r"(\d+)-(?<rest>\w)", "").unwrap();
        let mut out = String::new();
        p.each("12-x", |m| Replacement::new(r"${rest}$1\$$2", &p).unwrap().write(m, &mut out));
        assert_eq!(out, "x12$x");
    }
}
