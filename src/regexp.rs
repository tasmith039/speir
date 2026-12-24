//! Lucene's regular expressions, written the way Rust's are. They look alike, but `@` means any text there, `^` and `$`
//! mean themselves, and `\d` is only 0 to 9. A pattern always has to match all of a word.
use crate::error::{EsError, Res};
use crate::query::regex_literal;

/// Any character at all: a dot leaves out line breaks in Rust.
pub const ANY: &str = "[\\x{0}-\\x{10ffff}]";
/// Which operators there are besides the usual ones.
#[derive(Clone, Copy)]
pub struct Flags { any_text: bool, both: bool, not: bool, nothing: bool, numbers: bool }
impl Flags {
    pub const ALL: Flags = Flags { any_text: true, both: true, not: true, nothing: true, numbers: true };
    /// Names with `|` between them.
    pub fn parse(s: &str) -> Res<Self> {
        let mut f = Flags { any_text: false, both: false, not: false, nothing: false, numbers: false };
        for name in s.split('|') {
            match name.trim().to_uppercase().as_str() {
                "ALL" => return Ok(Flags::ALL),
                "NONE" => {}
                "ANYSTRING" => f.any_text = true,
                "INTERSECTION" => f.both = true,
                "COMPLEMENT" => f.not = true,
                "EMPTY" => f.nothing = true,
                "INTERVAL" => f.numbers = true,
                _ => return Err(EsError::bad(format!("Unknown regexp flag [{name}]"))),
            }
        }
        Ok(f)
    }
}

pub fn translate(pattern: &str, flags: Flags, any_case: bool) -> Res<String> {
    if pattern.is_empty() { return Ok(String::new()) }
    let mut p = Parser { rest: pattern.chars().collect(), at: 0, flags, any_case, out: String::new() };
    p.union()?;
    if p.at < p.rest.len() { return Err(EsError::bad(format!("end-of-string expected at position {}", p.at))) }
    Ok(p.out)
}

struct Parser { rest: Vec<char>, at: usize, flags: Flags, any_case: bool, out: String }
impl Parser {
    fn peek(&self) -> Option<char> { self.rest.get(self.at).copied() }
    fn take(&mut self, c: char) -> bool { let yes = self.peek() == Some(c); self.at += yes as usize; yes }
    fn next(&mut self) -> Res<char> { let c = self.peek().ok_or_else(|| EsError::bad("unexpected end-of-string"))?; self.at += 1; Ok(c) }
    fn cant(c: char, what: &str) -> EsError { EsError::unsupported(format!("[{c}] in a regular expression ({what}); to find that character, put a backslash before it")) }

    fn union(&mut self) -> Res<()> {
        loop {
            self.repeated()?;
            while let Some(c) = self.peek() {
                if c == '&' && self.flags.both { return Err(Self::cant(c, "both sides have to match")) }
                if [')', '|'].contains(&c) { break }
                self.repeated()?;
            }
            if !self.take('|') { return Ok(()) }
            self.out.push('|');
        }
    }
    fn repeated(&mut self) -> Res<()> {
        let from = self.out.len();
        self.one()?;
        while let Some(c) = self.peek().filter(|c| ['?', '*', '+', '{'].contains(c)) {
            self.at += 1;
            let how = if c == '{' {
                let n = self.number()?;
                let how = if self.take(',') { if self.peek().is_some_and(|c| c.is_ascii_digit()) { let m = self.number()?; if m < n { return Err(EsError::bad("invalid repetition range(out of order)")) } format!("{{{n},{m}}}") } else { format!("{{{n},}}") } } else { format!("{{{n}}}") };
                if !self.take('}') { return Err(EsError::bad(format!("expected '}}' at position {}", self.at))) }
                how
            } else { c.to_string() };
            // In its own brackets, because `*?` means something else in Rust.
            let what = self.out.split_off(from);
            self.out.push_str(&format!("(?:{what}){how}"));
        }
        Ok(())
    }
    fn number(&mut self) -> Res<u32> {
        let from = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) { self.at += 1 }
        self.rest[from..self.at].iter().collect::<String>().parse().map_err(|_| EsError::bad(format!("integer expected at position {from}")))
    }
    fn literal(&mut self, c: char) { regex_literal(c.encode_utf8(&mut [0; 4]), self.any_case, &mut self.out) }
    /// What a backslash and a letter stand for.
    fn class(&mut self) -> Res<Option<(&'static str, bool)>> {
        if self.peek() != Some('\\') { return Ok(None) }
        let Some(c) = self.rest.get(self.at + 1).copied().filter(char::is_ascii_alphabetic) else { return Ok(None) };
        let of = match c.to_ascii_lowercase() { 'd' => "0-9", 'w' => "0-9A-Z_a-z", 's' => "\\x{20}\\x{9}\\x{a}\\x{d}", _ => return Err(EsError::bad(format!("invalid character class \\{c}"))) };
        self.at += 2;
        Ok(Some((of, c.is_ascii_uppercase())))
    }
    fn character(&mut self) -> Res<char> { self.take('\\'); self.next() }
    fn one(&mut self) -> Res<()> {
        let f = self.flags;
        if let Some((of, not)) = self.class()? { self.out.push_str(&format!("[{}{of}]", if not { "^" } else { "" })); return Ok(()) }
        match self.peek() {
            Some('.') => { self.at += 1; self.out.push_str(ANY) }
            Some('@') if f.any_text => { self.at += 1; self.out.push_str(&format!("(?:{ANY}*)")) }
            Some(c @ '~') if f.not => return Err(Self::cant(c, "anything but what's after it")),
            Some(c @ '#') if f.nothing => return Err(Self::cant(c, "nothing at all")),
            Some(c @ '<') if f.numbers => return Err(Self::cant(c, "a range of numbers")),
            Some('"') => {
                self.at += 1;
                self.out.push_str("(?:");
                loop { match self.peek() { None => return Err(EsError::bad(format!("expected '\"' at position {}", self.at))), Some(c) => { self.at += 1; if c == '"' { break } self.literal(c) } } }
                self.out.push(')');
            }
            Some('(') => {
                self.at += 1;
                self.out.push_str("(?:");
                if !self.take(')') { self.union()?; if !self.take(')') { return Err(EsError::bad(format!("expected ')' at position {}", self.at))) } }
                self.out.push(')');
            }
            Some('[') => {
                self.at += 1;
                self.out.push('[');
                if self.take('^') { self.out.push('^') }
                loop {
                    if let Some((of, not)) = self.class()? { self.out.push_str(&if not { format!("[^{of}]") } else { of.to_string() }) } else {
                        let a = self.character()?;
                        let b = if self.take('-') { self.character()? } else { a };
                        if a > b { return Err(EsError::bad(format!("invalid range: from ({}) cannot be > to ({})", a as u32, b as u32))) }
                        self.out.push_str(&format!("\\x{{{:x}}}-\\x{{{:x}}}", a as u32, b as u32));
                    }
                    if self.peek().is_none() { return Err(EsError::bad(format!("expected ']' at position {}", self.at))) }
                    if self.take(']') { break }
                }
                self.out.push(']');
            }
            _ => { let c = self.character()?; self.literal(c) }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_way_lucene_reads_them() {
        let is = |p: &str, s: &str| regex::Regex::new(&format!("^(?:{})$", translate(p, Flags::ALL, false).unwrap())).unwrap().is_match(s);
        for (p, yes, no) in [("a.b", "a\nb", "ab"), ("a@b", "a@ xb", "a"), ("^a$", "^a$", "a"), ("a\".*\"b", "a.*b", "axb"), ("|a", "|a", "a"), ("a||b", "|b", "b"), ("a*?b", "aab", "a"), ("a\\d", "a1", "a٣"), ("[^\\d]", "٣", "3"), ("[\\D]", "x", "3"), ("a{2,3}", "aaa", "a"), ("a()b", "ab", "a"), ("[[]", "[", "]"), ("\\~\\&", "~&", "~"), ("a[x&&y]", "a&", "a"), ("*a", "*a", "a")] {
            assert!(is(p, yes) && !is(p, no), "{p}");
        }
        for p in ["a~b", "a&b", "a<1-5>", "a#", "a|", "a[x-]", "a\\t", "a\\", "a\"b", "(a", "a)", "a{,2}", "a{2,1}"] { assert!(translate(p, Flags::ALL, false).is_err(), "{p}") }
        assert_eq!(translate("a@", Flags::parse("NONE").unwrap(), true).unwrap(), "[Aa]\\x{40}");
    }
}
