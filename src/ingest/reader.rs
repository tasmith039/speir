//! JSON in the text of a field, for the processor `json`. It's read the way Jackson does, which Elasticsearch uses: the
//! first value counts even when there's something after it, comments are fine, and mistakes are told in the same words.
use super::document::{also, caused};
use crate::error::{EsError, Res};
use crate::painless::{Dict, List, Order, V};
use serde_json::{Value, json};
use std::rc::Rc;

const VALUES: &str = "(JSON String, Number, Array, Object or token 'null', 'true' or 'false')";
/// What's wrong, where that is, and whether it's that the text ended.
struct Wrong { why: String, at: usize, ended: bool }
enum Bad { Text(Wrong), Else(EsError) }
type Got<T> = Result<T, Bad>;
struct Reader<'a> { all: Vec<char>, at: usize, text: &'a str, /** Whether an object can have a name twice. */ twice: bool, /** Where the lists and objects start that it's in. */ open: Vec<usize> }

/// What the text says. With `strict` there can't be anything after it.
pub fn read(text: &str, twice: bool, strict: bool) -> Res<V> {
    let mut r = Reader { all: text.chars().collect(), at: 0, text, twice, open: vec![] };
    let e = match r.blank().and_then(|()| if r.peek().is_none() { Ok(V::Null) } else { r.value() }) { Ok(v) if !strict => return Ok(v), Ok(v) => match r.more() { Ok(false) => return Ok(v), Ok(true) => None, Err(b) => Some((b, true)) }, Err(b) => Some((b, false)) };
    let not = || EsError::bad(format!("The input {text} is not valid JSON and the strict_json_parsing parameter is true"));
    Err(match e {
        None => not(),
        Some((Bad::Else(e), _)) => e,
        Some((Bad::Text(w), after)) => {
            let e = r.error(w);
            if after { let mut cause = json!({"type": e.kind, "reason": e.reason}); if let Some(m) = e.more.as_deref() { cause["caused_by"] = m["caused_by"].clone() } also(not(), "caused_by", cause) } else { e }
        }
    })
}

fn part_of_a_word(c: char) -> bool { c.is_alphanumeric() || c == '_' || c == '$' }
impl Reader<'_> {
    fn error(&self, w: Wrong) -> EsError {
        let (line, column) = self.place(w.at);
        let why = format!("{}{}", w.why, self.located(w.at));
        if w.ended { caused(EsError::new(400, "x_content_e_o_f_exception", format!("[{line}:{column}] Unexpected end of file")), "json_e_o_f_exception", &format!("Unexpected end-of-input{why}")) }
        else { caused(EsError::new(400, "x_content_parse_exception", format!("[{line}:{column}] {why}")), "json_parse_exception", &why) }
    }
    /// Lines and columns count from one, in UTF-16.
    fn place(&self, at: usize) -> (usize, usize) {
        let before = &self.all[..at.min(self.all.len())];
        let from = before.iter().rposition(|c| *c == '\n').map_or(0, |i| i + 1);
        (before.iter().filter(|c| **c == '\n').count() + 1, before[from..].iter().map(|c| c.len_utf16()).sum::<usize>() + at.saturating_sub(self.all.len()) + 1)
    }
    fn source(&self, at: usize) -> String {
        const SHOWN: usize = 500;
        let (line, column) = self.place(at);
        let long: usize = self.all.iter().map(|c| c.len_utf16()).sum();
        let mut shown = String::new();
        for c in self.text.chars().take(SHOWN) { if c < ' ' && c != '\n' && c != '\r' { shown += &format!("\\u{:04X}", c as u32) } else { shown.push(c) } }
        format!("[Source: (String)\"{shown}\"{}; line: {line}, column: {column}]", if long > SHOWN { format!("[truncated {} chars]", long - SHOWN) } else { String::new() })
    }
    fn located(&self, at: usize) -> String { format!("\n at {}", self.source(at)) }

    fn peek(&self) -> Option<char> { self.all.get(self.at).copied() }
    fn wrong<T>(&self, at: usize, why: impl Into<String>) -> Got<T> { Err(Bad::Text(Wrong { why: why.into(), at, ended: false })) }
    fn ended<T>(&self, why: &str) -> Got<T> { Err(Bad::Text(Wrong { why: why.into(), at: self.all.len(), ended: true })) }
    fn odd<T>(&self, c: char, at: usize, why: &str) -> Got<T> {
        let code = if c.is_control() || c > '\u{FF}' { format!("code {0} / 0x{0:x}", c as u32) } else { format!("code {}", c as u32) };
        self.wrong(at, format!("Unexpected character ('{c}' ({code})){why}"))
    }
    /// Past spaces and comments.
    fn blank(&mut self) -> Got<()> {
        while let Some(c) = self.peek() {
            match c {
                ' ' | '\t' | '\n' | '\r' => self.at += 1,
                c if c < ' ' => return self.wrong(self.at + 1, format!("Illegal character ((CTRL-CHAR, code {})): only regular white space (\\r, \\n, \\t) is allowed between tokens", c as u32)),
                '/' => match self.all.get(self.at + 1) {
                    Some('/') => while self.peek().is_some_and(|c| c != '\n' && c != '\r') { self.at += 1 },
                    Some('*') => match self.all[self.at + 2..].windows(2).position(|w| w == ['*', '/']) { Some(n) => self.at += n + 4, None => return self.ended(" in a comment") },
                    Some(c) => return self.odd(*c, self.at + 1, ": was expecting either '*' or '/' for a comment"),
                    None => return self.ended(" in a comment"),
                },
                _ => break,
            }
        }
        Ok(())
    }
    /// Whether there's something after what's been read. Only the start of it is looked at.
    fn more(&mut self) -> Got<bool> {
        self.blank()?;
        match self.peek() { None => Ok(false), Some('[' | '{') => Ok(true), Some('"') => Ok(true), Some(_) => self.value().map(|_| true) }
    }
    fn value(&mut self) -> Got<V> {
        let from = self.at;
        let Some(c) = self.peek() else { return self.ended(if self.open.is_empty() { "" } else { " within/between Object entries" }) };
        match c {
            '"' => { self.at += 1; self.string(true).map(V::text) }
            '[' | '{' => {
                if self.open.len() >= 100 { return Err(Bad::Else(EsError::unsupported("JSON with more than 100 lists and objects inside each other in the [json] processor"))) }
                self.open.push(from);
                self.at += 1;
                let v = if c == '[' { self.list()? } else { self.object()? };
                self.open.pop();
                Ok(v)
            }
            '-' | '0'..='9' => self.number(),
            '+' => self.wrong(from + 1, "Unexpected character ('+' (code 43)) in numeric value: JSON spec does not allow numbers to have plus signs: enable `JsonReadFeature.ALLOW_LEADING_PLUS_SIGN_FOR_NUMBERS` to allow"),
            ']' | '}' if self.open.is_empty() => self.wrong(from, format!("Unexpected close marker '{c}': no open {} to close", if c == ']' { "Array" } else { "Object" })),
            c if part_of_a_word(c) => {
                let word: String = self.all[from..].iter().take_while(|c| part_of_a_word(**c)).collect();
                self.at += word.chars().count();
                match word.as_str() {
                    "null" => Ok(V::Null), "true" => Ok(V::Bool(true)), "false" => Ok(V::Bool(false)),
                    "NaN" | "Infinity" => self.special(&word),
                    w => { let shown: String = w.chars().take(256).collect(); self.wrong(from, format!("Unrecognized token '{shown}{}': was expecting {VALUES}", if w.chars().count() > 256 { "..." } else { "" })) }
                }
            }
            c => self.odd(c, from, &format!(": expected a valid value {VALUES}")),
        }
    }
    fn special<T>(&self, word: &str) -> Got<T> { self.wrong(self.at, format!("Non-standard token '{word}': enable `JsonReadFeature.ALLOW_NON_NUMERIC_NUMBERS` to allow")) }

    /// After an entry of a list or an object: whether there's another one.
    fn next(&mut self, close: char, what: &str) -> Got<bool> {
        self.blank()?;
        match self.peek() {
            None => self.unclosed(what),
            Some(c) if c == close => { self.at += 1; Ok(false) }
            Some(',') => {
                self.at += 1;
                self.blank()?;
                if self.peek().is_none() { return self.wrong(self.all.len(), format!("Unexpected end-of-input within/between {what} entries")) }
                Ok(true)
            }
            Some(c @ (']' | '}')) => self.mismatch(c, close, what),
            Some(c) => self.odd(c, self.at, &format!(": was expecting comma to separate {what} entries")),
        }
    }
    fn unclosed<T>(&self, what: &str) -> Got<T> { self.ended(&format!(": expected close marker for {what} (start marker at {})", self.source(self.open.last().copied().unwrap_or(0)))) }
    fn mismatch<T>(&self, c: char, close: char, what: &str) -> Got<T> { self.wrong(self.at, format!("Unexpected close marker '{c}': expected '{close}' (for {what} starting at {})", self.source(self.open.last().copied().unwrap_or(0)))) }
    /// Whether it ends right after it starts.
    fn empty(&mut self, close: char, what: &str) -> Got<bool> {
        self.blank()?;
        match self.peek() { None => self.unclosed(what), Some(c) if c == close => { self.at += 1; Ok(true) } Some(c @ (']' | '}')) => self.mismatch(c, close, what), _ => Ok(false) }
    }
    fn list(&mut self) -> Got<V> {
        let mut out = vec![];
        if self.empty(']', "Array")? { return Ok(List::new(out)) }
        loop {
            if let Some(c @ (']' | '}')) = self.peek() { return self.odd(c, self.at, &format!(": expected a valid value {VALUES}")) }
            out.push(self.value()?);
            if !self.next(']', "Array")? { return Ok(List::new(out)) }
        }
    }
    fn object(&mut self) -> Got<V> {
        let out = Dict::of(Order::Hash);
        if self.empty('}', "Object")? { return Ok(V::Map(Rc::new(out))) }
        loop {
            match self.peek() { Some('"') => self.at += 1, Some(c) => return self.odd(c, self.at, ": was expecting double-quote to start field name"), None => return self.unclosed("Object") }
            let name = self.string(false)?;
            if !self.twice && out.named(&name).is_some() { return self.wrong(self.at, format!("Duplicate field '{name}'")) }
            self.blank()?;
            match self.peek() { Some(':') => self.at += 1, Some(c) => return self.odd(c, self.at, ": was expecting a colon to separate field name and value"), None => return self.ended(" within/between Object entries") }
            self.blank()?;
            if let Some(c @ (']' | '}')) = self.peek() { return self.odd(c, self.at, &format!(": expected a valid value {VALUES}")) }
            let v = self.value()?;
            out.put(V::text(name), v);
            if !self.next('}', "Object")? { return Ok(V::Map(Rc::new(out))) }
        }
    }
    /// The rest of a text, up to and with its closing quote.
    fn string(&mut self, value: bool) -> Got<String> {
        let mut out = String::new();
        let code = |r: &mut Self| -> Got<u32> {
            let mut n = 0;
            for _ in 0..4 {
                let Some(c) = r.peek() else { return r.ended(" in character escape sequence") };
                let Some(d) = c.to_digit(16) else { return r.odd(c, r.at, ": expected a hex-digit for character escape sequence") };
                (n, r.at) = (n * 16 + d, r.at + 1);
            }
            Ok(n)
        };
        loop {
            let Some(c) = self.peek() else { return self.ended(if value { ": was expecting closing quote for a string value" } else { " in field name" }) };
            self.at += 1;
            match c {
                '"' => return Ok(out),
                '\\' => {
                    let Some(c) = self.peek() else { return self.ended(" in character escape sequence") };
                    self.at += 1;
                    out.push(match c {
                        '"' | '\\' | '/' => c, 'b' => '\u{8}', 'f' => '\u{C}', 'n' => '\n', 'r' => '\r', 't' => '\t',
                        'u' => {
                            let mut n = code(self)?;
                            // Two halves of a character that's too large for one.
                            if (0xD800..0xDC00).contains(&n) && self.all[self.at..].starts_with(&['\\', 'u']) { let back = self.at; self.at += 2; let low = code(self)?; if (0xDC00..0xE000).contains(&low) { n = 0x10000 + ((n - 0xD800) << 10) + (low - 0xDC00) } else { self.at = back } }
                            match char::from_u32(n) { Some(c) => c, None => return Err(Bad::Else(EsError::unsupported("half of a character in the [json] processor"))) }
                        }
                        c => return self.wrong(self.at - 1, format!("Unrecognized character escape '{c}' (code {})", c as u32)),
                    });
                }
                c if c < ' ' => return self.wrong(self.at - 1, format!("Illegal unquoted character ((CTRL-CHAR, code {})): has to be escaped using backslash to be included in {}", c as u32, if value { "string value" } else { "name" })),
                c => out.push(c),
            }
        }
    }
    fn number(&mut self) -> Got<V> {
        let from = self.at;
        let digits = |r: &mut Self| { let start = r.at; while r.peek().is_some_and(|c| c.is_ascii_digit()) { r.at += 1 } r.at - start };
        if self.peek() == Some('-') {
            self.at += 1;
            match self.peek() {
                None => return self.ended("No digit following sign"),
                Some(c) if !c.is_ascii_digit() => {
                    for word in ["NaN", "Infinity"] { if word.chars().enumerate().all(|(i, c)| self.all.get(self.at + i) == Some(&c)) { self.at += word.len(); return self.special(&format!("-{word}")) } }
                    return self.odd(c, self.at, " in numeric value: expected digit (0-9) to follow minus sign, for valid numeric value")
                }
                _ => {}
            }
        }
        let start = self.at;
        if digits(self) > 1 && self.all[start] == '0' { return self.wrong(start + 1, "Invalid numeric value: Leading zeroes not allowed") }
        let mut whole = true;
        if self.peek() == Some('.') {
            whole = false;
            self.at += 1;
            let point = self.at - 1;
            if digits(self) == 0 { return self.odd(self.peek().unwrap_or('.'), point, " in numeric value: Decimal point not followed by a digit") }
        }
        if let Some('e' | 'E') = self.peek() {
            whole = false;
            let mark = self.at;
            self.at += 1;
            if let Some('+' | '-') = self.peek() { self.at += 1 }
            if digits(self) == 0 { return match self.peek() { None => self.ended("expected a digit for number exponent"), Some(c) => self.odd(c, mark, " in numeric value: Exponent indicator not followed by a digit") } }
        }
        if let (true, Some(c)) = (self.open.is_empty(), self.peek().filter(|c| !" \t\r\n".contains(*c))) { return self.odd(c, self.at, ": Expected space separating root-level values") }
        let text: String = self.all[from..self.at].iter().collect();
        if !whole { return Ok(V::Double(text.parse().unwrap_or(f64::NAN))) }
        if text == "-0" { return Ok(V::Int(0)) }
        match serde_json::from_str::<Value>(&text) { Ok(v) if v.is_i64() || v.is_u64() => Ok(V::of(&v, Order::Hash)), _ => Err(Bad::Else(EsError::unsupported("whole numbers of 20 digits and more in the [json] processor"))) }
    }
}
