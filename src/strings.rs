//! `query_string` and `simple_query_string`: searches that people type, such as `title:lamp -red price:>10`. They read
//! the text the way Lucene's `classic` and `simple` query parsers do. Also which fields a search without any looks in.
use crate::error::{EsError, Res};
use crate::mapping::{self, FieldDef, Kind, Type};
use crate::marks::Mark;
use crate::query::*;
use serde_json::{Map, Value, json};
use std::sync::Arc;
use tantivy::query::{BooleanQuery, Occur};

/// A query that can still be taken apart: Lucene puts the words of a list beside the words around it.
enum Tree { One(Q, Vec<Mark>), Each(Vec<(Occur, Tree)>), Boost(Box<Tree>, f32) }
impl Tree {
    /// `min` is how many of the optional parts must match. At least one when nothing else has to.
    fn build(self, ctx: &Ctx, min: Option<&Value>) -> Res<Q> {
        Ok(match self {
            Tree::One(q, marks) => { ctx.put(|| marks); q }
            Tree::Boost(t, b) => { let (q, marks) = ctx.taking(|| t.build(ctx, min))?; ctx.put(|| ctx.apart(&q, marks)); boosted(q, b) }
            Tree::Each(parts) => {
                let optional = parts.iter().filter(|(o, _)| *o == Occur::Should).count();
                let required = parts.iter().any(|(o, _)| *o == Occur::Must);
                let min = min.map_or(Ok(0), |m| min_should_match(m, optional))?.max((optional > 0 && !required) as usize);
                let mut marks = vec![];
                let mut parts = parts.into_iter().map(|(o, t)| { let (q, m) = ctx.taking(|| t.build(ctx, None))?; marks.push((o, m)); Ok((o, q)) }).collect::<Res<Vec<_>>>()?;
                if min > optional { ctx.each(&none(), marks, min, 0..0); return Ok(none()) }
                // Only what must not match: that's every other record.
                if optional == 0 && !required { parts.push((Occur::Must, constant(all(), 0.0))); marks.push((Occur::Must, vec![Mark::Other(all().into())])) }
                if let [(Occur::Must | Occur::Should, _)] = parts.as_slice() { ctx.put(|| marks.remove(0).1); return Ok(parts.remove(0).1) }
                let q: Q = Box::new(BooleanQuery::with_minimum_required_clauses(parts, min));
                ctx.each(&q, marks, min, 0..0);
                q
            }
        })
    }
}

pub type Fields = Vec<(Arc<FieldDef>, f32)>;

/// What to do with a piece of text in each field.
/// `fields` is a mistake when it's to be every field and one can't be searched. That only matters once one is needed.
struct How { fields: Res<Fields>, lenient: bool, kind: String, tie: f32, opts: Opts<'static>, and: bool, fuzzy: Opts<'static>, suffix: Option<String>, quoted: Opts<'static>, slop: u64, phrase_tie: f32, analyze: bool, leading: bool, simple: bool }

impl How { fn fields(&self) -> Res<&Fields> { self.fields.as_ref().map_err(Clone::clone) } }

fn flag(o: &Opts, k: &str, default: bool) -> Res<bool> { match o.get(k) { None | Some(Value::Null) => Ok(default), Some(Value::Bool(b)) => Ok(*b), Some(Value::String(s)) if s == "true" || s == "false" => Ok(s == "true"), Some(v) => Err(EsError::parse(format!("[{k}] must be true or false, got {v}"))) } }
fn single(k: &str, v: String) -> Opts<'static> { Map::from_iter([(k.to_string(), json!(v))]) }
fn first_or(mut qs: Vec<Q>, tie: f32) -> Option<Q> { if qs.len() < 2 { qs.pop() } else { Some(best_of(qs, tie)) } }

impl Ctx<'_> {
    /// The fields a list of names and patterns stands for. The flag says that it's every field there is, in which case
    /// text that doesn't fit a field is no mistake.
    pub fn fields_of(&self, names: Option<&Value>, query: &str) -> Res<(Fields, bool)> {
        let list: Vec<&Value> = match names { None | Some(Value::Null) => vec![], Some(Value::Array(a)) => a.iter().collect(), Some(one) => vec![one] };
        let every = json!("*");
        let list = if list.is_empty() { vec![&every] } else { list };
        let (mut out, mut wide): (Fields, bool) = (vec![], false);
        for n in list {
            let n = n.as_str().ok_or_else(|| EsError::parse(format!("[{query}] fields must be strings")))?;
            let (name, boost) = match n.split_once('^') { Some((name, b)) => (name, b.parse::<f32>().ok().filter(|b| *b >= 0.0).ok_or_else(|| EsError::parse(format!("bad boost in [{n}]")))?), None => (n, 1.0) };
            wide |= name == "*";
            for f in self.pattern_fields(name, !name.contains('*'))? {
                match out.iter_mut().find(|(have, _)| have.path == f.path) { Some((_, b)) => *b *= boost, None => out.push((f, boost)) }
            }
        }
        Ok((out, wide))
    }
    /// `any`: also those that have no words.
    fn pattern_fields(&self, name: &str, any: bool) -> Res<Vec<Arc<FieldDef>>> {
        let pattern = name.contains('*');
        // The same field by another name counts once.
        let mut out: Vec<Arc<FieldDef>> = vec![];
        for (_, f) in self.mapping.matching(name) {
            if f.kind() == Kind::Completion { return Err(EsError::unsupported(format!("words from the [completion] field [{}]{}", f.path, if pattern { ", which is one of these fields; name the fields to search" } else { "" }))) }
            if f.made.is_some() && self.nested.is_some() { return Err(crate::runtime::inside_nested(&f)) }
            if (self.nested.is_none() || f.nested == self.nested) && !(pattern && (f.ty == Type::Binary || f.slot.is_none() && f.made.is_none())) && (any || !matches!(f.ty, Type::Point { .. } | Type::Shape { .. } | Type::Vector(_) | Type::Feature { .. })) && !out.iter().any(|o| o.path == f.path) { out.push(f) }
        }
        Ok(out)
    }

    /// Text in some fields, or `None` when no words are left of it.
    fn text_in(&self, h: &How, fields: &Fields, text: &str) -> Res<Option<Tree>> {
        if fields.is_empty() { return Ok(Some(Tree::One(none(), vec![]))) }
        let mut o = h.opts.clone();
        o.insert("query".into(), json!(text));
        if h.kind == "cross_fields" && fields.len() > 1 { return if self.no_text(fields, &o)? { Ok(None) } else { self.leaf(|| Ok(Some(self.cross_fields(fields, &o)?))) } }
        let mut out = vec![];
        for (f, boost) in fields {
            let is_text = matches!(f.ty, Type::Text { .. });
            if is_text && self.asks(f, &o)?.words.is_empty() { continue }
            let plain = is_text && !["phrase", "phrase_prefix", "bool_prefix"].contains(&h.kind.as_str());
            let t = if plain && fields.len() == 1 {
                let (all, many) = self.asks(f, &o)?.anywhere(false, way_phrases(&o)?)?;
                let how = crate::query::How { slop: 0, ..crate::query::How::of(&o)? };
                let mut parts = all.iter().map(|a| Ok((if h.and { Occur::Must } else { Occur::Should }, self.sure(|| self.ask(f, a, &how))?))).collect::<Res<Vec<_>>>()?;
                if many { Tree::Each(parts) } else { parts.remove(0).1 }
            } else {
                self.sure(|| lenient(match h.kind.as_str() { "phrase" => self.phrase(f, &o, false), "phrase_prefix" => self.phrase(f, &o, true), "bool_prefix" => self.bool_prefix(f, &o), _ => self.match_field(f, &o) }, h.lenient))?
            };
            out.push(if *boost == 1.0 { t } else { Tree::Boost(Box::new(t), *boost) });
        }
        if out.len() < 2 { return Ok(out.pop()) }
        self.leaf(|| Ok(Some(best_of(out.into_iter().map(|t| self.part(|| t.build(self, None))).collect::<Res<_>>()?, h.tie))))
    }
    fn leaf(&self, build: impl FnOnce() -> Res<Option<Q>>) -> Res<Option<Tree>> { let (q, marks) = self.taking(build)?; Ok(q.map(|q| { let marks = self.together(&q, marks); Tree::One(q, marks) })) }
    fn sure(&self, build: impl FnOnce() -> Res<Q>) -> Res<Tree> { let (q, marks) = self.taking(build)?; let marks = self.together(&q, marks); Ok(Tree::One(q, marks)) }
    fn no_text(&self, fields: &Fields, o: &Opts) -> Res<bool> {
        for (f, _) in fields { if !matches!(f.ty, Type::Text { .. }) || !self.asks(f, o)?.words.is_empty() { return Ok(false) } }
        Ok(true)
    }
    fn phrase_in(&self, h: &How, fields: &Fields, text: &str, slop: u64) -> Res<Option<Q>> {
        if fields.is_empty() { return Ok(Some(none())) }
        let mut o = h.quoted.clone();
        o.insert("query".into(), json!(text));
        if slop > 0 { o.insert("slop".into(), json!(slop)); }
        let mut out = vec![];
        for (f, boost) in fields {
            // `quote_field_suffix`: another field with the exact words, for what's in quotes.
            let exact = h.suffix.as_ref().and_then(|s| self.mapping.field(&format!("{}{s}", f.path)));
            let f = exact.as_ref().unwrap_or(f);
            if matches!(f.ty, Type::Text { .. }) && self.asks(f, &o)?.words.is_empty() { continue }
            out.push(boosted(self.part(|| lenient(self.phrase(f, &o, false), h.lenient))?, *boost));
        }
        Ok(first_or(out, h.phrase_tie))
    }
    /// Part of a word, as the field has its words.
    fn letters(&self, h: &How, f: &FieldDef, s: &str) -> String {
        match &f.ty { Type::Text { search_analyzer, .. } => self.mapping.analyzers.letters(h.opts.get("analyzer").and_then(Value::as_str).unwrap_or(search_analyzer), s), _ => match h.opts.get("analyzer").and_then(Value::as_str) { Some(a) => self.normal(f, &self.mapping.analyzers.letters(a, s)), None => self.normal(f, s) } }
    }
    /// The same for a start or a pattern. In [query_string], an analyzer doesn't change those of a field that isn't text.
    fn part_letters(&self, h: &How, f: &FieldDef, s: &str) -> String { if h.simple || matches!(f.ty, Type::Text { .. }) { self.letters(h, f, s) } else { self.normal(f, s) } }
    fn start_in(&self, h: &How, fields: &Fields, start: &str) -> Res<Option<Q>> {
        if fields.is_empty() { return Ok(Some(none())) }
        let mut out = vec![];
        for (f, boost) in fields {
            let q = self.taking(|| Ok(Some(if h.analyze && matches!(f.ty, Type::Text { .. }) {
                let mut o = h.opts.clone();
                o.insert("query".into(), json!(start));
                let asks = self.asks(f, &o)?;
                if asks.stacked() { return Err(EsError::unsupported("[analyze_wildcard] with several words in one place")) }
                let Some((last, rest)) = asks.words.split_last() else { return Ok(None) };
                let mut parts = rest.iter().map(|w| Ok((if h.and { Occur::Must } else { Occur::Should }, self.sure(|| self.word(f, &w.text))?))).collect::<Res<Vec<_>>>()?;
                parts.push((if h.and { Occur::Must } else { Occur::Should }, self.sure(|| self.like(f, "prefix", &last.text, false))?));
                lenient(Tree::Each(parts).build(self, None), h.lenient)?
            } else { lenient(self.like(f, "prefix", &self.part_letters(h, f, start), false), h.lenient)? })))?;
            let (Some(q), marks) = q else { continue };
            self.put(|| self.together(&q, marks));
            out.push(boosted(q, *boost));
        }
        Ok(first_or(out, h.tie))
    }
    fn fuzzy_in(&self, h: &How, fields: &Fields, word: &str, fuzziness: Option<&str>) -> Res<Option<Q>> {
        if fields.is_empty() { return Ok(Some(none())) }
        let mut o = h.fuzzy.clone();
        if let Some(f) = fuzziness { o.insert("fuzziness".into(), json!(f)); }
        let fz = Fuzzy::parse(&o)?.expect("always has a fuzziness");
        let mut out = vec![];
        for (f, boost) in fields {
            let q = self.part(|| lenient(if !matches!(f.ty, Type::Text { .. } | Type::Keyword { .. } | Type::Flattened { .. }) { Err(cant(format!("Can only use fuzzy queries on keyword and text fields - not on [{}] which is of type [{}]", f.path, f.type_name()))) }
                else if f.key.is_some() { Err(cant("[fuzzy] queries are not currently supported on keyed [flattened] fields.".into())) }
                else { self.fuzzy_word(f, &self.letters(h, f, word), &fz) }, h.lenient))?;
            out.push(boosted(q, *boost));
        }
        Ok(first_or(out, h.tie))
    }

    fn how(&self, o: &Opts, query: &str, kind: &str, fuzzy: [(&str, &str); 4]) -> Res<How> {
        if o.contains_key("default_field") && o.get("fields").is_some_and(|f| f != &json!([])) { return Err(EsError::parse(format!("[{query}] cannot use [fields] parameter in conjunction with [default_field]"))) }
        let named = o.get("fields").filter(|f| *f != &json!([])).or(o.get("default_field"));
        let (fields, every) = match self.fields_of(named, query) { Ok((f, every)) => (Ok(f), every), Err(e) if named.is_none() => (Err(e), true), Err(e) => return Err(e) };
        let mut opts = Map::new();
        for k in ["analyzer", "operator", "slop", "auto_generate_synonyms_phrase_query"] { if let Some(v) = o.get(if k == "operator" { "default_operator" } else { k }).filter(|v| !v.is_null()) { opts.insert(k.into(), v.clone()); } }
        let and = match o.get("default_operator").map(|v| v.as_str().unwrap_or_default().to_lowercase()).as_deref() { None | Some("or") => false, Some("and") => true, Some(x) => return Err(EsError::parse(format!("[default_operator] must be and/or, got [{x}]"))) };
        let mut quoted = Map::new();
        if let Some(a) = o.get("quote_analyzer").or(o.get("analyzer")).filter(|v| !v.is_null()) { quoted.insert("analyzer".into(), a.clone()); }
        let slop = o.get("phrase_slop").map_or(Ok(0), |s| s.as_u64().ok_or_else(|| EsError::parse("[phrase_slop] must be a whole number")))?;
        let mut fz = Map::from_iter([("fuzziness".to_string(), json!("AUTO"))]);
        for (from, to) in fuzzy { if let Some(v) = o.get(from) { fz.insert(to.into(), v.clone()); } }
        let tie = o.get("tie_breaker").map_or(Ok(if ["most_fields", "bool_prefix"].contains(&kind) { 1.0 } else { 0.0 }), |t| t.as_f64().map(|t| t as f32).ok_or_else(|| EsError::parse("[tie_breaker] must be a number")))?;
        let lenient = flag(o, "lenient", every)?;
        if lenient { opts.insert("lenient".into(), json!(true)); }
        Ok(How { simple: query == "simple_query_string", fields, lenient, kind: kind.into(), tie, opts, and, fuzzy: fz, suffix: o.get("quote_field_suffix").and_then(Value::as_str).map(str::to_string), quoted, slop, phrase_tie: if o.contains_key("tie_breaker") { tie } else { 0.0 }, analyze: flag(o, "analyze_wildcard", false)?, leading: flag(o, "allow_leading_wildcard", true)? })
    }

    pub fn query_string(&self, body: &Value) -> Res<Q> {
        const NAME: &str = "query_string";
        let o = object(body, NAME)?;
        check(o, NAME, &["query", "fields", "default_field", "default_operator", "analyzer", "quote_analyzer", "allow_leading_wildcard", "analyze_wildcard", "fuzziness", "fuzzy_prefix_length", "fuzzy_max_expansions", "fuzzy_transpositions", "lenient", "minimum_should_match", "phrase_slop", "quote_field_suffix", "tie_breaker", "type", "escape", "auto_generate_synonyms_phrase_query", "enable_position_increments", "max_determinized_states"])?;
        if !flag(o, "enable_position_increments", true)? { return Err(EsError::unsupported("[enable_position_increments: false]")) }
        let mut text = text(o.get("query").ok_or_else(|| EsError::parse("[query_string] must be provided with a [query]"))?, NAME)?;
        let kind = o.get("type").map_or(Ok("best_fields"), |t| t.as_str().ok_or_else(|| EsError::parse("[type] must be a string")))?;
        if !["best_fields", "most_fields", "cross_fields", "phrase", "phrase_prefix", "bool_prefix"].contains(&kind) { return Err(EsError::parse(format!("failed to parse [query_string] query type [{kind}]. unknown type."))) }
        let how = self.how(o, NAME, kind, [("fuzziness", "fuzziness"), ("fuzzy_prefix_length", "prefix_length"), ("fuzzy_max_expansions", "max_expansions"), ("fuzzy_transpositions", "fuzzy_transpositions")])?;
        if flag(o, "escape", false)? { text = text.chars().flat_map(|c| r#"\+-!():^[]"{}~*?|&/"#.contains(c).then_some('\\').into_iter().chain([c])).collect() }
        if text.trim().is_empty() { return Ok(none()) }
        let mut p = Classic { ctx: self, how: &how, text: &text, tokens: Lexer { text: &text, at: 0, state: State::Default }.all().ok_or_else(|| wrong(&text))?, at: 0 };
        let tree = p.query(None)?;
        if p.peek() != &Token::End { return Err(wrong(&text)) }
        let q = match tree { Some(t) => t.build(self, o.get("minimum_should_match"))?, None => none() };
        Ok(boosted(q, boost(o)?))
    }

    pub fn simple_query_string(&self, body: &Value) -> Res<Q> {
        const NAME: &str = "simple_query_string";
        let o = object(body, NAME)?;
        check(o, NAME, &["query", "fields", "default_operator", "analyzer", "flags", "fuzzy_prefix_length", "fuzzy_max_expansions", "fuzzy_transpositions", "lenient", "minimum_should_match", "quote_field_suffix", "analyze_wildcard", "auto_generate_synonyms_phrase_query"])?;
        let text = text(o.get("query").ok_or_else(|| EsError::parse("[simple_query_string] query text missing"))?, NAME)?;
        let how = self.how(o, NAME, "most_fields", [("", ""), ("fuzzy_prefix_length", "prefix_length"), ("fuzzy_max_expansions", "max_expansions"), ("fuzzy_transpositions", "fuzzy_transpositions")])?;
        let flags = match o.get("flags") {
            None => u32::MAX,
            Some(Value::Number(n)) => n.as_i64().unwrap_or(-1) as u32,
            Some(v) => v.as_str().unwrap_or_default().split('|').filter(|f| !f.trim().is_empty()).map(|f| Ok(match f.trim().to_uppercase().as_str() { "ALL" => u32::MAX, "NONE" => 0, "AND" => AND, "NOT" => NOT, "OR" => OR, "PREFIX" => PREFIX, "PHRASE" => PHRASE, "PRECEDENCE" => GROUP, "ESCAPE" => ESCAPE, "WHITESPACE" => SPACE, "FUZZY" => FUZZY, "NEAR" | "SLOP" => NEAR, f => return Err(EsError::bad(format!("Unknown simple_query_string flag [{f}]"))) })).try_fold(0, |a, f: Res<u32>| f.map(|f| a | f))?,
        };
        if text.trim() == "*" { return Ok(constant(all(), boost(o)?)) }
        let chars: Vec<char> = text.chars().collect();
        let tree = Simple { ctx: self, how: &how, flags }.group(&chars)?;
        // Only what isn't boosted as a whole is taken apart for this.
        let min = o.get("minimum_should_match").filter(|_| !matches!(tree, Some(Tree::Boost(..))));
        Ok(boosted(match tree { Some(t) => t.build(self, min)?, None => none() }, boost(o)?))
    }
}

fn wrong(text: &str) -> EsError { EsError::new(400, "query_shard_exception", format!("Failed to parse query [{text}]")) }

// ---- query_string ----

#[derive(Clone, Debug, PartialEq)]
enum Token {
    And, Or, Not, Plus, Minus,
    /// `+`, `-` or `!` with a space after it: a word like any other, with no letters in it.
    Bare,
    Open, Close, Colon, Star, Caret, End,
    Quoted(String), Word(String), Fuzzy(String), Prefix(String), Wildcard(String), Regexp(String), Number(String),
    /// `[` or `{`, and `]` or `}`. True for the kind that includes its end.
    RangeStart(bool), RangeEnd(bool), To, Edge(String), QuotedEdge(String),
}
#[derive(Clone, Copy, PartialEq)]
enum State { Default, Boost, Range }
struct Lexer<'t> { text: &'t str, at: usize, state: State }
fn is_blank(c: char) -> bool { matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{3000}') }
/// Whether a word can start with this character. Inside a word, `+` and `-` are letters too.
fn starts_word(c: char) -> bool { !is_blank(c) && !r#"+-!():^[]"{}~*?\/"#.contains(c) }

impl Lexer<'_> {
    /// `None` when something can't be read, such as a quote without an end.
    fn all(mut self) -> Option<Vec<Token>> {
        let mut out = vec![];
        loop { let t = self.next()?; let end = t == Token::End; out.push(t); if end { return Some(out) } }
    }
    /// How far a word goes from here, and whether it has a wildcard in it.
    fn word(&self, wildcards: bool) -> Option<(usize, usize)> {
        let (mut len, mut stars, mut chars) = (0, 0, self.text[self.at..].chars());
        while let Some(c) = chars.next() {
            if c == '\\' { let Some(n) = chars.next() else { return (len > 0).then_some((len, stars)) }; len += 1 + n.len_utf8(); continue }
            let ok = starts_word(c) || len > 0 && (c == '+' || c == '-') || wildcards && (c == '*' || c == '?');
            if !ok { break }
            if c == '*' || c == '?' { stars += 1 }
            len += c.len_utf8();
        }
        (len > 0).then_some((len, stars))
    }
    fn number(&self) -> usize {
        let s = &self.text[self.at..];
        let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
        let n = digits(s);
        if n > 0 && s[n..].starts_with('.') { let m = digits(&s[n + 1..]); if m > 0 { return n + 1 + m } }
        n
    }
    fn next(&mut self) -> Option<Token> {
        let text = self.text;
        self.at += text[self.at..].chars().take_while(|c| is_blank(*c)).map(char::len_utf8).sum::<usize>();
        let rest = &text[self.at..];
        let Some(c) = rest.chars().next() else { return (self.state != State::Boost).then_some(Token::End).or(Some(Token::End)) };
        let mut take = |n: usize| { self.at += n; rest[..n].to_string() };
        match self.state {
            State::Boost => { let n = Lexer { text, at: self.at, state: self.state }.number(); if n == 0 { return None } self.state = State::Default; self.at += n; return Some(Token::Number(rest[..n].into())) }
            State::Range => {
                if c == ']' || c == '}' { take(1); self.state = State::Default; return Some(Token::RangeEnd(c == ']')) }
                if c == '"' {
                    let mut end = None; let mut escaped = false;
                    for (i, c) in rest.char_indices().skip(1) { if c == '"' && !escaped { end = Some(i); break } escaped = c == '\\' && !escaped }
                    if let Some(end) = end.filter(|e| *e > 1) { let s = rest[1..end].to_string(); take(end + 1); return Some(Token::QuotedEdge(s)) }
                }
                let n = rest.find([' ', ']', '}']).unwrap_or(rest.len());
                let s = take(n);
                return Some(if s == "TO" { Token::To } else { Token::Edge(s) });
            }
            State::Default => {}
        }
        if let '+' | '-' | '!' = c {
            if rest[1..].chars().next().is_some_and(is_blank) { take(2.min(rest.len()).max(1)); return Some(Token::Bare) }
            take(1);
            return Some(match c { '+' => Token::Plus, '-' => Token::Minus, _ => Token::Not });
        }
        let single = match c { '(' => Some(Token::Open), ')' => Some(Token::Close), ':' => Some(Token::Colon), '^' => Some(Token::Caret), '[' | '{' => Some(Token::RangeStart(c == '[')), _ => None };
        if let Some(t) = single {
            take(1);
            match t { Token::Caret => self.state = State::Boost, Token::RangeStart(_) => self.state = State::Range, _ => {} }
            return Some(t);
        }
        if c == '"' {
            let mut escaped = false;
            for (i, c) in rest.char_indices().skip(1) { if c == '"' && !escaped { let s = rest[1..i].to_string(); take(i + 1); return Some(Token::Quoted(s)) } escaped = c == '\\' && !escaped }
            return None;
        }
        if c == '~' { take(1); let n = Lexer { text, at: self.at, state: self.state }.number(); let s = text[self.at..self.at + n].to_string(); self.at += n; return Some(Token::Fuzzy(s)) }
        if c == '/' {
            let mut escaped = false;
            for (i, c) in rest.char_indices().skip(1) { if c == '/' && !escaped { if i < 2 || rest[1..].starts_with('*') { return None } let s = rest[1..i].to_string(); take(i + 1); return Some(Token::Regexp(s)) } escaped = c == '\\' && !escaped }
            return None;
        }
        let (n, stars) = self.word(true)?;
        let plain = self.word(false).map_or(0, |w| w.0);
        self.at += n;
        let s = rest[..n].to_string();
        Some(if plain == n { match s.as_str() { "AND" | "&&" => Token::And, "OR" | "||" => Token::Or, "NOT" => Token::Not, _ => Token::Word(s) } }
            else if s == "*" { Token::Star } else if stars == 1 && plain + 1 == n && s.ends_with('*') { Token::Prefix(s[..plain].into()) } else { Token::Wildcard(s) })
    }
}

/// Take the backslashes out of `\+`, and turn `A` into its letter.
fn unescape(s: &str) -> Option<String> {
    let (mut out, mut chars) = (String::new(), s.chars());
    while let Some(c) = chars.next() {
        if c != '\\' { out.push(c); continue }
        match chars.next()? { 'u' => { let hex: String = chars.by_ref().take(4).collect(); out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok().filter(|_| hex.len() == 4)?)?) } c => out.push(c) }
    }
    Some(out)
}

#[derive(Clone, Copy, PartialEq)]
enum Join { None, And, Or }
#[derive(Clone, Copy, PartialEq)]
enum Sign { None, Plus, Minus }

struct Classic<'a, 'c> { ctx: &'a Ctx<'c>, how: &'a How, text: &'a str, tokens: Vec<Token>, at: usize }
impl Classic<'_, '_> {
    fn peek(&self) -> &Token { &self.tokens[self.at] }
    fn after(&self) -> &Token { self.tokens.get(self.at + 1).unwrap_or(&Token::End) }
    fn take(&mut self) -> Token { let t = self.tokens[self.at].clone(); if t != Token::End { self.at += 1 } t }
    fn wrong<T>(&self) -> Res<T> { Err(wrong(self.text)) }
    fn plain(&self, s: &str) -> Res<String> { unescape(s).ok_or_else(|| wrong(self.text)) }
    fn occur(&self) -> Occur { if self.how.and { Occur::Must } else { Occur::Should } }

    fn query(&mut self, field: Option<&str>) -> Res<Option<Tree>> {
        let mut parts: Vec<(Occur, Tree)> = vec![];
        // Whether what came first stands for the whole when nothing else turns out to have words in it.
        let (mut any, mut alone) = (false, false);
        loop {
            if any && matches!(self.peek(), Token::End | Token::Close) { break }
            // Words beside each other are read as one text.
            if let (Token::Word(_), Token::Word(_)) = (self.peek(), self.after()) && self.can_follow(self.at + 2) {
                let Token::Word(w) = self.take() else { unreachable!("just looked") };
                let mut text = self.plain(&w)?;
                while let Token::Word(w) = self.peek() && self.can_follow(self.at + 1) { text.push(' '); text.push_str(&self.plain(w)?); self.at += 1; }
                match self.field_text(field, &text)? {
                    Some(Tree::Each(words)) => parts.extend(words),
                    Some(t) => { alone |= !any; parts.push((self.occur(), t)) }
                    None => {}
                }
                any = true;
                continue;
            }
            let join = if !any { Join::None } else { match self.peek() { Token::And => { self.at += 1; Join::And } Token::Or => { self.at += 1; Join::Or } _ => Join::None } };
            let sign = match self.peek() { Token::Plus => { self.at += 1; Sign::Plus } Token::Minus | Token::Not => { self.at += 1; Sign::Minus } _ => Sign::None };
            let q = self.clause(field)?;
            // [AND] also makes what's before it required, and with [default_operator: and], [OR] makes it optional.
            if let Some((o, _)) = parts.last_mut().filter(|(o, _)| *o != Occur::MustNot) { match join { Join::And => *o = Occur::Must, Join::Or if self.how.and => *o = Occur::Should, _ => {} } }
            let occur = match sign { Sign::Minus => Occur::MustNot, Sign::Plus => Occur::Must, Sign::None => if self.how.and && join != Join::Or || join == Join::And { Occur::Must } else { Occur::Should } };
            if let Some(q) = q { alone |= !any && sign == Sign::None; parts.push((occur, q)) }
            any = true;
        }
        if alone && parts.len() == 1 { return Ok(parts.pop().map(|p| p.1)) }
        Ok((!parts.is_empty()).then_some(Tree::Each(parts)))
    }
    /// Whether the word before this can be read together with its neighbours.
    fn can_follow(&self, at: usize) -> bool { !matches!(self.tokens.get(at), Some(Token::Colon | Token::Star | Token::Fuzzy(_) | Token::Caret | Token::And | Token::Or)) }

    fn clause(&mut self, field: Option<&str>) -> Res<Option<Tree>> {
        let mut own = None;
        if *self.after() == Token::Colon {
            match self.peek() { Token::Word(w) => own = Some(self.plain(w)?), Token::Star => own = Some("*".into()), _ => {} }
            if own.is_some() { self.at += 2 }
        }
        let field = own.as_deref().or(field);
        if *self.peek() != Token::Open { return self.term(field) }
        self.at += 1;
        let q = self.query(field)?;
        if self.take() != Token::Close { return self.wrong() }
        self.boosted(q)
    }
    fn boosted(&mut self, q: Option<Tree>) -> Res<Option<Tree>> {
        if *self.peek() != Token::Caret { return Ok(q) }
        self.at += 1;
        let Token::Number(n) = self.take() else { return self.wrong() };
        let b: f32 = n.parse().map_err(|_| wrong(self.text))?;
        Ok(q.map(|q| if b == 1.0 { q } else { Tree::Boost(Box::new(q), b) }))
    }

    fn term(&mut self, field: Option<&str>) -> Res<Option<Tree>> {
        let token = self.take();
        let fuzzy = |p: &mut Self| if let Token::Fuzzy(n) = p.peek().clone() { p.at += 1; Some(n) } else { None };
        match token {
            Token::RangeStart(from_in) => {
                let edge = |p: &mut Self| -> Res<Option<String>> { match p.take() { Token::Edge(s) if s == "*" => Ok(None), Token::Edge(s) => p.plain(&s).map(Some), Token::QuotedEdge(s) => p.plain(&s).map(Some), Token::To => Ok(Some("TO".into())), _ => p.wrong() } };
                let from = edge(self)?;
                if *self.peek() == Token::To { self.at += 1 }
                let to = edge(self)?;
                let Token::RangeEnd(to_in) = self.take() else { return self.wrong() };
                let q = self.ctx.leaf(|| self.range(field, from.map(|v| (v, from_in)), to.map(|v| (v, to_in))))?;
                self.boosted(q)
            }
            Token::Quoted(s) => {
                let near = fuzzy(self);
                let slop = near.and_then(|n| n.parse::<f32>().ok()).map_or(self.how.slop, |n| n as u64);
                let text = self.plain(&s)?;
                let q = self.ctx.leaf(|| Ok(match self.whole(field, &text)? { Some(q) => Some(q), None => match self.fields(field)? { Some(f) => self.ctx.phrase_in(self.how, &f, &text, slop)?, None => Some(none()) } }))?;
                self.boosted(q)
            }
            Token::Word(_) | Token::Star | Token::Prefix(_) | Token::Wildcard(_) | Token::Regexp(_) | Token::Number(_) | Token::Bare => {
                let mut near = fuzzy(self);
                let mut boost = None;
                if *self.peek() == Token::Caret { self.at += 1; let Token::Number(n) = self.take() else { return self.wrong() }; boost = Some(n); near = near.or_else(|| fuzzy(self)); }
                let q = match token {
                    Token::Star => self.ctx.leaf(|| self.wildcard(field, "*"))?,
                    Token::Wildcard(s) => self.ctx.leaf(|| self.wildcard(field, &s))?,
                    Token::Prefix(s) => { let s = self.plain(&s)?; self.ctx.leaf(|| self.each(field, |c, h, f| c.start_in(h, f, &s)))? }
                    Token::Regexp(s) => self.ctx.leaf(|| self.each(field, |c, h, fields| {
                        let mut out = vec![];
                        c.short(&s, "regex", "[query_string]")?;
                        for (f, b) in fields {
                            let s = match h.opts.get("analyzer").and_then(Value::as_str) { Some(a) => c.mapping.analyzers.letters(a, &s), None => c.normal(f, &s) };
                            out.push(boosted(c.part(|| lenient(c.like(f, "regexp", &s, false), h.lenient))?, *b))
                        }
                        Ok(first_or(out, h.tie))
                    }))?,
                    Token::Word(s) | Token::Number(s) => { let s = self.plain(&s)?; match &near { Some(n) => self.ctx.leaf(|| self.each(field, |c, h, f| c.fuzzy_in(h, f, &s, Some(n.as_str()).filter(|n| !n.is_empty()))))?, None => self.field_text(field, &s)? } }
                    // One of these alone has no words in it.
                    _ => self.field_text(field, "-")?,
                };
                let Some(b) = boost else { return Ok(q) };
                let b: f32 = b.parse().map_err(|_| wrong(self.text))?;
                Ok(q.map(|q| if b == 1.0 { q } else { Tree::Boost(Box::new(q), b) }))
            }
            _ => self.wrong(),
        }
    }

    /// The fields to look in, or `None` when there's no such field.
    fn fields(&self, field: Option<&str>) -> Res<Option<Fields>> {
        let Some(name) = field else { return Ok(Some(self.how.fields()?.clone()).filter(|f| !f.is_empty())) };
        Ok(Some(self.ctx.pattern_fields(name, false)?.into_iter().map(|f| (f, 1.0)).collect::<Fields>()).filter(|f| !f.is_empty()))
    }
    fn each(&self, field: Option<&str>, build: impl Fn(&Ctx, &How, &Fields) -> Res<Option<Q>>) -> Res<Option<Q>> {
        if let Some(name) = field.filter(|n| mapping::METADATA.contains(n) && self.ctx.mapping.field(n).is_none()) { return Err(EsError::unsupported(format!("this kind of search on [{name}]"))) }
        match self.fields(field)? { Some(f) => build(self.ctx, self.how, &f), None => Ok(Some(none())) }
    }
    /// Fields that aren't in the record: `_exists_:name`, and its id and index.
    fn whole(&self, field: Option<&str>, text: &str) -> Res<Option<Q>> {
        match field { Some("_exists_") => self.ctx.exists(text).map(|q| Some(constant(q, 1.0))), Some(name) if name.starts_with('_') => self.ctx.metadata("term", &json!({name: text})), _ => Ok(None) }
    }
    fn field_text(&self, field: Option<&str>, text: &str) -> Res<Option<Tree>> {
        if let Some(t) = self.ctx.leaf(|| self.whole(field, text))? { return Ok(Some(t)) }
        // `age:>=10`
        for (sign, up, open) in [(">=", true, false), (">", true, true), ("<=", false, false), ("<", false, true)] {
            let Some(v) = text.strip_prefix(sign).filter(|v| !v.is_empty()) else { continue };
            let edge = Some((v.to_string(), !open));
            return self.ctx.leaf(|| if up { self.range(field, edge, None) } else { self.range(field, None, edge) });
        }
        match self.fields(field)? { Some(f) => self.ctx.text_in(self.how, &f, text), None => Ok(Some(Tree::One(none(), vec![]))) }
    }
    fn range(&self, field: Option<&str>, from: Option<(String, bool)>, to: Option<(String, bool)>) -> Res<Option<Q>> {
        self.each(field, |c, h, fields| {
            let mut out = vec![];
            for (f, b) in fields {
                let mut o = Map::new();
                for (edge, open, closed) in [(&from, "gt", "gte"), (&to, "lt", "lte")] { if let Some((v, included)) = edge { o.extend(single(if *included { closed } else { open }, c.letters(h, f, v))) } }
                out.push(boosted(c.part(|| lenient(c.between(f, &o), h.lenient))?, *b));
            }
            Ok(first_or(out, h.tie))
        })
    }
    fn wildcard(&self, field: Option<&str>, pattern: &str) -> Res<Option<Q>> {
        if pattern == "*" {
            return Ok(Some(constant(match field {
                Some("*") => all(),
                Some(f) => self.ctx.exists(f)?,
                None if self.how.fields()?.len() == 1 => self.ctx.exists(&self.how.fields()?[0].0.path)?,
                None => all(),
            }, 1.0)));
        }
        if !self.how.leading && pattern.starts_with(['*', '?']) { return self.wrong() }
        self.each(field, |c, h, fields| {
            let mut out = vec![];
            for (f, b) in fields {
                // Only the letters between the wildcards are changed.
                let (mut done, mut part, mut chars) = (String::new(), String::new(), pattern.chars());
                let flush = |part: &mut String, done: &mut String| { if !part.is_empty() { done.push_str(&c.part_letters(h, f, part)); part.clear() } };
                while let Some(ch) = chars.next() {
                    match ch { '*' | '?' => { flush(&mut part, &mut done); done.push(ch) } '\\' => { flush(&mut part, &mut done); done.push(ch); done.extend(chars.next()) } ch => part.push(ch) }
                }
                flush(&mut part, &mut done);
                out.push(boosted(c.part(|| lenient(c.like(f, "wildcard", &done, false), h.lenient))?, *b));
            }
            Ok(first_or(out, h.tie))
        })
    }
}

// ---- simple_query_string ----

const AND: u32 = 1;
const NOT: u32 = 1 << 1;
const OR: u32 = 1 << 2;
const PREFIX: u32 = 1 << 3;
const PHRASE: u32 = 1 << 4;
const GROUP: u32 = 1 << 5;
const ESCAPE: u32 = 1 << 6;
const SPACE: u32 = 1 << 7;
const FUZZY: u32 = 1 << 8;
const NEAR: u32 = 1 << 9;

/// Never fails: what makes no sense is read as text, or left out.
struct Simple<'a, 'c> { ctx: &'a Ctx<'c>, how: &'a How, flags: u32 }
#[derive(Default)]
struct Reading { at: usize, top: Option<Tree>, now: Option<Occur>, before: Option<Occur>, nots: u32 }
impl Simple<'_, '_> {
    fn on(&self, flag: u32) -> bool { self.flags & flag != 0 }
    fn ends_word(&self, c: char) -> bool { match c { '"' => self.on(PHRASE), '|' => self.on(OR), '+' => self.on(AND), '(' | ')' => self.on(GROUP), ' ' | '\t' | '\n' | '\r' => self.on(SPACE), _ => false } }

    fn group(&self, t: &[char]) -> Res<Option<Tree>> {
        let mut r = Reading::default();
        while r.at < t.len() {
            match t[r.at] {
                '(' if self.on(GROUP) => self.inner(t, &mut r)?,
                ')' if self.on(GROUP) => r.at += 1,
                '"' if self.on(PHRASE) => self.phrase(t, &mut r)?,
                '+' if self.on(AND) => { if r.now.is_none() && r.top.is_some() { r.now = Some(Occur::Must) } r.at += 1 }
                '|' if self.on(OR) => { if r.now.is_none() && r.top.is_some() { r.now = Some(Occur::Should) } r.at += 1 }
                '-' if self.on(NOT) => { r.nots += 1; r.at += 1; continue }
                ' ' | '\t' | '\n' | '\r' if self.on(SPACE) => r.at += 1,
                _ => self.word(t, &mut r)?,
            }
            r.nots = 0;
        }
        Ok(r.top)
    }

    fn inner(&self, t: &[char], r: &mut Reading) -> Res<()> {
        r.at += 1;
        let (start, mut depth, mut escaped) = (r.at, 1, false);
        while r.at < t.len() {
            if !escaped {
                match t[r.at] { '\\' if self.on(ESCAPE) => { escaped = true; r.at += 1; continue } '(' => depth += 1, ')' => { depth -= 1; if depth == 0 { break } } _ => {} }
            }
            escaped = false;
            r.at += 1;
        }
        if r.at >= t.len() { r.at = start; return Ok(()) }
        if r.at == start { r.now = None; r.at += 1; return Ok(()) }
        let q = self.group(&t[start..r.at])?;
        self.add(r, q);
        r.at += 1;
        Ok(())
    }
    fn phrase(&self, t: &[char], r: &mut Reading) -> Res<()> {
        r.at += 1;
        let (start, mut text, mut escaped, mut slop) = (r.at, String::new(), false, false);
        while r.at < t.len() {
            if !escaped {
                if t[r.at] == '\\' && self.on(ESCAPE) { escaped = true; r.at += 1; continue }
                if t[r.at] == '"' {
                    if t.get(r.at + 1) == Some(&'~') && self.on(NEAR) { r.at += 1; slop = r.at + 1 < t.len() }
                    break;
                }
            }
            escaped = false;
            text.push(t[r.at]);
            r.at += 1;
        }
        if r.at >= t.len() { r.at = start; return Ok(()) }
        if r.at == start { r.now = None; r.at += 1; return Ok(()) }
        let slop = if slop { self.distance(t, r) } else { 0 };
        let q = self.ctx.leaf(|| self.ctx.phrase_in(self.how, self.how.fields()?, &text, slop))?;
        self.add(r, q);
        r.at += 1;
        Ok(())
    }
    fn word(&self, t: &[char], r: &mut Reading) -> Res<()> {
        let (mut text, mut escaped, mut prefix, mut fuzzy) = (String::new(), false, false, false);
        while r.at < t.len() {
            if !escaped {
                if t[r.at] == '\\' && self.on(ESCAPE) { escaped = true; prefix = false; r.at += 1; continue }
                if self.ends_word(t[r.at]) { break }
                if !text.is_empty() && t[r.at] == '~' && self.on(FUZZY) { fuzzy = true; break }
                prefix = !text.is_empty() && t[r.at] == '*' && self.on(PREFIX);
            }
            escaped = false;
            text.push(t[r.at]);
            r.at += 1;
        }
        if text.is_empty() { return Ok(()) }
        let (c, h) = (self.ctx, self.how);
        let edits = if fuzzy { self.distance(t, r).min(2) } else { 0 };
        let q = if edits > 0 { c.leaf(|| c.fuzzy_in(h, h.fields()?, &text, Some(&edits.to_string())))? }
            else if prefix && !fuzzy { text.pop(); c.leaf(|| c.start_in(h, h.fields()?, &text))? }
            else { c.text_in(h, h.fields()?, &text)? };
        self.add(r, q);
        Ok(())
    }
    /// The number after `~`: 2 when there is none, and 0 when it isn't a number.
    fn distance(&self, t: &[char], r: &mut Reading) -> u64 {
        if t.get(r.at) != Some(&'~') { return 0 }
        let mut n = String::new();
        loop { r.at += 1; match t.get(r.at) { Some(c) if !self.ends_word(*c) => n.push(*c), _ => break } }
        if n.is_empty() { 2 } else { n.parse::<i64>().unwrap_or(0).max(0) as u64 }
    }
    /// Join to what's there. A change from `+` to `|` or back puts everything so far on one side.
    fn add(&self, r: &mut Reading, q: Option<Tree>) {
        let Some(mut q) = q else { return };
        if r.nots % 2 == 1 { q = Tree::Each(vec![(Occur::MustNot, q), (Occur::Should, Tree::One(constant(all(), 1.0), vec![Mark::Other(all().into())]))]) }
        r.top = Some(match r.top.take() {
            None => q,
            Some(top) => {
                let now = r.now.unwrap_or(if self.how.and { Occur::Must } else { Occur::Should });
                let mut parts = match top { Tree::Each(p) if r.before == Some(now) => p, top => vec![(now, top)] };
                parts.push((now, q));
                r.before = Some(now);
                Tree::Each(parts)
            }
        });
        r.now = None;
    }
}
