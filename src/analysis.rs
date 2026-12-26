//! Text analyzers: what makes words of a text. `standard` splits on Unicode word boundaries (UAX #29) and lowercases, like
//! Lucene's.
//!
//! An analyzer changes the characters of a text (chars.rs), splits it (words.rs) and then passes the list of words through
//! its filters (filters.rs, stemmers.rs, synonyms.rs). build.rs makes one from settings, and languages.rs has the built-in
//! ones.
use crate::error::{EsError, Res};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};
use tantivy::tokenizer::{TextAnalyzer, Token, TokenStream, Tokenizer};

mod build;
mod chars;
/// Text without the HTML in it.
pub fn stripped(s: &str) -> String { chars::Filtered::new(s, &[chars::html_strip(vec![])]).text }
mod filters;
pub mod java;
mod languages;
mod light;
pub mod scripted;
pub mod sets;
mod snowball;
mod stemmers;
mod synonyms;
mod words;
use chars::{CharFilter, Filtered};
pub use words::{Word, Words};
use words::{Filter, Split};

pub fn is_letter(c: char) -> bool {
    use unicode_general_category::{GeneralCategory::*, get_general_category};
    c.is_ascii_alphabetic() || !c.is_ascii() && matches!(get_general_category(c), UppercaseLetter | LowercaseLetter | TitlecaseLetter | ModifierLetter | OtherLetter)
}

/// The steps of an analyzer. Without any, a text is one word.
struct Chain {
    chars: Vec<CharFilter>,
    split: Split,
    filters: Vec<Filter>,
    /// The steps that also apply to a part of a word.
    part_chars: Vec<CharFilter>,
    part: Vec<Filter>,
    /// Whether it can put several words in one place.
    stacks: bool,
    /// Whether words that take up several places are ways through the text.
    graph: bool,
    /// Places between the values of a list, unless the field says.
    gap: Option<usize>,
    /// Its synonyms can change, so it's only for searching.
    updateable: bool,
    sets: Vec<String>,
    /// Its words don't depend on what's after the next space.
    steady: bool,
    /// It asks a script about words.
    scripts: bool,
}
impl Default for Chain {
    fn default() -> Self { Chain { chars: vec![], split: words::whole(), filters: vec![], part_chars: vec![], part: vec![], stacks: false, graph: true, gap: None, updateable: false, sets: vec![], steady: false, scripts: false } }
}
impl Chain {
    fn words<'a>(&self, text: &'a str) -> Words<'a> { run(&self.chars, &self.split, &self.filters, text) }
}
fn run<'a>(chars: &[CharFilter], split: &Split, filters: &[Filter], text: &'a str) -> Words<'a> {
    let mut words = if chars.is_empty() { split(text) } else {
        let now = Filtered::new(text, chars);
        let found = split(&now.text);
        Words { text, next: found.next, list: found.list.into_iter().map(|w| Word { text: w.text.into_owned().into(), start: now.origin(w.start), end: now.origin(w.end).max(now.origin(w.start)), ..w }).collect() }
    };
    for f in filters { f(&mut words) }
    words
}

#[derive(Clone)]
pub struct Analyzer(Arc<Chain>);
impl Analyzer {
    pub fn words<'a>(&self, text: &'a str) -> Words<'a> { self.0.words(text) }
    /// Part of a word, such as the start of one: changed the way the analyzer changes letters, but not split or stemmed.
    pub fn letters(&self, s: &str) -> String {
        if self.0.part.is_empty() && self.0.part_chars.is_empty() { return s.to_string() }
        run(&self.0.part_chars, &words::whole(), &self.0.part, s).list.pop().map(|w| w.text.into_owned()).unwrap_or_default()
    }
    pub fn stacks(&self) -> bool { self.0.stacks }
    /// Whether it asks a script about words, which can go wrong.
    pub fn scripts(&self) -> bool { self.0.scripts }
    pub fn graph(&self) -> bool { self.0.graph }
    pub fn gap(&self) -> Option<usize> { self.0.gap }
    pub fn updateable(&self) -> bool { self.0.updateable }
    pub fn sets(&self) -> &[String] { &self.0.sets }
}

/// Between the values of a list that is indexed as one text.
const NEXT_VALUE: &str = "\u{0}\u{1D}\u{0}";
pub fn join_values(values: &[String]) -> String { values.join(NEXT_VALUE) }

/// An analyzer for storing a field. It leaves a gap between the values of a list, so that a phrase doesn't run from one
/// into the next.
#[derive(Clone)]
struct Lists { inner: Analyzer, gap: usize, lengths: Option<usize> }
struct ListStream<'a> { words: std::vec::IntoIter<Word<'a>>, base: usize, next: i32, rest: Option<std::str::Split<'a, &'static str>>, by: &'a Lists, now: Token, places: u32 }
impl Tokenizer for Lists {
    type TokenStream<'a> = ListStream<'a>;
    fn token_stream<'a>(&'a mut self, text: &'a str) -> ListStream<'a> {
        let mut rest = text.contains(NEXT_VALUE).then(|| text.split(NEXT_VALUE));
        let first = self.inner.words(match &mut rest { None => text, Some(r) => r.next().unwrap_or("") });
        ListStream { words: first.list.into_iter(), base: 0, next: first.next, rest, by: self, now: Token::default(), places: 0 }
    }
}
impl TokenStream for ListStream<'_> {
    fn advance(&mut self) -> bool {
        loop {
            if let Some(w) = self.words.next() {
                self.now.text.clear();
                self.now.text.push_str(&w.text);
                self.places += (self.places == 0 || self.base + w.place.max(0) as usize != self.now.position) as u32;
                (self.now.position, self.now.position_length, self.now.offset_from, self.now.offset_to) = (self.base + w.place.max(0) as usize, w.len.max(1) as usize, w.start, w.end);
                return true;
            }
            let Some(value) = self.rest.as_mut().and_then(|r| r.next()) else {
                if let Some(slot) = self.by.lengths { LENGTHS.with_borrow_mut(|l| { if l.len() <= slot { l.resize(slot + 1, 0) } l[slot] = self.places }) }
                return false;
            };
            // Dropped words at the end still take up room.
            self.base += self.next as usize + self.by.gap;
            let found = self.by.inner.words(value);
            (self.words, self.next) = (found.list.into_iter(), found.next);
        }
    }
    fn token(&self) -> &Token { &self.now }
    fn token_mut(&mut self) -> &mut Token { &mut self.now }
}

thread_local! {
    /// How many places the words of the last text took up in each numbered slot.
    static LENGTHS: std::cell::RefCell<Vec<u32>> = const { std::cell::RefCell::new(vec![]) };
}
/// Lucene doesn't count a word in the same place as another one for the length of a text, and Tantivy does. So a field
/// that can have those gets a second slot, right after it, with a word for each place, and its length is the one that counts.
#[derive(Clone)]
pub struct Lengths(pub usize);
pub struct LengthStream(u32, Token);
impl Tokenizer for Lengths {
    type TokenStream<'a> = LengthStream;
    fn token_stream(&mut self, _: &str) -> LengthStream { LengthStream(LENGTHS.with_borrow(|l| l.get(self.0).copied().unwrap_or(0)), Token { position: 0, text: "1".into(), ..Token::default() }) }
}
impl TokenStream for LengthStream {
    fn advance(&mut self) -> bool { let more = self.0 > 0; self.0 = self.0.saturating_sub(1); more }
    fn token(&self) -> &Token { &self.1 }
    fn token_mut(&mut self) -> &mut Token { &mut self.1 }
}

/// The analyzers an index can use: the built-in ones plus those in its `settings.analysis`. A normalizer is one that
/// changes a keyword and leaves it in one piece.
#[derive(Clone, Default)]
pub struct Analyzers { own: BTreeMap<String, Analyzer>, normalizers: BTreeMap<String, Analyzer> }

/// An array, or one thing on its own.
fn list(v: Option<&Value>) -> Vec<Value> { match v { None | Some(Value::Null) => vec![], Some(Value::Array(a)) => a.clone(), Some(Value::String(s)) => s.split(',').map(|p| p.trim().into()).collect(), Some(one) => vec![one.clone()] } }
fn number(settings: &Value, key: &str, usual: usize) -> usize { settings[key].as_u64().or_else(|| settings[key].as_str()?.parse().ok()).map_or(usual, |n| n as usize) }

impl Analyzers {
    pub fn from_settings(settings: &Value) -> Res<Self> {
        let mut out = Analyzers::default();
        let parts = &settings["analysis"];
        if parts.is_null() { return Ok(out) }
        let sections = parts.as_object().ok_or_else(|| EsError::bad("[analysis] must be an object"))?;
        for (section, body) in sections {
            if !["analyzer", "normalizer", "tokenizer", "filter", "char_filter"].contains(&section.as_str()) { return Err(EsError::unsupported(format!("[analysis.{section}]"))) }
            if let Some((name, _)) = body.as_object().into_iter().flatten().find(|(_, d)| !d.is_object()) { return Err(EsError::bad(format!("[analysis.{section}.{name}] must be an object"))) }
        }
        let factory = Self::factory(settings);
        factory.check()?;
        for (name, def) in parts["analyzer"].as_object().into_iter().flatten() {
            if name.starts_with('_') { return Err(EsError::bad(format!("analyzer name must not start with '_'. got \"{name}\""))) }
            let def = def.as_object().cloned().unwrap_or_default();
            out.own.insert(name.clone(), factory.analyzer(name, &def)?);
        }
        for (name, def) in parts["normalizer"].as_object().into_iter().flatten() {
            if def.get("tokenizer").is_some() { return Err(EsError::bad(format!("Custom normalizer [{name}] cannot configure a tokenizer"))) }
            if let Some(t) = def.get("type").filter(|t| *t != "custom") { return Err(EsError::bad(format!("Unknown normalizer type [{t}] for [{name}]"))) }
            if let Some(k) = def.as_object().into_iter().flat_map(|o| o.keys()).find(|k| !["type", "filter", "char_filter"].contains(&k.as_str())) { return Err(EsError::unsupported(format!("[{k}] in normalizer [{name}]"))) }
            out.normalizers.insert(name.clone(), factory.normalizer(name, &list(def.get("char_filter")), &list(def.get("filter")))?);
        }
        // (Rules for synonyms go through the filters before them.)
        scripted::wrong()?;
        Ok(out)
    }
    fn factory(settings: &Value) -> build::Factory<'_> { build::Factory { parts: &settings["analysis"], usual: false, ngram_diff: number(settings, "max_ngram_diff", 1), shingle_diff: number(settings, "max_shingle_diff", 3), around: Default::default() } }
    /// The analyzer that a request describes instead of naming one.
    pub fn described(settings: &Value, chars: Option<&Value>, tokenizer: Option<&Value>, filters: Option<&Value>) -> Res<Analyzer> {
        let items = |v: Option<&Value>| match v { None => vec![], Some(Value::Array(a)) => a.clone(), Some(one) => vec![one.clone()] };
        let f = build::Factory { usual: !settings.is_null(), ..Self::factory(settings) };
        let made = if tokenizer.is_none() { f.unnamed_normalizer(&items(chars), &items(filters)) } else { f.custom(&items(chars), tokenizer, &items(filters), None) };
        scripted::wrong().and(made)
    }

    /// The analyzers that read a synonym set, or without a name all that can change while an index is in use.
    pub fn changing(&self, set: Option<&str>) -> Vec<&str> { self.own.iter().filter(|(_, a)| set.map_or(a.updateable(), |s| a.sets().iter().any(|n| n == s))).map(|(name, _)| name.as_str()).collect() }
    pub fn has_normalizer(&self, name: &str) -> bool { name == "lowercase" || self.normalizers.contains_key(name) }
    pub fn normalize(&self, name: &str, s: &str) -> String {
        match self.normalizers.get(name) {
            Some(n) => n.words(s).list.pop().map(|t| t.text.into_owned()).unwrap_or_default(),
            None => s.chars().map(words::lower).collect(),
        }
    }
    /// Part of a word, such as the start of one: see `Analyzer::letters`.
    pub fn letters(&self, name: &str, s: &str) -> String { self.get(name).map_or_else(|_| s.to_string(), |a| a.letters(s)) }
    /// Whether anything is left of these texts to search for.
    pub fn any_words(&self, name: &str, texts: &[String]) -> Res<bool> {
        let analyzer = self.get(name)?;
        let any = |t: &str| !analyzer.words(t).list.is_empty();
        // The start of a long text usually says enough.
        let start = |t: &str| { let mut end = 200; while !t.is_char_boundary(end) { end -= 1 } t[..end].rfind(' ') };
        let some = if analyzer.0.scripts {
            // All of them, as a script can go wrong at any word.
            let some = texts.iter().filter(|t| any(t)).count() > 0;
            scripted::wrong()?;
            some
        } else { texts.iter().any(|t| analyzer.0.steady && t.len() > 400 && start(t).is_some_and(|n| any(&t[..n])) || any(t)) };
        Ok(some)
    }
    /// The analyzer for storing a field, which may hold a list.
    pub fn for_lists(&self, name: &str, gap: usize, lengths: Option<usize>) -> Res<TextAnalyzer> { Ok(TextAnalyzer::from(Lists { inner: self.get(name)?, gap, lengths })) }
    /// The analyzer of a text field that doesn't name one: an index can define its own [default], and another one for
    /// searching.
    pub fn usual(&self) -> &'static str { if self.own.contains_key("default") { "default" } else { "standard" } }
    pub fn usual_search(&self) -> &'static str { if self.own.contains_key("default_search") { "default_search" } else { self.usual() } }
    /// One for storing a field with. Synonyms that can change would leave old records behind.
    pub fn for_storing(&self, name: &str) -> Res<Analyzer> {
        let a = self.get(name)?;
        if a.updateable() { return Err(EsError::mapping(format!("analyzer [{name}] contains filters that are not allowed to run in index time mode: they are [updateable], so only a [search_analyzer] can have them"))) }
        Ok(a)
    }
    pub fn get(&self, name: &str) -> Res<Analyzer> {
        let name = if name == "default" { self.usual() } else { name };
        static BUILT_IN: LazyLock<std::sync::Mutex<BTreeMap<String, Analyzer>>> = LazyLock::new(Default::default);
        if let Some(a) = self.own.get(name) { return Ok(a.clone()) }
        // These are made when they're first asked for.
        let mut made = BUILT_IN.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(a) = made.get(name) { return Ok(a.clone()) }
        let def = Map::from_iter([("type".to_string(), Value::from(name))]);
        let a = Self::factory(&Value::Null).analyzer(name, &def).ok().filter(|_| name != "custom").ok_or_else(|| {
            if name == "thai" { return EsError::unsupported("the analyzer [thai]") }
            EsError::mapping(format!("analyzer [{name}] has not been configured in mappings"))
        })?;
        made.insert(name.to_string(), a.clone());
        Ok(a)
    }
}

/// The words of a text as Tantivy has them.
pub fn tokens(analyzer: &Analyzer, text: &str) -> Vec<Token> {
    analyzer.words(text).list.into_iter().map(|w| Token { offset_from: w.start, offset_to: w.end, position: w.place.max(0) as usize, position_length: w.len.max(1) as usize, text: w.text.into_owned() }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn words(name: &str, text: &str) -> Vec<String> { tokens(&Analyzers::default().get(name).unwrap(), text).into_iter().map(|t| t.text).collect() }
    #[test]
    fn standard_follows_unicode_words() {
        assert_eq!(words("standard", "The QUICK, brown-fox's 3.5\" café!"), ["the", "quick", "brown", "fox's", "3.5", "café"]);
        assert_eq!(words("standard", " -- ... # * "), Vec::<String>::new());
        assert_eq!(words("standard", "a👍b ❤️ 🇳🇴🇸🇪 #️⃣ → ©"), ["a", "👍", "b", "❤️", "🇳🇴", "🇸🇪", "#️⃣", "©"]);
        assert_eq!(words("standard", "½ cup, 5 m² İstanbul"), ["cup", "5", "m", "istanbul"]);
        assert_eq!(words("standard", &"x".repeat(300)).iter().map(String::len).collect::<Vec<_>>(), [255, 45]);
        assert_eq!(words("standard", "สวัสดี ក្រុង 東京 トウキョウ"), ["สวัสดี", "ក្រុង", "東", "京", "トウキョウ"]);
        assert_eq!(words("simple", "Red-Fox's 2nd café x²"), ["red", "fox", "s", "nd", "café", "x"]);
        assert_eq!(words("whitespace", "a\u{2003}b\u{A0}c"), ["a", "b\u{A0}c"]);
    }
    #[test]
    fn languages_stem_and_drop_stop_words() {
        assert_eq!(words("english", "The runner's running lamps"), ["runner", "run", "lamp"]);
        assert_eq!(words("french", "L'avion des chevaux"), ["avion", "cheval"]);
        assert_eq!(words("german", "Die Häuser"), ["haus"]);
        assert_eq!(words("cjk", "東京都 abc"), ["東京", "京都", "abc"]);
    }
    #[test]
    fn lists_leave_a_gap() {
        let a = Analyzers::default();
        let at = |name: &str, gap, values: &[&str]| {
            let (mut all, mut lists) = (vec![], a.for_lists(name, gap, None).unwrap());
            lists.token_stream(&join_values(&values.iter().map(|v| v.to_string()).collect::<Vec<_>>())).process(&mut |t| all.push(t.position));
            all
        };
        assert_eq!(at("standard", 100, &["red lamp", "blue"]), [0, 1, 102]);
        assert_eq!(at("keyword", 0, &["cake a", "filling b", "cake a"]), [0, 1, 2]);
        assert_eq!(at("english", 0, &["box of the", "lamp"]), [0, 3]);
        assert_eq!(at("standard", 5, &["", "a", "", "b"]), [5, 16]);
    }
    #[test]
    fn stop_words_leave_position_gaps() { assert_eq!(tokens(&Analyzers::default().get("english").unwrap(), "lamp of brass").iter().map(|t| t.position).collect::<Vec<_>>(), [0, 2]); }
    #[test]
    fn settings() {
        let make = |v: Value| Analyzers::from_settings(&json!({"analysis": v}));
        let a = make(json!({"filter": {"s": {"type": "synonym_graph", "synonyms": ["usa, united states"]}}, "char_filter": {"and": {"type": "mapping", "mappings": ["& => and"]}}, "analyzer": {"x": {"tokenizer": "standard", "char_filter": "and", "filter": ["lowercase", "s"]}}})).unwrap();
        assert_eq!(tokens(&a.get("x").unwrap(), "USA & me").iter().map(|t| (t.text.as_str(), t.position, t.position_length, t.offset_from, t.offset_to)).collect::<Vec<_>>(), [("united", 0, 1, 0, 3), ("usa", 0, 2, 0, 3), ("states", 1, 1, 0, 3), ("and", 2, 1, 4, 5), ("me", 3, 1, 6, 8)]);
        for wrong in [json!({"filter": {"x": {"type": "kstem"}}}), json!({"filter": {"x": {"type": "lowercase", "colour": 1}}}), json!({"tokenizer": {"x": {"type": "ngram", "min_gram": 1, "max_gram": 5}}}), json!({"normalizer": {"x": {"filter": ["stop"]}}}), json!({"analyzer": {"x": {"tokenizer": "standard", "filter": ["nothing"]}}})] { assert!(make(wrong.clone()).is_err(), "{wrong}") }
    }
}
