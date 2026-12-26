//! Taking text apart, for the processors `grok`, `dissect`, `csv` and `uri_parts`.
use super::document::also;
use crate::error::{EsError, Res};
use crate::painless::{Dict, Order, V};
use fancy_regex::{Regex, RegexBuilder};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::sync::LazyLock;

// ---- grok -----------------------------------------------------------------------------------------------------------

/// The patterns that Logstash has names for, from its `logstash-patterns-core` (see NOTICE): the old ones under
/// `disabled`, and those that name their fields as the Elastic Common Schema does under `v1`.
static KNOWN: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(include_str!("grok.json")).expect("it's checked by a test"));
pub fn known(ecs: &str) -> &'static Map<String, Value> { KNOWN[ecs].as_object().expect("it has been looked at") }

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind { Text, Int, Long, Float, Double, Bool }
/// Regular expressions with names for their parts: `%{IP:client} %{NUMBER:bytes:int}`.
pub struct Grok { regex: Regex, /** What each group is called, and what it's turned into. */ groups: Vec<Option<(String, Kind)>> }
impl Grok {
    /// `own` are patterns with names besides those that there are.
    pub fn new(patterns: &[String], own: &Map<String, Value>, ecs: &str, trace: bool) -> Res<Grok> {
        let bank = Bank { known: known(ecs), own };
        for name in own.keys() { bank.goes_around(name, &mut vec![])? }
        let all = match patterns {
            [one] if !trace => bank.whole(one)?,
            all => { let mut parts = vec![]; for (i, p) in all.iter().enumerate() { parts.push(if trace { format!("(?<{TRACE}.{i}>{})", bank.whole(p)?) } else { format!("(?:{})", bank.whole(p)?) }) } parts.join("|") }
        };
        let mut read = Ruby { all: all.chars().collect(), at: 0, out: String::new(), names: vec![], named: all.contains("(?<") && names(&all) };
        read.go()?;
        let regex = RegexBuilder::new(&format!("(?m:{})", read.out)).backtrack_limit(3_000_000).build().map_err(|e| EsError::bad(format!("Speir can't read this regular expression: {e}")))?;
        let groups = read.names.into_iter().map(|n| n.map(|n| {
            // A pattern's own name comes first when it's from one.
            let parts: Vec<&str> = n.split(':').collect();
            let kind = match parts.get(2) { Some(&"int") => Kind::Int, Some(&"long") => Kind::Long, Some(&"float") => Kind::Float, Some(&"double") => Kind::Double, Some(&"boolean") => Kind::Bool, _ => Kind::Text };
            (parts.get(1).unwrap_or(&parts[0]).to_string(), if parts.len() == 3 { kind } else { Kind::Text })
        })).collect();
        Ok(Grok { regex, groups })
    }
    /// What's found of each name. Something that's found more than once is a list.
    pub fn find(&self, text: &str) -> Res<Option<Vec<(String, V)>>> {
        let Some(m) = self.regex.captures(text).map_err(|_| EsError::unsupported(format!("grok patterns that take this many steps for a text; this one has {} characters", text.chars().count())))? else { return Ok(None) };
        let mut out: Vec<(String, Vec<V>)> = vec![];
        for (i, g) in self.groups.iter().enumerate() {
            let (Some((name, kind)), Some(found)) = (g, m.get(i + 1)) else { continue };
            let s = found.as_str();
            let wrong = |t: crate::painless::Thrown| super::document::failed(t);
            let v = match kind {
                Kind::Text => V::text(s), Kind::Bool => V::Bool(s.eq_ignore_ascii_case("true")), Kind::Int => V::Int(crate::painless::java_int(s).map_err(wrong)?), Kind::Long => V::Long(crate::painless::java_long(s).map_err(wrong)?),
                Kind::Float => V::Float(crate::painless::java_float(s).map_err(wrong)?), Kind::Double => V::Double(crate::painless::java_double(s).map_err(wrong)?),
            };
            match out.iter_mut().find(|(n, _)| n == name) { Some((_, all)) => all.push(v), None => out.push((name.clone(), vec![v])) }
        }
        Ok(Some(out.into_iter().map(|(n, mut all)| { let v = if all.len() == 1 { all.remove(0) } else { crate::painless::List::new(all) }; (n, v) }).collect()))
    }
}
/// The name that says which of the patterns it was.
pub const TRACE: &str = "_ingest._grok_match_index";

/// The patterns that others can use by their names.
struct Bank<'a> { known: &'a Map<String, Value>, own: &'a Map<String, Value> }
/// A pattern where another one says `%{NAME}` or `%{NAME:what:type}`.
struct Used<'a> { from: usize, to: usize, name: &'a str, what: Option<&'a str> }
impl Bank<'_> {
    fn get(&self, name: &str) -> Option<&str> { self.own.get(name).or_else(|| self.known.get(name)).and_then(Value::as_str) }
    fn used(s: &str, from: usize) -> Option<Used<'_>> {
        let mut at = from;
        while let Some(i) = s[at..].find("%{") {
            let start = at + i;
            at = start + 2;
            let part = |from: usize, ok: &dyn Fn(char) -> bool| { let rest = &s[from..]; let n = rest.find(|c| !ok(c)).unwrap_or(rest.len()); (&rest[..n], from + n) };
            let (name, mut end) = part(at, &|c| c.is_ascii_digit() || ('A'..='z').contains(&c));
            if name.is_empty() { continue }
            let mut what = None;
            if s[end..].starts_with(':') { let (w, e) = part(end + 1, &|c| c.is_alphanumeric() || "@[]_:.-".contains(c)); if !w.is_empty() { (what, end) = (Some(w), e) } }
            // (What it would be defined as here isn't used, in Elasticsearch either.)
            if s[end..].starts_with('=') { let (d, e) = part(end + 1, &|c| c != '{' && c != '}'); if !d.is_empty() { end = e } }
            if s[end..].starts_with('}') { return Some(Used { from: start, to: end + 1, name, what }) }
        }
        None
    }
    fn whole(&self, pattern: &str) -> Res<String> {
        let (mut out, mut at) = (String::new(), 0);
        while let Some(u) = Bank::used(pattern, at) {
            out.push_str(&pattern[at..u.from]);
            let inner = self.get(u.name).ok_or_else(|| EsError::bad(format!("Unable to find pattern [{}] in Grok's pattern dictionary", u.name)))?;
            let inner = self.whole(inner)?;
            if out.len() + inner.len() > 1 << 20 { return Err(EsError::unsupported("grok patterns of more than a megabyte")) }
            match u.what { Some(w) => out += &format!("(?<{}:{w}>{inner})", u.name), None => out += &format!("(?:{inner})") }
            at = u.to;
        }
        out.push_str(&pattern[at..]);
        Ok(out)
    }
    fn goes_around<'a>(&'a self, name: &'a str, above: &mut Vec<&'a str>) -> Res<()> {
        above.push(name);
        if above[..above.len() - 1].contains(&name) { return Err(EsError::bad(format!("circular reference detected: {}", above.join("->")))) }
        let (text, mut at) = (self.get(name).unwrap_or_default(), 0);
        while let Some(u) = Bank::used(text, at) { if self.own.contains_key(u.name) { self.goes_around(u.name, above)? } at = u.to }
        above.pop();
        Ok(())
    }
}
/// Whether it has groups with names, rather than looking back.
fn names(s: &str) -> bool { s.match_indices("(?<").any(|(i, _)| !s[i + 3..].starts_with(['=', '!'])) }

/// A regular expression the way Ruby reads it, which is how grok has them, written the way our library reads it.
struct Ruby { all: Vec<char>, at: usize, out: String, names: Vec<Option<String>>, named: bool }
/// What a bracket starts: a group, options for the rest of the one it's in, or nothing that's still open.
enum Group { Open, Rest, Whole }
impl Ruby {
    fn peek(&self, n: usize) -> Option<char> { self.all.get(self.at + n).copied() }
    fn starts(&self, s: &str) -> bool { s.chars().enumerate().all(|(i, c)| self.peek(i) == Some(c)) }
    fn go(&mut self) -> Res<()> {
        // How many brackets of ours end with each one of the pattern that's open, and with all of it.
        let mut open = vec![0usize];
        // Where the groups that are open start in what's written, and the last thing that can be repeated; and whether that is already.
        let (mut starts, mut last, mut often) = (vec![], None, false);
        while let Some(c) = self.peek(0) {
            self.at += 1;
            let start = self.out.len();
            match c {
                '*' | '+' | '?' => {
                    if last.is_none() { return Err(EsError::bad("target of repeat operator is not specified")) }
                    if often { self.again(last) }
                    self.out.push(c);
                    if let Some(c @ ('?' | '+')) = self.peek(0) { self.out.push(c); self.at += 1 }
                    often = true;
                    continue
                }
                '\\' => self.escape(false)?,
                '[' => self.set()?,
                '(' => match self.group()? { Group::Open => { open.push(1); starts.push(start) } Group::Rest => *open.last_mut().expect("there's always one") += 1, Group::Whole => {} },
                ')' => { let n = open.pop().filter(|_| !open.is_empty()).ok_or_else(|| EsError::bad("unmatched close parenthesis"))?; self.out.push_str(&")".repeat(n)); (last, often) = (starts.pop(), false); continue }
                '{' => {
                    let end = self.all[self.at..].iter().position(|c| *c == '}').map(|i| self.all[self.at..self.at + i].iter().collect::<String>());
                    let (low, high) = end.as_deref().map(|s| s.split_once(',').map_or((s, None), |(a, b)| (a, Some(b)))).unwrap_or(("x", None));
                    let digits = |s: &str| s.chars().all(|c| c.is_ascii_digit());
                    if digits(low) && high.is_none_or(digits) && !(low.is_empty() && high.is_none_or(str::is_empty)) {
                        if often { self.again(last) }
                        self.out += &format!("{{{}{}}}", if low.is_empty() { "0" } else { low }, high.map_or(String::new(), |h| format!(",{h}")));
                        self.at += end.as_ref().map_or(0, |s| s.chars().count() + 1);
                        // (After `{n}` a question mark is that it may be left out.)
                        if high.is_some() && self.peek(0) == Some('?') { self.out.push('?'); self.at += 1 }
                        often = true;
                        continue
                    } else { self.out.push_str("\\{") }
                }
                '}' => self.out.push_str("\\}"),
                ']' => self.out.push_str("\\]"),
                c => self.out.push(c),
            }
            (last, often) = (if c == '|' || c == '(' && self.out.ends_with(['(', ':', '=', '!', '>']) { None } else { Some(start) }, false);
        }
        if open.len() > 1 { return Err(EsError::bad("end pattern with unmatched parenthesis")) }
        self.out.push_str(&")".repeat(open[0]));
        Ok(())
    }
    /// Before something that says how often of what has that already, which Ruby takes for a repeat of the whole.
    fn again(&mut self, last: Option<usize>) { if let Some(i) = last { self.out.insert_str(i, "(?:"); self.out.push(')') } }
    fn group(&mut self) -> Res<Group> {
        if self.peek(0) != Some('?') { if self.named { self.out.push_str("(?:") } else { self.names.push(None); self.out.push('(') } return Ok(Group::Open) }
        for plain in ["?:", "?=", "?!", "?>", "?<=", "?<!"] { if self.starts(plain) { self.out.push('('); self.out.push_str(plain); self.at += plain.len(); return Ok(Group::Open) } }
        if self.starts("?#") { while let Some(c) = self.peek(0) { self.at += 1; if c == ')' { self.out.push_str("(?:)"); return Ok(Group::Whole) } } return Err(EsError::bad("end pattern in group")) }
        if self.starts("?<") || self.starts("?'") {
            let close = if self.peek(1) == Some('<') { '>' } else { '\'' };
            self.at += 2;
            let mut name = String::new();
            loop { match self.peek(0) { None => return Err(EsError::bad("end pattern in group")), Some(c) if c == close => { self.at += 1; break } Some(c) => { name.push(c); self.at += 1 } } }
            if name.is_empty() { return Err(EsError::bad("group name is empty")) }
            self.names.push(Some(name));
            self.out.push('(');
            return Ok(Group::Open)
        }
        // Options, for the rest of the group or for one of its own.
        let mut flags = String::new();
        self.at += 1;
        while let Some(c) = self.peek(0) {
            self.at += 1;
            match c {
                'i' | 'x' | '-' => flags.push(c),
                // In Ruby this is that a dot is also the end of a line.
                'm' => flags.push('s'),
                // `(?i)` is for the rest of the group that it's in, with all that's after a `|` there.
                ')' | ':' => { if flags.ends_with('-') { flags.pop(); } self.out += &format!("(?{flags}:"); return Ok(if c == ':' { Group::Open } else { Group::Rest }) }
                _ => break,
            }
        }
        Err(EsError::bad("undefined group option"))
    }
    /// What's after a backslash.
    fn escape(&mut self, in_set: bool) -> Res<()> {
        let c = self.peek(0).ok_or_else(|| EsError::bad("end pattern at escape"))?;
        self.at += 1;
        let class = |s: &str, not: bool| format!("[{}{s}]", if not { "^" } else { "" });
        match c {
            'w' | 'W' => self.out += &class("0-9A-Za-z_", c == 'W'), 'd' | 'D' => self.out += &class("0-9", c == 'D'), 's' | 'S' => self.out += &class("\\t\\n\\x0B\\x0C\\r ", c == 'S'), 'h' | 'H' => self.out += &class("0-9A-Fa-f", c == 'H'),
            't' | 'n' | 'r' | 'f' | 'v' | 'a' => self.out += &format!("\\{c}"), 'e' => self.out.push_str("\\x1B"),
            'b' if in_set => self.out.push_str("\\x08"),
            'b' | 'B' | 'A' | 'z' | 'Z' if !in_set => { self.out.push('\\'); self.out.push(c) }
            'x' if self.peek(0) == Some('{') => self.out.push_str("\\x"),
            'x' => {
                let digits: String = (0..2).map_while(|i| self.peek(i).filter(char::is_ascii_hexdigit)).collect();
                if digits.is_empty() { return Err(EsError::bad("invalid code point value")) }
                self.at += digits.len();
                self.out += &format!("\\x{{{digits}}}");
            }
            'u' => {
                let digits: String = (0..4).map_while(|i| self.peek(i).filter(char::is_ascii_hexdigit)).collect();
                if digits.len() < 4 { return Err(EsError::bad("too short digit string")) }
                self.at += 4;
                self.out += &format!("\\x{{{digits}}}");
            }
            'p' | 'P' if self.peek(0) == Some('{') => { self.out.push('\\'); self.out.push(c); while let Some(c) = self.peek(0) { self.at += 1; self.out.push(c); if c == '}' { break } } }
            '1'..='9' if !in_set => { if self.named { return Err(EsError::bad("numbered backref/call is not allowed. (use name)")) } self.out += &format!("\\{c}") }
            '0' => self.out.push_str("\\x00"),
            'k' | 'g' | 'G' | 'R' | 'X' | 'K' | 'c' | 'C' | 'M' | 'y' | 'Y' | 'p' | 'P' | '1'..='9' => return Err(EsError::unsupported(format!("[\\{c}] in grok patterns"))),
            c if c.is_ascii_alphanumeric() => self.out.push(c),
            c => self.out += &regex::escape(&c.to_string()),
        }
        Ok(())
    }
    /// What's in square brackets.
    fn set(&mut self) -> Res<()> {
        self.out.push('[');
        if self.peek(0) == Some('^') { self.out.push('^'); self.at += 1 }
        // The first one closes nothing.
        if self.peek(0) == Some(']') { self.out.push_str("\\]"); self.at += 1 }
        loop {
            let c = self.peek(0).ok_or_else(|| EsError::bad("premature end of char-class"))?;
            self.at += 1;
            match c {
                ']' => { self.out.push(']'); return Ok(()) }
                '[' if self.peek(0) == Some(':') => {
                    let name: String = self.all[self.at + 1..].iter().take_while(|c| **c != ':').collect();
                    let (not, name) = name.strip_prefix('^').map_or((false, name.as_str()), |n| (true, n));
                    let class = match name {
                        "alnum" => "\\p{Alphabetic}\\p{M}\\p{Nd}", "alpha" => "\\p{Alphabetic}\\p{M}", "digit" => "\\p{Nd}", "upper" => "\\p{Uppercase}", "lower" => "\\p{Lowercase}", "space" => "\\p{White_Space}", "blank" => "\\p{Zs}\\t", "cntrl" => "\\p{Cc}", "xdigit" => "0-9A-Fa-f",
                        "punct" => "\\p{P}$+<=>^`|~", "word" => "\\p{Alphabetic}\\p{M}\\p{Nd}\\p{Pc}", "ascii" => "\\x00-\\x7F",
                        _ => return Err(EsError::unsupported(format!("[[:{name}:]] in grok patterns"))),
                    };
                    self.out += &format!("[{}{class}]", if not { "^" } else { "" });
                    self.at += name.chars().count() + usize::from(not) + 3;
                }
                '[' => self.set()?,
                '\\' => self.escape(true)?,
                '&' if self.peek(0) == Some('&') => { self.at += 1; self.out.push_str("&&") }
                // By itself it's a range, and these mean something else twice.
                '-' if self.peek(0) == Some('-') || self.out.ends_with('[') || self.out.ends_with(']') => self.out.push_str("\\-"),
                '~' | '&' | '#' | ' ' => { self.out.push('\\'); self.out.push(c) }
                c => self.out.push(c),
            }
        }
    }
}

// ---- dissect --------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum How { Plain, Skip, /** Added to the others of its name, in this order. */ Append(i32), /** Its value is the name of another. */ Name, Value }
/// Text with keys between delimiters: `%{client} [%{when}] %{+rest}`.
pub struct Dissect { pattern: String, first: String, keys: Vec<(Key, String)>, between: String }
#[derive(Debug, Clone)]
struct Key { name: String, how: How, /** Whether more of the delimiter than one doesn't count. */ pads: bool }
impl Key {
    fn read(s: &str) -> Result<Key, String> {
        let (body, pads) = s.strip_suffix("->").map_or((s, false), |b| (b, true));
        let wrong = |why: &str| Err(format!("KeyParse: Unable to parse key: {s} Reason: {why}"));
        // What says how it's used can be anywhere in it, and then the name is what's after that.
        let marks: Vec<(usize, char)> = body.char_indices().filter(|(_, c)| "+?*&/".contains(*c)).collect();
        let (name, how) = match marks[..] {
            [] => (body, if body.is_empty() { How::Skip } else { How::Plain }),
            [(i, '+')] => (&body[i + 1..], How::Append(0)),
            [(i, '?')] => (&body[i + 1..], How::Skip), [(i, '*')] => (&body[i + 1..], How::Name), [(i, '&')] => (&body[i + 1..], How::Value),
            // Only something that's added has a place.
            [(i, '+'), (n, '/')] => { let at = &body[n + 1..]; (if !at.is_empty() && at.bytes().all(|b| b.is_ascii_digit()) { &body[i + 1..n] } else { "" }, How::Append(at.parse().unwrap_or(i32::MAX))) }
            [_] => ("", How::Name),
            _ => return wrong("multiple modifiers are not allowed."),
        };
        if name.is_empty() && how != How::Skip { return wrong("The key name could not be determined") }
        let name = name.to_string();
        Ok(Key { name, how, pads })
    }
}
impl Dissect {
    pub fn new(pattern: &str, between: &str) -> Res<Dissect> {
        let wrong = |why: String| caused_by(EsError::new(500, "exception", format!("org.elasticsearch.dissect.DissectException${why}")), &why);
        let mut keys = vec![];
        let first = pattern.find("%{").map_or("", |i| &pattern[..i]);
        let mut rest = &pattern[first.len()..];
        while let Some(r) = rest.strip_prefix("%{") {
            let Some(end) = r.find('}') else { break };
            let after = &r[end + 1..];
            // (There's always something between two keys, so one right after another is taken for what comes after the first.)
            let next = after.char_indices().skip(1).map(|(i, _)| i).find(|i| after[*i..].starts_with("%{")).unwrap_or(after.len());
            keys.push((Key::read(&r[..end]).map_err(wrong)?, after[..next].to_string()));
            rest = &after[next..];
        }
        if keys.iter().all(|k| k.0.how == How::Skip) { return Err(wrong(format!("PatternParse: Unable to parse pattern: {pattern} Reason: Unable to find any keys or delimiters."))) }
        let added: Vec<String> = keys.iter().filter(|k| matches!(k.0.how, How::Append(_))).map(|k| k.0.name.clone()).collect();
        for (k, _) in &mut keys { if k.how == How::Plain && added.contains(&k.name) { k.how = How::Append(0) } }
        let of = |how: How| { let mut all: Vec<&str> = keys.iter().filter(|k| k.0.how == how).map(|k| k.0.name.as_str()).collect(); all.sort(); all };
        let (names, values) = (of(How::Name), of(How::Value));
        if names != values {
            // Each name with the one it goes with has to be there twice in all.
            let all: Vec<&str> = keys.iter().filter(|k| matches!(k.0.how, How::Name | How::Value)).map(|k| k.0.name.as_str()).collect();
            let of = |n: &str| all.iter().filter(|o| **o == n).count();
            // (The first of them in the order that Java's maps have.)
            let sorted = Dict::of(Order::Hash);
            for n in &all { sorted.put(V::text(n), V::Null); }
            let first = sorted.keys().iter().map(V::to_string).find(|n| of(n) != 2).unwrap_or_default();
            let odd: Vec<&str> = all.iter().copied().filter(|n| **n == first).collect();
            return Err(wrong(format!("PatternParse: Unable to parse pattern: {pattern} Reason: Found invalid key/reference associations: '{}' Please ensure each '*<key>' is matched with a matching '&<key>", odd.join(","))))
        }
        Ok(Dissect { pattern: pattern.into(), first: first.into(), keys, between: between.into() })
    }
    pub fn find(&self, text: &str) -> Option<Vec<(String, String)>> {
        let rest = text.strip_prefix(self.first.as_str()).filter(|r| !r.is_empty())?;
        let (input, mut keys, mut found) = (rest.as_bytes(), self.keys.iter(), vec![]);
        let one = keys.next()?;
        let (mut key, mut end) = (&one.0, &one.1);
        let (mut at, mut from) = (0, 0);
        // One character of a delimiter at a time, as Elasticsearch does it. (Delimiters start where characters do.)
        'all: while at < input.len() {
            if end.is_empty() || !input[at..].starts_with(end.as_bytes()) { at += 1; continue }
            found.push((key, &rest[from..at]));
            at += end.len();
            while at < input.len() && input[at..].starts_with(end.as_bytes()) {
                at += end.len();
                if !key.pads {
                    // (It goes on looking for this delimiter, not for the one after the next key.)
                    match keys.next() { Some(next) => key = &next.0, None => break }
                    found.push((key, ""));
                }
            }
            match keys.next() { Some(next) => (key, end) = (&next.0, &next.1), None => break 'all }
            from = at;
        }
        if found.len() < self.keys.len() && end.is_empty() { found.push((key, rest.get(from..).unwrap_or_default())) }
        if found.len() != self.keys.len() { return None }
        let mut out: Vec<(String, String)> = vec![];
        let mut put = |k: &str, v: String| match out.iter_mut().find(|(n, _)| n == k) { Some(o) => o.1 = v, None => out.push((k.into(), v)) };
        let mut added: BTreeMap<&str, Vec<(i32, &str)>> = BTreeMap::new();
        for (k, v) in &found {
            match k.how {
                How::Plain => put(&k.name, v.to_string()),
                How::Append(n) => added.entry(&k.name).or_default().push((n, v)),
                How::Name => if let Some((_, value)) = found.iter().find(|(o, _)| o.how == How::Value && o.name == k.name) { put(v, value.to_string()) },
                How::Skip | How::Value => {}
            }
        }
        for (k, mut all) in added { all.sort_by_key(|a| a.0); put(k, all.iter().map(|a| a.1).collect::<Vec<_>>().join(&self.between)) }
        Some(out)
    }
    pub fn mismatch(&self, text: &str) -> EsError { EsError::new(500, "find_match", format!("Unable to find match for dissect pattern: {} against source: {text}", self.pattern)) }
}
fn caused_by(e: EsError, why: &str) -> EsError {
    let (kind, reason) = why.split_once(": ").unwrap_or(("", why));
    let e = EsError { reason: format!("org.elasticsearch.dissect.DissectException${kind}: {reason}"), ..e };
    also(e, "caused_by", json!({"type": if kind == "KeyParse" { "key_parse" } else { "pattern_parse" }, "reason": reason}))
}

// ---- csv ------------------------------------------------------------------------------------------------------------

/// The fields in a line, up to this many. One that's empty, or that isn't there, is `None`.
pub fn csv(line: &str, most: usize, separator: char, quote: char, trim: bool) -> (Vec<Option<String>>, Res<()>) {
    enum State { Start, Plain, Quoted, After, /** That, and then a space, with which the field is done. */ Done }
    let s: Vec<char> = line.chars().collect();
    let part = |from: usize, to: usize| s.get(from..to).map(|p| p.iter().collect::<String>()).unwrap_or_default();
    let wrong = |out, why: String| (out, Err(EsError::bad(why)));
    let (mut out, mut state, mut from, mut spaces, mut held) = (vec![], State::Start, 0, 0, String::new());
    // Places are counted in UTF-16.
    let place = |i: usize| s[..i].iter().map(|c| c.len_utf16()).sum::<usize>();
    let some = |s: String| if s.is_empty() { None } else { Some(s) };
    for (i, c) in s.iter().copied().enumerate() {
        let blank = c == ' ' || c == '\t';
        match state {
            State::Start => {
                if c == quote { state = State::Quoted; from = i + 1; held.clear() }
                else if c == separator { from += 1; out.push(None); if out.len() == most { return (out, Ok(())) } }
                else if blank { if trim { from += 1 } }
                // (It doesn't look at what a field starts with, so that can be the end of a line.)
                else { state = State::Plain; spaces = 0 }
            }
            State::Plain => {
                if c == separator { state = State::Start; out.push(some(part(from, i - if trim { spaces } else { 0 }))); if out.len() == most { return (out, Ok(())) } from = i + 1; spaces = 0 }
                else if blank { spaces += 1 }
                else if c == quote || c == '\n' || c == '\r' { return wrong(out, format!("Illegal character inside unquoted field at {}", place(i))) }
                else { spaces = 0 }
            }
            State::Quoted => if c == quote { state = State::After; held += &part(from, i); from = i + 1 },
            State::After => {
                if c == quote { state = State::Quoted; held.push(quote); from = i + 1 }
                else if c == separator { state = State::Start; out.push(some(std::mem::take(&mut held))); if out.len() == most { return (out, Ok(())) } from = i + 1; spaces = 0 }
                else if blank { state = State::Done; out.push(some(std::mem::take(&mut held))); if out.len() == most { return (out, Ok(())) } }
                else { return wrong(out, format!("character '{c}' after quoted field at {}", place(i))) }
            }
            State::Done => {
                if c == separator { state = State::Start; from = i + 1; spaces = 0 }
                else if !blank { return wrong(out, format!("character '{c}' after quoted field at {}", place(i))) }
            }
        }
    }
    match state { State::Start | State::Done => {} State::Plain => out.push(some(part(from, s.len()))), State::Quoted => return wrong(out, "Unmatched quote".into()), State::After => out.push(some(held)) }
    (out, Ok(()))
}

// ---- uri_parts ------------------------------------------------------------------------------------------------------

/// The parts of an address, as Java's `URI` finds them, or `URL` when it's no good for that.
pub struct Uri { scheme: Option<String>, user: Option<String>, host: Option<String>, port: Option<u32>, path: Option<String>, query: Option<String>, fragment: Option<String> }
impl Uri {
    pub fn read(s: &str) -> Option<Uri> { Uri::strict(s).or_else(|| Uri::lenient(s)) }
    fn strict(s: &str) -> Option<Uri> {
        // Letters that aren't ASCII are fine, spaces and control characters of any kind aren't.
        let ok = |s: &str, more: &str| {
            let b = s.as_bytes();
            s.char_indices().all(|(i, c)| match c {
                '%' => b.len() > i + 2 && b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit(),
                c if c.is_ascii() => c.is_ascii_alphanumeric() || "_-!.~'()*,;:$&+=".contains(c) || more.contains(c),
                c => !c.is_whitespace() && !c.is_control() && !('\u{2000}'..='\u{200A}').contains(&c),
            })
        };
        let (s, fragment) = s.split_once('#').map_or((s, None), |(a, b)| (a, Some(b)));
        if fragment.is_some_and(|f| !ok(f, "/@?[]")) { return None }
        let colon = s.find([':', '/', '?']).filter(|i| s.as_bytes()[*i] == b':');
        let (scheme, rest) = match colon {
            Some(0) => return None,
            Some(i) => { if !s.starts_with(|c: char| c.is_ascii_alphabetic()) || !s[..i].chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) { return None } (Some(s[..i].to_string()), &s[i + 1..]) }
            None => (None, s),
        };
        let mut out = Uri { scheme, user: None, host: None, port: None, path: None, query: None, fragment: fragment.map(plain) };
        if out.scheme.is_some() && !rest.starts_with('/') { return (!rest.is_empty() && ok(rest, "/?@[]")).then_some(out) }
        let (rest, query) = rest.split_once('?').map_or((rest, None), |(a, b)| (a, Some(b)));
        if query.is_some_and(|q| !ok(q, "/@?[]")) { return None }
        let path = match rest.strip_prefix("//") {
            Some(r) => {
                let end = r.find('/').unwrap_or(r.len());
                let authority = &r[..end];
                if authority.is_empty() && r[end..].is_empty() && query.is_none() && fragment.is_none() { return None }
                if !authority.is_empty() { if !out.server(authority) && !ok(authority, "@") { return None } }
                &r[end..]
            }
            None => rest,
        };
        if !ok(path, "/@") { return None }
        (out.path, out.query) = (Some(plain(path)), query.map(plain));
        Some(out)
    }
    /// Whether it's a user, a host and a port. Something else is fine too, but has no parts.
    fn server(&mut self, s: &str) -> bool {
        let (user, rest) = s.rsplit_once('@').map_or((None, s), |(a, b)| (Some(a), b));
        if user.is_some_and(|u| u.contains(['@', '[', ']']) || !u.is_ascii() && u.contains(' ')) { return false }
        let (host, port) = if rest.starts_with('[') { let Some(end) = rest.find(']') else { return false }; (&rest[..=end], rest[end + 1..].strip_prefix(':').or(rest[end + 1..].is_empty().then_some(""))) } else { rest.split_once(':').map_or((rest, Some("")), |(h, p)| (h, Some(p))) };
        let Some(port) = port else { return false };
        let fine = if let Some(six) = host.strip_prefix('[') { six[..six.len() - 1].split('%').next().is_some_and(|a| a.parse::<std::net::Ipv6Addr>().is_ok()) } else if host.parse::<std::net::Ipv4Addr>().is_ok() { true } else {
            let labels: Vec<&str> = host.strip_suffix('.').unwrap_or(host).split('.').collect();
            labels.iter().all(|l| !l.is_empty() && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && !l.starts_with('-') && !l.ends_with('-')) && labels.last().is_some_and(|l| l.starts_with(|c: char| c.is_ascii_alphabetic()))
        };
        if !fine || !port.bytes().all(|b| b.is_ascii_digit()) { return false }
        let port = if port.is_empty() { None } else { match port.parse::<i32>() { Ok(p) => Some(p as u32), Err(_) => return false } };
        (self.user, self.host, self.port) = (user.map(plain), Some(host.into()), port);
        true
    }
    /// Java's `URL` takes nearly anything with a protocol that it knows, and leaves it as it is.
    fn lenient(s: &str) -> Option<Uri> {
        let s = s.trim_matches(|c| c <= ' ');
        let (scheme, rest) = s.split_once(':').filter(|(p, _)| ["http", "https", "ftp", "file", "jar", "mailto"].contains(&p.to_ascii_lowercase().as_str()))?;
        let scheme = scheme.to_ascii_lowercase();
        if scheme == "jar" { return None }
        let (rest, fragment) = rest.split_once('#').map_or((rest, None), |(a, b)| (a, Some(b.to_string())));
        let mail = scheme == "mailto";
        if mail && rest.trim().is_empty() { return None }
        let (rest, query) = if mail { rest.rsplit_once('?') } else { rest.split_once('?') }.map_or((rest, None), |(a, b)| (a, Some(b.to_string())));
        let mut out = Uri { scheme: Some(scheme), user: None, host: Some(String::new()), port: None, path: None, query, fragment: fragment.filter(|_| !mail) };
        let path = match rest.strip_prefix("//").filter(|r| !mail && !r.starts_with("//")) {
            Some(r) => {
                let end = r.find('/').unwrap_or(r.len());
                // With more than one @ it isn't about a host.
                let (user, host) = if r[..end].matches('@').count() > 1 { (None, "") } else { r[..end].rsplit_once('@').map_or((None, &r[..end]), |(u, h)| (Some(u.to_string()), h)) };
                if host.starts_with('[') && !host.find(']').is_some_and(|i| host[1..i].split('%').next().is_some_and(|a| a.parse::<std::net::Ipv6Addr>().is_ok()) && (host.len() == i + 1 || host[i + 1..].starts_with(':'))) { return None }
                let at = if host.starts_with('[') { host.find(']').map(|i| i + 1).filter(|i| host[*i..].starts_with(':')) } else { host.find(':') };
                let (host, port) = at.map_or((host, ""), |i| (&host[..i], &host[i + 1..]));
                if user.as_ref().is_some_and(|u| u.contains(['\\', '[', ']', '@', '/'])) || host.contains([' ', '|', '<', '>', '"', '\\', '^', '`', '{', '}', '\t']) || !host.starts_with('[') && host.contains(['[', ']']) { return None }
                out.port = if port.is_empty() { None } else { Some(port.parse::<i32>().ok().filter(|p| *p >= -1)? as u32) };
                (out.user, out.host) = (user, Some(host.into()));
                &r[end..]
            }
            None => rest,
        };
        out.path = Some(path.into());
        Some(out)
    }
    /// Everything there is of it, by the names the processor has for them.
    pub fn parts(self) -> Vec<(&'static str, V)> {
        let mut out = vec![];
        let mut text = |k, v: &Option<String>| if let Some(v) = v { out.push((k, V::text(v))) };
        text("domain", &self.host); text("fragment", &self.fragment); text("path", &self.path); text("query", &self.query); text("scheme", &self.scheme);
        if let Some(last) = self.path.as_deref().and_then(|p| p.rfind('/').map(|i| &p[i..])) && let Some(i) = last.rfind('.') { out.push(("extension", V::text(&last[i + 1..]))) }
        if let Some(p) = self.port { out.push(("port", V::Int(p as i32))) }
        if let Some(u) = &self.user { out.push(("user_info", V::text(u))); if let Some((name, word)) = u.split_once(':') { out.push(("username", V::text(name))); out.push(("password", V::text(word))) } }
        out
    }
}
/// What `%41` and the like stand for.
fn plain(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() { if b[i] == b'%' && let Some(n) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) { out.push(n); i += 3 } else { out.push(b[i]); i += 1 } }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_known_pattern_can_be_read() {
        // (These have a mistake in them, and Elasticsearch can't read them either.)
        let broken = ["CISCOFW106023", "CISCOFW106100", "CISCOFW106100_2_3", "EXIM", "EXIM_MESSAGE_ARRIVAL", "EXIM_NAMED_FIELDS", "EXIM_REMOTE_HOST", "S3_ACCESS_LOG"];
        for ecs in ["disabled", "v1"] { for name in known(ecs).keys() { let e = Grok::new(&[format!("%{{{name}}}")], &Map::new(), ecs, false).err(); assert_eq!(e.is_some(), ecs == "v1" && broken.contains(&name.as_str()), "{ecs} {name}: {e:?}") } }
    }
    #[test]
    fn dissects() {
        let d = |p: &str, s: &str| Dissect::new(p, "").unwrap().find(s).map(|all| all.into_iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("|"));
        assert_eq!(d("%{a} %{b}", "x  y").as_deref(), Some("a=x|b="));
        assert_eq!(d("%{a->} %{b}", "x    y").as_deref(), Some("a=x|b=y"));
        assert_eq!(d("%{+a/2} %{+a/1}", "1 2").as_deref(), Some("a=21"));
        assert_eq!(d("%{*k}=%{&k}", "é=ü").as_deref(), Some("é=ü"));
        assert_eq!(d("%{a}%{b}", "12"), None);
        assert_eq!(d("%{a}", ""), None);
    }
}
