//! Templates: text with places in it to fill in, in the Mustache language the way Elasticsearch has it. It's read as the
//! library that Elasticsearch uses reads it (mustache.java, see NOTICE), as what's left of the lines around a tag depends on that.
use super::stored;
use crate::error::{EsError, Res};
use crate::painless::limits::{self, Turn};
use crate::painless::{Order, V};
use serde_json::{Value, json};

/// What makes a value safe to put in the text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Escape { Json, Url, No }
impl Escape {
    pub fn named(content_type: &str) -> Res<Escape> {
        Ok(match content_type {
            "application/json" | "application/json;charset=utf-8" | "application/json; charset=utf-8" => Escape::Json,
            "text/plain" => Escape::No, "application/x-www-form-urlencoded" => Escape::Url,
            other => return Err(EsError::bad(format!("No encoder found for MIME type [{other}]"))),
        })
    }
    fn of(self, s: &str) -> String { match self { Escape::Json => quoted(s), Escape::Url => encoded(s), Escape::No => s.into() } }
}
/// Text inside the quotes of JSON.
fn quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""), '\\' => out.push_str("\\\\"), '\n' => out.push_str("\\n"), '\r' => out.push_str("\\r"), '\t' => out.push_str("\\t"), '\u{8}' => out.push_str("\\b"), '\u{C}' => out.push_str("\\f"),
            c if c < ' ' => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out
}
/// As a form in a browser sends it.
fn encoded(s: &str) -> String {
    s.bytes().map(|b| match b { b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' | b'*' | b'_' => char::from(b).to_string(), b' ' => "+".into(), b => format!("%{b:02X}") }).collect()
}

#[derive(Debug, Clone, PartialEq)]
enum Part {
    Text(String),
    /// Nothing to see, but it counts where only one thing may be.
    Comment,
    Value { name: String, raw: bool },
    /// `{{#name}}`: once for each in a list, or once with what it is, if it's anything.
    Each(String, Vec<Part>),
    Without(String, Vec<Part>),
    /// `{{$name}}`: a part that a template made from this one could replace.
    Block(Vec<Part>),
    /// These three are Elasticsearch's own. The name is what's between the tags, when that's only text.
    Json(Option<String>),
    Join { name: Option<String>, by: String, parts: Vec<Part> },
    Url(Vec<Part>),
}

/// Reads a template, for one pair of tags at a time.
struct Reader { text: Vec<char>, at: usize, line: usize }
/// What opens and closes a tag. Only the first two characters count, as in the library.
#[derive(Clone)]
struct Marks { open: Vec<char>, close: Vec<char> }

fn add(parts: &mut Vec<Part>, text: &mut String) {
    if text.is_empty() { return }
    if let Some(Part::Text(t)) = parts.last_mut() { t.push_str(text); text.clear() } else { parts.push(Part::Text(std::mem::take(text))) }
}

impl Reader {
    fn next(&mut self) -> Option<char> { let c = self.text.get(self.at).copied(); self.at += 1; c }
    /// Whether the mark is here, when its first character was just read.
    fn rest_of(&mut self, mark: &[char]) -> bool { let there = mark.len() == 1 || self.text.get(self.at) == Some(&mark[1]); if there && mark.len() > 1 { self.at += 1 } there }
    fn wrong(&self, why: String) -> String { format!("{why} @[query-template:{}]", self.line) }

    /// Everything up to the end of the section called `tag`.
    fn parts(&mut self, tag: Option<&str>, mut marks: Marks, mut first_on_line: bool, deep: usize) -> Result<Vec<Part>, String> {
        if deep > 200 { return Err(self.wrong("Speir doesn't support this many sections inside each other".into())) }
        let (mut parts, mut text, mut only_space, mut cr) = (vec![], String::new(), true, false);
        // Right after a tag that a section starts with: a line with nothing else on it isn't part of the text.
        let mut after_tag = self.line != 0;
        self.line = self.line.max(1);
        while let Some(c) = self.next() {
            if c == '\r' { cr = true; continue }
            if c == '\n' {
                self.line += 1;
                if !after_tag || !only_space { if cr { text.push('\r') } text.push('\n') }
                (after_tag, only_space, first_on_line, cr) = (false, true, true, false);
                add(&mut parts, &mut text);
                continue;
            }
            if c != marks.open[0] || !self.rest_of(&marks.open) { only_space &= c == ' ' || c == '\t'; text.push(c); continue }
            let (mut said, mut closed) = (String::new(), false);
            while let Some(c) = self.next() { if c == marks.close[0] && self.rest_of(&marks.close) { closed = true; break } said.push(c) }
            let Some(kind) = said.chars().next() else { return Err(self.wrong("Empty mustache".into())) };
            let name = said[kind.len_utf8()..].trim().to_string();
            match kind {
                '#' | '^' | '<' | '$' => {
                    first_on_line &= only_space;
                    let line = self.line;
                    let inner = self.parts(Some(&name), marks.clone(), first_on_line, deep + 1)?;
                    let lines = self.line - line;
                    if !only_space || lines == 0 { add(&mut parts, &mut text) } else { text.clear() }
                    parts.push(self.section(kind, name, inner)?);
                    after_tag = lines != 0;
                }
                '/' => {
                    if !first_on_line || !only_space { add(&mut parts, &mut text) }
                    if tag != Some(&name) { return Err(self.wrong(format!("Mismatched start/end tags: {} != {name} in query-template:{}", tag.unwrap_or("null"), self.line))) }
                    return Ok(parts);
                }
                '>' => return Err(format!("Cannot expand '{name}' because partial templates are not supported")),
                '{' => {
                    add(&mut parts, &mut text);
                    let name = if marks.close.get(1) == Some(&'}') { if self.next() != Some('}') { return Err(self.wrong(format!("Improperly closed variable in query-template:{}", self.line))) } name } else { let mut n = name; n.pop(); n };
                    parts.push(named(name, true)?);
                }
                '&' => { add(&mut parts, &mut text); parts.push(named(name, true)?) }
                '%' => { if name.to_uppercase().starts_with("IMPLICIT-ITERATOR") { return Err("Speir doesn't support [IMPLICIT-ITERATOR] in templates".into()) } add(&mut parts, &mut text) }
                '!' => { parts.push(Part::Comment); add(&mut parts, &mut text) }
                '=' => {
                    add(&mut parts, &mut text);
                    let mut said: Vec<char> = said.chars().skip(1).collect();
                    said.pop();
                    let said: String = said.into_iter().collect();
                    let two: Vec<Vec<char>> = said.split_whitespace().map(|m| m.chars().collect()).collect();
                    let [open, close] = &two[..] else { return Err(self.wrong(format!("Invalid delimiter string: {said}"))) };
                    marks = Marks { open: open.clone(), close: close.clone() };
                }
                _ => {
                    if !closed { return Err(self.wrong("Improperly closed variable".into())) }
                    add(&mut parts, &mut text);
                    parts.push(named(said.trim().into(), false)?);
                }
            }
            first_on_line = false;
        }
        add(&mut parts, &mut text);
        match tag { None => Ok(parts), Some(t) => Err(self.wrong(format!("Failed to close '{t}' tag"))) }
    }

    fn section(&self, kind: char, name: String, inner: Vec<Part>) -> Result<Part, String> {
        if kind == '<' { return Err(format!("Template {name} not found")) }
        if kind == '$' { return Ok(Part::Block(inner)) }
        if kind == '^' { return Ok(Part::Without(name, inner)) }
        // Text after something belongs to that, so the only thing in there can be followed by some.
        let one = |inner: &[Part]| match inner { [Part::Text(t)] => Ok(Some(t.clone())), [Part::Text(_), ..] => Err(()), [_] | [_, Part::Text(_)] => Ok(None), _ => Err(()) }.map_err(|()| self.wrong(format!("Mustache function [{}] must contain one and only one identifier", if name.eq_ignore_ascii_case("tojson") { "toJson" } else { "join" })));
        if name.eq_ignore_ascii_case("tojson") { return Ok(Part::Json(one(&inner)?)) }
        if name.eq_ignore_ascii_case("join") { return Ok(Part::Join { name: one(&inner)?, by: ",".into(), parts: inner }) }
        if let Some(by) = name.strip_prefix("join delimiter='").and_then(|d| d.strip_suffix('\'')) { return Ok(Part::Join { name: one(&inner)?, by: by.into(), parts: inner }) }
        if name.eq_ignore_ascii_case("url") { return Ok(Part::Url(inner)) }
        Ok(Part::Each(name, inner))
    }
}
fn named(name: String, raw: bool) -> Result<Part, String> { if name.starts_with('*') { Err("Speir doesn't support names that start with [*] in templates".into()) } else { Ok(Part::Value { name, raw }) } }

/// What something has under this name. Only maps and lists have anything.
fn has(of: &V, name: &str) -> Option<V> {
    match of {
        V::Map(m) => m.named(name),
        V::List(l) => { let l = l.all.borrow(); if name == "size" { return Some(V::Int(l.len() as i32)) } name.parse::<i32>().ok().and_then(|i| l.get(usize::try_from(i).ok()?).filter(|v| !v.is_null()).cloned()) }
        V::Null => None,
        v => name.is_empty().then(|| v.clone()),
    }
}
/// What a name stands for, from the innermost section outwards. `None` is also a null.
fn find(name: &str, around: &[V]) -> Option<V> {
    if name == "." { return around.last().cloned() }
    let within = |of: &V| has(of, name).or_else(|| { let mut parts = name.split('.').peekable(); let mut at = of.clone(); parts.peek()?; if !name.contains('.') { return None } for p in parts { at = has(&at, p)? } Some(at) });
    around.iter().rev().find_map(within).filter(|v| !v.is_null())
}
/// A value in the text. A list is written like a map of its places.
fn shown(v: &V) -> String {
    match v { V::List(l) => format!("{{{}}}", l.all.borrow().iter().enumerate().map(|(i, v)| format!("{i}={v}")).collect::<Vec<_>>().join(", ")), v => v.to_string() }
}
/// Whether a section with this is there.
fn something(v: Option<&V>) -> bool { match v { None | Some(V::Null | V::Bool(false)) => false, Some(V::Str(s)) => !s.is_empty(), Some(V::List(l)) => !l.all.borrow().is_empty(), Some(_) => true } }

/// JSON with everything in Java's order, and its numbers as Java writes them.
fn json_of(v: &V, out: &mut String) -> Result<(), String> {
    match v {
        V::Map(m) => { out.push('{'); for (i, (k, v)) in m.pairs().iter().enumerate() { if i > 0 { out.push(',') } out.push_str(&format!("\"{}\":", quoted(&k.to_string()))); json_of(v, out)? } out.push('}') }
        V::List(l) => { out.push('['); for (i, v) in l.all.borrow().iter().enumerate() { if i > 0 { out.push(',') } json_of(v, out)? } out.push(']') }
        V::Double(n) if n.is_finite() => out.push_str(&v.to_string()),
        v => out.push_str(&v.json().map_err(|t| t.why)?.to_string()),
    }
    Ok(())
}

fn fill(parts: &[Part], around: &mut Vec<V>, escape: Escape, out: &mut String) -> Result<(), String> {
    let within = |v: V, parts: &[Part], around: &mut Vec<V>, out: &mut String| { let there = !v.is_null(); if there { around.push(v) } let done = fill(parts, around, escape, out); if there { around.pop(); } done };
    for p in parts {
        limits::step().map_err(|t| t.why)?;
        match p {
            Part::Text(t) => out.push_str(t),
            Part::Comment => {}
            Part::Value { name, raw } => if let Some(v) = find(name, around) { let s = shown(&v); if *raw { out.push_str(&s) } else { out.push_str(&escape.of(&s)) } },
            Part::Each(name, parts) => match find(name, around) {
                Some(V::List(l)) => { let all = l.all.borrow().clone(); for v in all { within(v, parts, around, out)? } }
                v => if something(v.as_ref()) { within(v.expect("it's something"), parts, around, out)? },
            },
            Part::Without(name, parts) => if !something(find(name, around).as_ref()) { fill(parts, around, escape, out)? },
            Part::Block(parts) => fill(parts, around, escape, out)?,
            Part::Json(name) => match name.as_deref().and_then(|n| find(n, around)) { None => {} Some(v @ (V::List(_) | V::Map(_))) => json_of(&v, out)?, Some(v) => out.push_str(&v.to_string()) },
            Part::Join { name, by, parts } => match name.as_deref().and_then(|n| find(n, around)) {
                Some(V::List(l)) => { let all = l.all.borrow(); if all.iter().any(V::is_null) { return Err("Function failure: a null in the list to join".into()) } out.push_str(&all.iter().map(V::to_string).collect::<Vec<_>>().join(by)) }
                _ => fill(parts, around, escape, out)?,
            },
            Part::Url(parts) => { let mut inner = String::new(); fill(parts, around, escape, &mut inner)?; out.push_str(&encoded(&inner)) }
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct Template { parts: Vec<Part>, escape: Escape }
impl Template {
    pub fn new(source: &str, escape: Escape) -> Res<Template> {
        let mut r = Reader { text: source.chars().collect(), at: 0, line: 0 };
        let marks = Marks { open: vec!['{', '{'], close: vec!['}', '}'] };
        let parts = r.parts(None, marks, true, 0).map_err(|why| match why.starts_with("Speir") {
            true => EsError::new(400, "unsupported_operation_exception", why),
            false => { let kind = if why.starts_with("Template ") { "mustache_not_found_exception" } else { "mustache_exception" }; EsError::new(400, "script_exception", why.clone()).with(json!({"script_stack": [], "script": source, "lang": "mustache", "caused_by": {"type": kind, "reason": why}})) }
        })?;
        Ok(Template { parts, escape })
    }
    pub fn fill(&self, with: V) -> Res<String> {
        let (mut out, _turn) = (String::new(), Turn::start());
        fill(&self.parts, &mut vec![with], self.escape, &mut out).map_err(|why| EsError::new(400, "general_script_exception", "Error running a template").with(json!({"caused_by": {"type": "mustache_exception", "reason": why}})))?;
        Ok(out)
    }
}

enum From { Text(String), Stored(String) }
/// A search that's to be filled in, as the body of a request has it.
pub struct Asked { from: From, params: Value, pub explain: Option<bool>, pub profile: Option<bool> }
impl Asked {
    /// `id` is the template that the path names.
    pub fn read(body: &Value, id: Option<&str>) -> Res<Asked> {
        let wrong = |why: String| EsError::new(400, "x_content_parse_exception", why);
        let o = body.as_object().ok_or_else(|| wrong(format!("[search_template] Expected START_OBJECT but was: {}", crate::error::token(body))))?;
        let not = |k: &str, v: &Value| wrong(format!("[search_template] {k} doesn't support values of type: {}", crate::error::token(v)));
        let flag = |k: &str, v: &Value| match v { Value::Bool(b) => Ok(Some(*b)), Value::String(s) if s == "true" || s == "false" => Ok(Some(s == "true")), v => Err(not(k, v)) };
        let mut a = Asked { from: From::Text(String::new()), params: json!({}), explain: None, profile: None };
        let mut from = None;
        // Of a text and an id the last one counts.
        for (k, v) in o {
            match (k.as_str(), v) {
                ("source" | "inline", Value::String(s)) => from = Some(From::Text(s.clone())),
                ("source" | "inline", Value::Object(_)) => from = Some(From::Text(v.to_string())),
                ("id", Value::String(s)) => from = Some(From::Stored(s.clone())),
                ("params", Value::Object(_)) => a.params = v.clone(),
                ("explain", v) => a.explain = flag(k, v)?,
                ("profile", v) => a.profile = flag(k, v)?,
                ("source" | "inline" | "id" | "params", v) => return Err(not(k, v)),
                _ => return Err(wrong(format!("[search_template] unknown field [{k}]"))),
            }
        }
        let missing = |why: &str| EsError::new(400, "action_request_validation_exception", format!("Validation Failed: {why}"));
        a.from = id.map(|id| From::Stored(id.into())).or(from).ok_or_else(|| missing("1: template is missing;2: template's script type is missing;"))?;
        match &a.from { From::Text(s) | From::Stored(s) if s.is_empty() => Err(missing("1: template is missing;")), _ => Ok(a) }
    }
    pub fn text(&self) -> Res<String> {
        match &self.from { From::Text(s) => Template::new(s, Escape::Json)?, From::Stored(id) => stored::find(id)?.template(id)? }.fill(V::of(&self.params, Order::Hash))
    }
    /// The search it makes, which has to be JSON.
    pub fn body(&self) -> Res<Value> {
        let b = crate::json::read(self.text()?.as_bytes()).map_err(|e| EsError::new(400, "x_content_parse_exception", format!("the template filled in isn't valid JSON: {e}")))?;
        if b.is_object() { Ok(b) } else { Err(EsError::parse(format!("Expected [START_OBJECT] but found [{}]", crate::error::token(&b)))) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn filled(t: &str) -> String {
        let with = json!({"a": 1, "s": "x \"q\"\n", "l": [1, 2, 3], "o": {"k": "v", "n": {"m": 5}, "z": null}, "none": [], "f": false, "os": [{"n": 1, "k": [1, 2]}, {"n": 2, "k": []}]});
        Template::new(t, Escape::Json).and_then(|t| t.fill(V::of(&with, Order::Hash))).unwrap_or_else(|e| e.reason)
    }
    #[test]
    fn templates_are_filled_in() {
        for (t, is) in [
            ("{{a}} {{ s }}|{{{s}}}|{{&a}}", "1 x \\\"q\\\"\\n|x \"q\"\n|1"), ("{{nope}}{{o.k}}{{o.n.m}}{{o.z}}{{l.0}}{{l.size}}{{l.9}}{{os.1.n}}", "v5132"), ("{{l}} {{o}}", "{0=1, 1=2, 2=3} {z=null, k=v, n={m=5}}"),
            ("{{#l}}{{.}},{{/l}}{{^l}}none{{/l}}", "1,2,3,"), ("{{#os}}{{n}}{{a}}{{#k}}{{.}}{{/k}}{{^k}}none{{/k}};{{/os}}", "1112;21none;"), ("{{#none}}x{{/none}}{{^none}}y{{/none}}{{#f}}x{{/f}}{{^nope}}z{{/nope}}", "yz"),
            ("{{#toJson}}l{{/toJson}}{{#toJson}}o{{/toJson}}{{#toJson}}nope{{/toJson}}", "[1,2,3]{\"z\":null,\"k\":\"v\",\"n\":{\"m\":5}}"), ("{{#join}}l{{/join}} {{#join delimiter='-'}}l{{/join delimiter='-'}} {{#join}}nope{{/join}}", "1,2,3 1-2-3 nope"),
            ("{{#url}}a b&{{a}}{{/url}}", "a+b%261"), ("{{=<% %>=}}<%a%>{{a}}", "1{{a}}"), ("a{{! no }}b", "ab"), ("{ {a} }}", "{ {a} }}"),
            ("a\n{{#a}}\n b\n{{/a}}\nc", "a\n b\nc"), ("{{#a}}", "Failed to close 'a' tag @[query-template:1]"), ("{{/a}}", "Mismatched start/end tags: null != a in query-template:1 @[query-template:1]"),
            ("\n{{a", "Improperly closed variable @[query-template:2]"), ("{{}}", "Empty mustache @[query-template:1]"), ("{{> x}}", "Cannot expand 'x' because partial templates are not supported"),
        ] { assert_eq!(filled(t), is, "{t}") }
    }
}
