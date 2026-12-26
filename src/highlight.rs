//! `highlight`: the parts of a record's text that a query found, the way Elasticsearch's `unified` highlighter picks them.
//! The text is analyzed again for each hit. How it's cut into fragments, and how those are ranked, follows Lucene's
//! UnifiedHighlighter and Elasticsearch 7.10's break scanner (both Apache 2.0).
use crate::analysis::tokens;
use crate::breaks::Breaks;
use crate::error::{EsError, Res};
use crate::intervals::Rule;
use crate::mapping::{FieldDef, Mapping, Type};
use crate::marks::{Find, Mark};
use crate::query::{Ctx, object, text};
use crate::nested::Objects;
use crate::runtime::Making;
use crate::search::scores;
use levenshtein_automata::{DFA, Distance, LevenshteinAutomatonBuilder};
use serde_json::{Map, Value, json};
use std::cell::OnceCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::{Bound, RangeBounds};
use std::sync::Arc;
use tantivy::query::{Occur, Query};
use tantivy::{DocAddress, Searcher};
use tantivy_fst::{Automaton, Regex};

#[derive(Clone, Debug)]
struct How { size: usize, most: usize, before: String, after: String, by_score: bool, same_field: bool, no_match: usize, by_word: bool, html: bool, limit: Option<usize> }
struct Asked { pattern: String, how: How, marks: usize }
pub struct Highlight { asked: Vec<Asked>, marks: Vec<Vec<Mark>> }

fn whole(v: &Value, k: &str) -> Res<i64> { v.as_i64().or_else(|| v.as_str()?.parse().ok()).ok_or_else(|| EsError::parse(format!("[highlight] failed to parse field [{k}]"))) }

impl How {
    /// Take what's in here, on top of what was said for every field.
    fn read(mut self, o: &Map<String, Value>, of_field: bool) -> Res<Self> {
        let what = if of_field { "highlight_field" } else { "highlight" };
        let yes = |v: &Value, k: &str| v.as_bool().or_else(|| v.as_str()?.parse().ok()).ok_or_else(|| EsError::parse(format!("[{what}] failed to parse field [{k}]")));
        let tags = |k: &str| -> Res<Option<String>> {
            Ok(match o.get(k) { None => None, Some(Value::String(s)) => Some(s.clone()), Some(Value::Array(a)) => Some(a.first().and_then(Value::as_str).ok_or_else(|| EsError::parse("pre_tags or post_tags must not be empty"))?.into()), Some(_) => return Err(EsError::parse(format!("[{what}] failed to parse field [{k}]"))) })
        };
        if o.get("tags_schema").is_some_and(|t| t == "styled") { (self.before, self.after) = ("<em class=\"hlt1\">".into(), "</em>".into()) }
        else if let Some(t) = o.get("tags_schema").filter(|t| *t != "default") { return Err(EsError::bad(format!("Unknown tag schema [{}]", t.as_str().unwrap_or_default()))) }
        if o.contains_key("pre_tags") && !o.contains_key("post_tags") { return Err(EsError::parse("pre_tags are set but post_tags are not set")) }
        if let Some(t) = tags("pre_tags")? { self.before = t }
        if let Some(t) = tags("post_tags")? { self.after = t }
        for (k, v) in o {
            match k.as_str() {
                "pre_tags" | "post_tags" | "fields" | "highlight_query" => {}
                "tags_schema" | "encoder" if of_field => return Err(EsError::parse(format!("[{what}] unknown field [{k}]"))),
                "tags_schema" => {}
                "encoder" => self.html = match v.as_str() { Some("html") => true, Some("default") => false, _ => return Err(EsError::bad(format!("Unknown encoder [{v}]"))) },
                "fragment_size" => self.size = whole(v, k)?.max(0) as usize,
                "number_of_fragments" => self.most = usize::try_from(whole(v, k)?).map_err(|_| EsError::bad("[number_of_fragments] must not be negative"))?,
                "no_match_size" => self.no_match = whole(v, k)?.max(0) as usize,
                "max_analyzed_offset" => self.limit = match whole(v, k)? { -1 => Some(usize::MAX), n if n > 0 => Some(n as usize), _ => return Err(EsError::bad("[max_analyzed_offset] must be a positive integer, or -1")) },
                "order" => self.by_score = text(v, what)?.eq_ignore_ascii_case("score"),
                "require_field_match" => self.same_field = yes(v, k)?,
                "boundary_scanner" => self.by_word = match text(v, what)?.to_lowercase().as_str() { "word" => true, "sentence" => false, "chars" => return Err(EsError::bad("Invalid boundary scanner type: chars")), other => return Err(EsError::bad(format!("[{what}] failed to parse field [boundary_scanner]: there is no [{other}]"))) },
                "boundary_scanner_locale" => if text(v, what)?.to_lowercase().starts_with("th") { return Err(EsError::unsupported("Thai as the [boundary_scanner_locale]")) },
                "type" => match text(v, what)?.as_str() { "unified" => {} t @ ("plain" | "fvh") => return Err(EsError::unsupported(format!("the [{t}] highlighter; it has the default one, [unified]"))), t => return Err(EsError::bad(format!("unknown highlighter type [{t}]"))) },
                "matched_fields" if of_field => return Err(EsError::unsupported("[matched_fields] in [highlight]")),
                "highlight_filter" => { yes(v, k)?; }
                // These are for the other highlighters.
                "boundary_max_scan" | "boundary_chars" | "fragmenter" | "phrase_limit" | "options" => {}
                "fragment_offset" if of_field => {}
                _ => return Err(EsError::parse(format!("[{what}] unknown field [{k}]"))),
            }
        }
        Ok(self)
    }
}

impl Highlight {
    /// `found` is what the query of the search looks for.
    pub fn parse(v: &Value, ctx: &Ctx, found: Vec<Mark>) -> Res<Self> {
        let o = object(v, "highlight")?;
        let mut marks = vec![found];
        let own = |o: &Map<String, Value>, marks: &mut Vec<Vec<Mark>>| -> Res<Option<usize>> {
            let Some(q) = o.get("highlight_query") else { return Ok(None) };
            ctx.marks.replace(Some(vec![]));
            let q = ctx.query(q);
            let found = ctx.marks.take().unwrap_or_default();
            q.map_err(crate::query::bare)?;
            marks.push(found);
            Ok(Some(marks.len() - 1))
        };
        let base = How { size: 100, most: 5, before: "<em>".into(), after: "</em>".into(), by_score: false, same_field: true, no_match: 0, by_word: false, html: false, limit: None }.read(o, false)?;
        let common = own(o, &mut marks)?.unwrap_or(0);
        let mapping = ctx.mapping;
        let one = |(k, v): (&String, &Value), marks: &mut Vec<Vec<Mark>>| -> Res<Asked> {
            let o = v.as_object().ok_or_else(|| EsError::parse(format!("[fields] failed to parse field [{k}]")))?;
            Ok(Asked { pattern: k.clone(), how: base.clone().read(o, true)?, marks: own(o, marks)?.unwrap_or(common) })
        };
        let mut asked = vec![];
        match o.get("fields") {
            None => {}
            Some(Value::Object(f)) => for kv in f { asked.push(one(kv, &mut marks)?) },
            Some(Value::Array(a)) if a.iter().all(|f| f.as_object().is_some_and(|f| f.len() == 1)) => for kv in a.iter().filter_map(Value::as_object).flatten() { asked.push(one(kv, &mut marks)?) },
            Some(_) => return Err(EsError::parse("[fields] can be a single object with any number of fields or an array where each entry is an object with a single field")),
        }
        // Elasticsearch then goes by the options of whichever comes first.
        let mut seen: HashMap<String, (&str, String)> = HashMap::new();
        for a in &asked {
            for (name, f) in mapping.matching(&a.pattern) {
                let most = mapping.limit("highlight.max_number_of_fragments");
                if a.how.most > most { return Err(EsError::bad(format!("The number of fragments requested for highlighting field [{name}] is [{}] but the maximum allowed is [{most}]. This maximum can be set by changing the [index.highlight.max_number_of_fragments] index level setting.", a.how.most))) }
                let how = format!("{:?} {}", a.how, a.marks);
                match seen.get(&f.path) { Some((other, h)) if *h != how => return Err(EsError::unsupported(format!("different [highlight] options for [{other}] and [{name}], which are the same field"))), Some(_) => {} None => { seen.insert(f.path.clone(), (&a.pattern, how)); } }
            }
        }
        Ok(Highlight { asked, marks })
    }

    pub fn on<'m>(&'m self, searcher: &'m Searcher, at: &'m [DocAddress]) -> Res<Ready<'m>> { self.on_objects(searcher, at, &[], None) }
    /// The same for objects of a nested field, given their numbers in those records and the column that says how many there are.
    pub fn on_objects<'m>(&'m self, searcher: &'m Searcher, at: &'m [DocAddress], objects: &'m [u64], count: Option<&'m str>) -> Res<Ready<'m>> {
        Ok(Ready { objects, count, asked: &self.asked, marks: self.marks.iter().map(|m| nodes(m)).collect::<Res<_>>()?, searcher, at })
    }
}

/// A mark, ready to be looked for. Parts of a query that are there twice count once, except word by word.
enum Node<'m> { In(Leaf<'m>), Other(Whole<'m>), There(&'m str, Whole<'m>), Part(Whole<'m>, Vec<Node<'m>>), Under(Whole<'m>, Vec<Node<'m>>), Each(Whole<'m>, Vec<Piece<'m>>, usize), Nested(Vec<Node<'m>>) }
struct Piece<'m> { occur: Occur, inner: Vec<Node<'m>>, of: Option<Whole<'m>>, filter: bool, again: bool }
/// A query on the record as it is, only looked at when it matters.
struct Whole<'m>(&'m dyn Query, OnceCell<Vec<bool>>);
/// `only` is set when Lucene takes a pattern for a plain word. It loses sight of the `loose` ones next to a phrase.
struct Leaf<'m> { field: &'m str, key: String, test: Test<'m>, only: Option<&'m str>, loose: bool }
enum Test<'m> { Words(HashSet<&'m str>), Like(Regex), Near(DFA, String), Between(&'m Bound<String>, &'m Bound<String>), Phrase(&'m [(usize, Vec<String>)], i64, Option<usize>), Rule(&'m Rule) }

/// Lucene takes alternatives inside of alternatives apart, and a query that's all there is in a [bool] out of it.
/// With the query they were in when that's not known, for fields that aren't being shown.
fn alternatives(m: &Mark, filter: bool) -> Option<Vec<Alternative<'_>>> {
    let Mark::Each { q, parts, min, filter: f, .. } = m else { return None };
    let single = parts.len() == 1 && parts[0].0 == Occur::Must && *min == 0;
    if *f && !filter || *min > 1 || !single && parts.iter().any(|(o, _)| *o != Occur::Should) { return None }
    Some(parts.iter().flat_map(|(_, m)| match m.as_slice() { [one] => alternatives(one, filter), _ => None }.unwrap_or_else(|| vec![(m, lost(m, q))])).collect())
}
fn lost<'a>(m: &[Mark], q: &'a Arc<dyn Query>) -> Option<&'a Arc<dyn Query>> { matches!(m, [Mark::In(..)]).then_some(q) }
type Alternative<'a> = (&'a [Mark], Option<&'a Arc<dyn Query>>);
/// The same for what's required inside of what's required. The last of each says that it's a filter.
fn required(m: &Mark, is_filter: bool) -> Option<Vec<(Occur, Alternative<'_>, bool)>> {
    let Mark::Each { q, parts, min, filters, .. } = m else { return None };
    let alone = parts.len() == 1 && parts[0].0 == Occur::Should && *min < 2;
    if !alone && (*min > 0 || parts.iter().any(|(o, _)| *o == Occur::Should) || parts.iter().all(|(o, _)| *o == Occur::MustNot)) { return None }
    Some(parts.iter().enumerate().flat_map(|(i, (o, m))| {
        if *o == Occur::MustNot { return vec![(*o, (m.as_slice(), None), false)] }
        let is_filter = is_filter || filters.contains(&i);
        match m.as_slice() { [one] => required(one, is_filter), _ => None }.unwrap_or_else(|| vec![(Occur::Must, (m, lost(m, q)), is_filter)])
    }).collect())
}
/// The parts of a [bool] the way Lucene simplifies them, with whether the same one came before. And how many of the
/// optional ones have to match: `usize::MAX` when they aren't looked for.
fn pieces(m: &Mark) -> (Vec<(Occur, Alternative<'_>, bool, bool)>, usize) {
    let Mark::Each { parts, min, filter, filters, .. } = m else { return (vec![], 0) };
    let mut min = *min;
    let same = |a: &[Mark], b: &[Mark]| !a.is_empty() && a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.same(b));
    let mut kept: Vec<(Occur, Alternative, bool)> = parts.iter().enumerate().flat_map(|(i, (o, m))| {
        let is_filter = *filter || filters.contains(&i);
        match m.as_slice() { [one] if *o == Occur::Must => required(one, is_filter), _ => None }.unwrap_or_else(|| vec![(*o, (m, None), is_filter && *o == Occur::Must)])
    }).collect();
    // When all of the optional parts have to match, they aren't optional.
    let optional = kept.iter().filter(|p| p.0 == Occur::Should).count();
    if min > 0 && min == optional { min = 0; for p in &mut kept { if p.0 == Occur::Should { p.0 = Occur::Must } } }
    // One that's a filter as well is there in any case.
    for i in 0..kept.len() { if kept[i].0 == Occur::Should && kept.iter().any(|(_, m, is_filter)| *is_filter && same(m.0, kept[i].1.0)) { kept[i].0 = Occur::Must; min = min.saturating_sub(1) } }
    // What's optional is dropped from a filter that has something else to go by.
    let drop = *filter && min == 0 && kept.iter().any(|p| p.0 == Occur::Must);
    let flat: Vec<(Occur, Alternative, bool)> = kept.into_iter().flat_map(|(o, m, f)| match m.0 { [one] if o == Occur::Should && min < 2 => alternatives(one, *filter), _ => None }.unwrap_or_else(|| vec![m]).into_iter().map(move |m| (o, m, f))).collect();
    let again = |i: usize| { let (o, (m, _), _) = flat[i]; (o == Occur::Must || o == Occur::Should && min < 2) && flat[..i].iter().any(|(p, (n, _), _)| *p == o && same(n, m)) };
    (flat.iter().enumerate().map(|(i, (o, m, f))| (*o, *m, *f, again(i))).collect(), if drop { usize::MAX } else { min })
}

fn nodes(marks: &[Mark]) -> Res<Vec<Node<'_>>> {
    fn whole(q: &Arc<dyn Query>) -> Whole<'_> { Whole(&**q, OnceCell::new()) }
    marks.iter().map(|m| Ok(match m {
        Mark::Other(q) => Node::Other(whole(q)),
        Mark::There(field, q) => Node::There(field, whole(q)),
        Mark::Part(q, inner) => Node::Part(whole(q), nodes(inner)?),
        Mark::Under(q, inner) => Node::Under(whole(q), nodes(inner)?),
        Mark::Each { q, .. } => { let (parts, min) = pieces(m); Node::Each(whole(q), parts.into_iter().map(|(occur, (inner, of), filter, again)| Ok(Piece { occur, inner: nodes(inner)?, of: of.map(whole), filter, again })).collect::<Res<_>>()?, min) }
        Mark::Nested(inner) => Node::Nested(nodes(inner)?),
        Mark::In(field, find) => {
            let key = match find { Find::Words(w) if w.len() == 1 => format!("w {}", w[0]), Find::Shared(w) => format!("w {w}"), Find::Like(re, kind) => format!("{field} {} {re}", *kind == "regexp"), f => format!("{field} {f:?}") };
            let test = match find {
                Find::Words(w) => Test::Words(w.iter().map(String::as_str).collect()),
                Find::Shared(w) | Find::Only(w) => Test::Words(HashSet::from([w.as_str()])),
                Find::Like(re, _) => Test::Like(Regex::new(re).map_err(|e| EsError::parse(e.to_string()))?),
                Find::Near { word, edits, prefix, transpositions } => Test::Near(LevenshteinAutomatonBuilder::new(*edits, *transpositions).build_dfa(word), word.chars().take(*prefix).collect()),
                Find::Between(a, b) => Test::Between(a, b),
                Find::Phrase(parts, slop, prefix) => Test::Phrase(parts, *slop as i64, *prefix),
                Find::Rule(r) => { if r.has_other_field() { return Err(EsError::unsupported("[highlight] of [intervals] with [use_field]")) } if r.is_tangled() { return Err(EsError::unsupported("[highlight] of [intervals] with several [any_of] that take more than one word, or with a word in more than one of [all_of]")) } Test::Rule(r) }
            };
            let only = if let Find::Only(w) = find { Some(w.as_str()) } else { None };
            Node::In(Leaf { field, key, test, only, loose: only.is_some() || matches!(find, Find::Shared(_) | Find::Rule(_)) })
        }
    })).collect()
}

impl<'m> Node<'m> {
    /// Everything the query looks for, but not what must not be there. And whether it's in a [function_score].
    fn leaves<'a>(&'a self, under: bool, out: &mut Vec<(&'a Leaf<'m>, bool)>) {
        match self {
            Node::In(l) => out.push((l, under)),
            Node::Other(_) | Node::There(..) => {}
            Node::Part(_, inner) | Node::Nested(inner) => for n in inner { n.leaves(under, out) },
            Node::Under(_, inner) => for n in inner { n.leaves(true, out) },
            Node::Each(_, parts, ..) => for p in parts.iter().filter(|p| p.occur != Occur::MustNot) { for n in &p.inner { n.leaves(under, out) } },
        }
    }
    /// A word, or one with typos, by itself.
    fn lone(nodes: &[Node]) -> bool { match nodes { [Node::In(l)] => !matches!(l.test, Test::Rule(_)), [Node::Part(_, inner)] => matches!(inner.as_slice(), [Node::In(_)]) && Node::lone(inner), _ => false } }
    /// Whether the words of this field, and not only the record, say what counts.
    fn about(&self, field: &str) -> bool {
        match self { Node::In(l) => l.field == field, Node::Other(_) | Node::There(..) => false, Node::Part(_, inner) | Node::Under(_, inner) => inner.iter().any(|n| n.about(field)), Node::Each(_, parts, ..) => parts.iter().any(|p| p.inner.iter().any(|n| n.about(field))), Node::Nested(_) => false }
    }
    /// Whether something the query has to have in this field keeps Lucene from knowing which words it asks for.
    fn any_word(&self, field: &str) -> bool {
        match self {
            Node::In(l) => l.field == field && matches!(&l.test, Test::Words(w) if w.len() > 1) || l.field == field && matches!(l.test, Test::Phrase(_, _, Some(_))),
            Node::There(f, _) => *f == field || f.ends_with('.') && field.starts_with(f),
            Node::Other(_) | Node::Nested(_) => false,
            Node::Part(_, inner) | Node::Under(_, inner) => inner.iter().any(|n| n.any_word(field)),
            Node::Each(_, parts, ..) => parts.iter().any(|p| p.occur != Occur::MustNot && p.inner.iter().any(|n| n.any_word(field))),
        }
    }
    fn nested(&self) -> bool {
        match self { Node::Nested(_) => true, Node::In(_) | Node::Other(_) | Node::There(..) => false, Node::Part(_, inner) | Node::Under(_, inner) => inner.iter().any(Node::nested), Node::Each(_, parts, ..) => parts.iter().any(|p| p.inner.iter().any(Node::nested)) }
    }
}

pub struct Ready<'m> { objects: &'m [u64], count: Option<&'m str>, asked: &'m [Asked], marks: Vec<Vec<Node<'m>>>, searcher: &'m Searcher, at: &'m [DocAddress] }

impl Ready<'_> {
    fn whole(&self, w: &Whole, i: usize) -> Res<bool> {
        if let Some(all) = w.1.get() { return Ok(all[i]) }
        let all: Vec<bool> = if self.objects.is_empty() { scores(self.searcher, w.0, self.at, false)?.iter().map(Option::is_some).collect() } else {
            let (_, test) = crate::query::objects_in(w.0).ok_or_else(|| EsError::unsupported("[highlight] in [inner_hits] with this query"))?;
            self.at.iter().zip(self.objects).map(|(at, object)| { let o = Objects::open(&test, self.count, self.searcher.segment_reader(at.segment_ord))?; let is = o.score(at.doc_id, *object as i64).is_some(); o.check()?; Ok(is) }).collect::<Res<_>>()?
        };
        let is = all[i];
        let _ = w.1.set(all);
        Ok(is)
    }
    /// Whether any of these match record `i`, going by the words of one of its fields, and what they find there.
    fn judge(&self, nodes: &[Node], i: usize, field: &str, words: &[Token], out: &mut Vec<Match>) -> Res<bool> {
        let mut any = false;
        for n in nodes {
            any |= match n {
                Node::In(l) => l.field == field && { let before = out.len(); l.find(words, out); out.len() > before },
                Node::Other(w) | Node::There(_, w) => self.whole(w, i)?,
                Node::Part(w, inner) | Node::Under(w, inner) => self.judge(inner, i, field, words, out)? || inner.iter().any(|n| matches!(n, Node::In(l) if l.field != field)) && self.whole(w, i)?,
                Node::Each(w, ..) if !n.about(field) => self.whole(w, i)?,
                Node::Each(_, parts, min) => {
                    let (mut mine, mut words_of, mut all, mut count, mut one) = (vec![], vec![], true, 0, false);
                    let mut musts = HashSet::new();
                    for Piece { occur, inner, of, filter, .. } in parts.iter().filter(|p| !p.again) {
                        match occur {
                            Occur::MustNot => all &= !self.judge(inner, i, field, words, &mut vec![])?,
                            Occur::Must if of.is_some() && !inner.iter().any(|n| n.about(field)) => { let yes = self.whole(of.as_ref().expect("just looked"), i)?; all &= yes; one |= yes }
                            Occur::Must => {
                                let mut found = vec![];
                                let yes = self.judge(inner, i, field, words, &mut found)?;
                                all &= yes;
                                one |= yes;
                                // Two words with typos that come down to the same ones count once. When scores matter, that's only so for one word.
                                let same = Node::lone(inner) && {
                                    let keys: BTreeSet<String> = found.iter().filter(|m| m.key.starts_with("w ")).map(|m| m.key.clone()).collect();
                                    (keys.len() == 1 || *filter && keys.len() > 1) && !musts.insert(keys)
                                };
                                if !same { mine.append(&mut found) }
                            }
                            Occur::Should if *min == usize::MAX => {}
                            Occur::Should if of.is_some() && !inner.iter().any(|n| n.about(field)) => { let yes = self.whole(of.as_ref().expect("just looked"), i)?; count += yes as usize; one |= yes }
                            Occur::Should => { let yes = self.judge(inner, i, field, words, if *min < 2 && Node::lone(inner) { &mut words_of } else { &mut mine })?; count += yes as usize; one |= yes }
                        }
                    }
                    let yes = all && one && (*min == usize::MAX || count >= *min);
                    if yes {
                        // The same word more than once, as when it's close to several others, is one alternative.
                        let mut seen = HashSet::new();
                        words_of.retain(|m: &Match| !m.key.starts_with("w ") || seen.insert((m.start, m.key.clone())));
                        out.append(&mut mine);
                        out.append(&mut words_of);
                    }
                    yes
                }
                Node::Nested(_) => false,
            };
        }
        Ok(any)
    }
}

/// A word in the text, with where it is.
struct Token { word: String, position: i64, start: usize, end: usize }
/// A part of the text to show. Those with the same key count as the same word.
#[derive(Clone, PartialEq)]
struct Match { from: (i64, i64), start: usize, end: usize, key: String, often: usize }

impl Test<'_> {
    /// Whether this has anything to do with a word.
    fn asks(&self, w: &str) -> bool {
        match self { Test::Phrase(parts, ..) => parts.iter().any(|(_, x)| x.iter().any(|x| x == w)), Test::Rule(r) => { let mut words = HashSet::new(); r.words(&mut words); words.contains(w) } _ => self.takes(w) }
    }
    /// Whether one word is all it takes, and this is one.
    fn takes(&self, w: &str) -> bool {
        match self {
            Test::Words(all) => all.contains(w),
            Test::Like(re) => { let mut s = re.start(); for b in w.bytes() { s = re.accept(&s, b) } re.is_match(&s) }
            Test::Near(dfa, prefix) => w.starts_with(prefix) && matches!(dfa.eval(w), Distance::Exact(_)),
            Test::Between(low, high) => RangeBounds::<str>::contains(&(low.as_ref().map(String::as_str), high.as_ref().map(String::as_str)), w),
            Test::Phrase(..) | Test::Rule(_) => false,
        }
    }
}

impl Leaf<'_> {
    fn find(&self, tokens: &[Token], out: &mut Vec<Match>) {
        let of = |from: &Token, to: &Token| Match { from: (from.position, to.position), start: from.start, end: to.end, key: self.key.clone(), often: 1 };
        match &self.test {
            Test::Phrase(parts, slop, prefix) => {
                let lists = places(parts, prefix.unwrap_or(usize::MAX), prefix.is_some(), tokens);
                if let [(_, all)] = lists.as_slice() { return out.extend(all.iter().map(|t| Match { key: format!("w {}", t.word), ..of(t, t) })) }
                if lists.iter().any(|(_, l)| l.is_empty()) { return }
                if *slop > 0 { return near(lists, *slop, |from, to, start, end| out.push(Match { from: (from, to), start, end, key: self.key.clone(), often: 1 })) }
                let (first, rest) = lists.split_first().expect("a phrase has words");
                for t in &first.1 {
                    let mut last = *t;
                    if rest.iter().all(|(o, l)| l.iter().find(|x| x.position == t.position + o - first.0).is_some_and(|x| { last = *x; true })) { out.push(of(t, last)) }
                }
            }
            Test::Rule(r) => {
                let mut words: HashMap<&str, Vec<u32>> = HashMap::new();
                for t in tokens { words.entry(&t.word).or_default().push(t.position as u32) }
                for (positions, (from, to)) in r.uses(&words) {
                    // One of several words counts as the whole query, others as themselves.
                    let whole = positions.len() == 1 && matches!(r, Rule::Any(_));
                    for p in positions { out.extend(tokens.iter().filter(|t| t.position == p as i64).take(1).map(|t| Match { key: if whole { self.key.clone() } else { format!("w {}", t.word) }, from: (from as i64, to as i64), ..of(t, t) })) }
                }
            }
            // Each word that's close enough is a word of its own.
            Test::Near(..) => out.extend(tokens.iter().filter(|t| self.test.takes(&t.word)).map(|t| Match { key: format!("w {}", t.word), ..of(t, t) })),
            _ => out.extend(tokens.iter().filter(|t| self.test.takes(&t.word)).map(|t| of(t, t))),
        }
    }
    /// With `require_field_match` off it's word by word, whatever else a record has to have.
    /// `under` says it's in a [function_score], and `phrases` that there are some elsewhere, next to which words of a kind
    /// that Lucene doesn't know aren't seen.
    fn find_words(&self, tokens: &[Token], under: bool, phrases: bool, out: &mut Vec<Match>) {
        let mut used: Vec<&Token> = vec![];
        let is_word = self.key.starts_with("w ") || self.loose;
        if phrases && (self.loose || under && is_word) { return }
        match &self.test {
            Test::Phrase(parts, slop, prefix) => {
                let lists = places(parts, usize::MAX, prefix.is_some(), tokens);
                // The start of a word at the end of a phrase is shown wherever it is, and counts once more as part of the phrase.
                // Its words aren't found there when what's typed isn't plain ASCII, or when what comes after isn't Latin-1.
                let ends: Vec<&Token> = lists.last().filter(|_| prefix.is_some()).map_or(&[][..], |(_, l)| l).iter().filter(|t| lists.len() == 1 || parts.last().is_some_and(|(_, words)| words.iter().any(|w| w.is_ascii() && t.word.strip_prefix(w.as_str()).is_some_and(|rest| rest.chars().all(|c| c <= '\u{FF}'))))).copied().collect();
                out.extend(ends.iter().map(|t| Match { from: (t.position, t.position), start: t.start, end: t.end, key: self.key.clone(), often: ends.len() }));
                if under {
                    if !phrases { for (_, l) in &lists[..lists.len() - prefix.is_some() as usize] { used.extend(l) } }
                    out.extend(used.iter().map(|t| Match { from: (t.position, t.position), start: t.start, end: t.end, key: format!("w {}", t.word), often: tokens.iter().filter(|x| x.word == t.word).count() }));
                    return
                }
                // Words the analyzer left out can be anywhere in between.
                let (first, last) = (lists[0].0, lists[lists.len() - 1].0);
                let gaps = slop + (last - first + 1 - lists.len() as i64).max(0);
                if *slop == 0 {
                    for t in &lists[0].1 {
                        let (mut all, mut apart) = (vec![*t], 0);
                        for (_, l) in &lists[1..] { let from = all[all.len() - 1].position; let Some(next) = l.iter().find(|x| x.position > from) else { break }; apart += next.position - from - 1; all.push(next) }
                        if all.len() == lists.len() && apart <= gaps { used.extend(all) }
                    }
                } else {
                    // Any order will do, as long as there aren't too many other words.
                    let mut at = vec![0; lists.len()];
                    while lists.iter().zip(&at).all(|((_, l), i)| *i < l.len()) {
                        let now: Vec<&Token> = lists.iter().zip(&at).map(|((_, l), i)| l[*i]).collect();
                        let (first, last) = (now.iter().map(|t| t.position).min().unwrap(), now.iter().map(|t| t.position).max().unwrap());
                        if last - first + 1 - now.len() as i64 <= gaps { used.extend(&now) }
                        at[now.iter().position(|t| t.position == first).unwrap()] += 1;
                    }
                }
            }
            _ if self.only.is_some() => used.extend(tokens.iter().filter(|t| Some(t.word.as_str()) == self.only)),
            Test::Rule(r) => { let mut words = HashSet::new(); r.words(&mut words); used.extend(tokens.iter().filter(|t| words.contains(t.word.as_str()))) }
            _ => used.extend(tokens.iter().filter(|t| self.test.takes(&t.word))),
        }
        // A pattern counts as one word, whatever it matches.
        if !self.key.starts_with("w ") && self.only.is_none() && !matches!(self.test, Test::Phrase(..) | Test::Rule(_)) { let often = used.len(); out.extend(used.iter().map(|t| Match { from: (t.position, t.position), start: t.start, end: t.end, key: self.key.clone(), often })); return }
        // The words of phrases are only counted where they're part of one, later on.
        let phrase = matches!(self.test, Test::Phrase(..));
        for t in used { out.push(Match { from: (t.position, t.position), start: t.start, end: t.end, key: format!("w {}", t.word), often: if phrase { 0 } else { tokens.iter().filter(|x| x.word == t.word).count() } }) }
    }
}

/// Where the words of a phrase are. The last may be the start of one, and then stands for the first `most` words there are.
fn places<'t>(parts: &[(usize, Vec<String>)], most: usize, prefix: bool, tokens: &'t [Token]) -> Vec<(i64, Vec<&'t Token>)> {
    parts.iter().enumerate().map(|(i, (offset, words))| {
        let starts = |t: &str| words.iter().any(|w| t.starts_with(w.as_str()));
        if !prefix || i + 1 < parts.len() { return (*offset as i64, tokens.iter().filter(|t| words.contains(&t.word)).collect()) }
        let ends: BTreeSet<&str> = tokens.iter().map(|t| t.word.as_str()).filter(|w| starts(w)).collect();
        let last = if ends.len() > most { ends.iter().nth(most) } else { None };
        (*offset as i64, tokens.iter().filter(|t| starts(&t.word) && last.is_none_or(|l| t.word.as_str() < *l)).collect())
    }).collect()
}

/// Lucene's way through a phrase whose words may be apart. Each way to have them all, as tight as it gets.
fn near(lists: Vec<(i64, Vec<&Token>)>, slop: i64, mut found: impl FnMut(i64, i64, usize, usize)) {
    let mut at = vec![0usize; lists.len()];
    let place = |at: &[usize], i: usize| lists[i].1[at[i]].position - lists[i].0;
    let first = |at: &[usize], but: Option<usize>| (0..lists.len()).filter(|i| Some(*i) != but).min_by_key(|i| (place(at, *i), lists[*i].0)).expect("a phrase has two words");
    let mut end = (0..lists.len()).map(|i| place(&at, i)).max().unwrap_or(0);
    loop {
        let mut p = first(&at, None);
        let mut lead = lists[p].1[at[p]];
        let mut lead_of = p;
        let (mut length, mut next) = (end - place(&at, p), place(&at, first(&at, Some(p))));
        let mut done = true;
        while at[p] + 1 < lists[p].1.len() {
            at[p] += 1;
            end = end.max(place(&at, p));
            if place(&at, p) > next {
                if length <= slop { done = false; break }
                p = first(&at, None);
                next = place(&at, first(&at, Some(p)));
                length = end - place(&at, p);
            } else { length = length.min(end - place(&at, p)) }
            (lead, lead_of) = (lists[p].1[at[p]], p);
        }
        if length <= slop {
            let others = || (0..lists.len()).filter(|i| *i != lead_of).map(|i| lists[i].1[at[i]]);
            found(others().map(|t| t.position).min().unwrap().min(lead.position), others().map(|t| t.position).max().unwrap().max(lead.position), others().map(|t| t.start).min().unwrap().min(lead.start), others().map(|t| t.end).max().unwrap().max(lead.end));
        }
        if done { return }
    }
}

/// All values of a field, one after the other with a zero in between.
struct Text { units: Vec<u16>, values: Vec<(usize, usize)>, tokens: Vec<Token> }
impl Text {
    fn read(m: &Mapping, f: &FieldDef, values: &[String], most: usize) -> Res<Self> {
        let mut t = Text { units: vec![], values: vec![], tokens: vec![] };
        let analyzer = if let Type::Text { analyzer, .. } = &f.ty { Some(m.analyzers.get(analyzer)?) } else { None };
        let mut position = 0;
        for (i, v) in values.iter().enumerate() {
            if i > 0 { t.units.push(0) }
            let from = t.units.len();
            // Where each byte is in UTF-16.
            let mut place: Vec<u32> = vec![];
            if !v.is_ascii() { let mut n = 0u32; for c in v.chars() { place.extend(std::iter::repeat_n(n, c.len_utf8())); n += c.len_utf16() as u32 } place.push(n) }
            let at = |byte: usize| from + if place.is_empty() { byte } else { place[byte] as usize };
            t.units.extend(v.encode_utf16());
            t.values.push((from, t.units.len()));
            match &analyzer {
                Some(a) => {
                    let mut last = 0;
                    for x in tokens(a, v) { if at(x.offset_from) - from > most { break } last = x.position as i64 + 1; t.tokens.push(Token { position: position + x.position as i64, start: at(x.offset_from), end: at(x.offset_to), word: x.text }) }
                    position += last + 100;
                }
                // What a script gave is shown as it gave it, and found as the field has it.
                None => { t.tokens.push(Token { word: match &f.ty { Type::Keyword { normalizer: Some(n), .. } if f.filled.is_some() => m.analyzers.normalize(n, v), _ => v.clone() }, position, start: from, end: t.units.len() }); position += 1 }
            }
        }
        Ok(t)
    }
}

impl Ready<'_> {
    /// The highlights of record number `i`.
    pub fn of(&self, i: usize, m: &Mapping, index: &str, whole: &Value, source: &Value, made: &Making) -> Res<Option<Value>> {
        let mut out = Map::new();
        for a in self.asked {
            let mut leaves = vec![];
            for n in &self.marks[a.marks] { n.leaves(false, &mut leaves) }
            // A query on nested objects makes Elasticsearch show all words of the query, whatever else has to match.
            let by_word = !a.how.same_field || self.marks[a.marks].iter().any(Node::nested);
            for (name, f) in m.matching(&a.pattern) {
                let words = f.has_words() && f.key.is_none() && !matches!(f.ty, Type::Keyword { wildcard: true, .. } | Type::Flattened { .. });
                if !words && (a.how.no_match == 0 || a.pattern.contains('*')) { continue }
                let mine: Vec<&(&Leaf, bool)> = leaves.iter().filter(|(l, _)| words && (!a.how.same_field || l.field == f.path)).collect();
                let any = !mine.is_empty();
                if !any && a.how.no_match == 0 { continue }
                let values = if f.made.is_some() || f.filled.is_some() { crate::fields::made_text(&f, made, self.at[i])? } else { m.texts(&f, if f.stored { whole } else { source })? };
                if values.is_empty() { continue }
                let limit = a.how.limit.map(|l| if l == usize::MAX { m.limit("highlight.max_analyzed_offset") } else { l });
                let mut t = Text::read(m, &f, &values, limit.unwrap_or(usize::MAX))?;
                // With the places of its words stored, nothing has to be analyzed.
                if f.made.is_some() || m.definition(&f.path)["index_options"] != "offsets" { a.how.check(t.units.len(), m.limit("highlight.max_analyzed_offset"), &name, index)? }
                let mut matches = vec![];
                if any && !by_word {
                    // Lucene only looks at words the query asks for. What must not be there isn't one of those.
                    if !self.marks[a.marks].iter().any(|n| n.any_word(&f.path)) { t.tokens.retain(|t| mine.iter().any(|(l, _)| l.test.asks(&t.word))) }
                    self.judge(&self.marks[a.marks], i, &f.path, &t.tokens, &mut matches)?;
                } else if any {
                    let phrases = mine.iter().any(|(l, under)| !under && matches!(l.test, Test::Phrase(p, _, prefix) if p.len() > 1 || prefix.is_some()));
                    for (l, under) in &mine { l.find_words(&t.tokens, *under, phrases, &mut matches) }
                }
                matches.sort_by(|a, b| (a.start, a.from, a.end, &a.key).cmp(&(b.start, b.from, b.end, &b.key)).then(b.often.cmp(&a.often)));
                if by_word {
                    matches.dedup_by(|a, b| (a.start, a.end, &a.key) == (b.start, b.end, &b.key) && a.key.starts_with("w "));
                    let mut counts: HashMap<String, usize> = HashMap::new();
                    for x in &matches { if x.often == 0 { *counts.entry(x.key.clone()).or_default() += 1 } }
                    for x in &mut matches { if x.often == 0 { x.often = counts[&x.key] } }
                }
                // The limit is on the words of each value, and then on where in all of them something starts.
                if let Some(l) = limit { matches.retain(|x| x.start <= l) }
                let fragments = a.how.fragments(&t, matches);
                if !fragments.is_empty() { out.insert(name, json!(fragments)); }
            }
        }
        Ok((!out.is_empty()).then_some(Value::Object(out)))
    }
}

struct Passage { start: usize, end: usize, matches: Vec<Match>, score: f32 }

impl How {
    fn check(&self, length: usize, most: usize, name: &str, index: &str) -> Res<()> {
        if length > most && self.limit.is_none_or(|l| l > most && l < usize::MAX) { return Err(EsError::bad(format!("The length [{length}] of field [{name}] in doc[0]/index[{index}] exceeds the [index.highlight.max_analyzed_offset] limit [{most}]. To avoid this error, set the query parameter [max_analyzed_offset] to a value less than index setting [{most}] and this will tolerate long field values by truncating them."))) }
        Ok(())
    }
    fn fragments(&self, t: &Text, matches: Vec<Match>) -> Vec<String> {
        let mut passages = self.passages(t, matches);
        if passages.is_empty() && self.no_match > 0 { passages.extend(self.beginning(t)) }
        if self.by_score { passages.sort_by(|a, b| b.score.total_cmp(&a.score)) }
        passages.iter().map(|p| self.show(p, t)).collect()
    }

    /// The best passages, in the order of the text.
    fn passages(&self, t: &Text, matches: Vec<Match>) -> Vec<Passage> {
        let most = if self.most == 0 { usize::MAX } else { self.most };
        let (mut kept, mut now, mut last): (Vec<Passage>, Option<Passage>, usize) = (vec![], None, 0);
        let keep = |kept: &mut Vec<Passage>, p: Option<Passage>| {
            let Some(mut p) = p else { return };
            p.score = score(&p, t.units.len());
            kept.push(p);
            if kept.len() > most { let worst = (0..kept.len()).min_by(|a, b| kept[*a].score.total_cmp(&kept[*b].score).then(kept[*a].start.cmp(&kept[*b].start))).unwrap(); kept.remove(worst); }
        };
        let mut cut: Option<(usize, Cutter)> = None;
        for m in matches {
            if now.as_ref().is_none_or(|p| m.start >= p.end) {
                if let Some(p) = &now { last = p.end }
                keep(&mut kept, now.take());
                let v = t.values.partition_point(|(_, end)| *end < m.start).min(t.values.len() - 1);
                let (from, to) = t.values[v];
                if cut.as_ref().is_none_or(|(of, _)| *of != v) { cut = Some((v, Cutter::new(&t.units[from..to], self))) }
                let (start, end) = cut.as_mut().unwrap().1.around(m.start - from, m.end - from);
                now = Some(Passage { start: m.start.min(last.max(from + start)), end: m.end.max(from + end), matches: vec![], score: 0.0 });
            }
            now.as_mut().expect("just made").matches.push(m);
        }
        keep(&mut kept, now);
        kept
    }

    /// Without anything to show: the first words.
    fn beginning(&self, t: &Text) -> Option<Passage> {
        let (start, mut end) = *t.values.iter().find(|(a, b)| a < b)?;
        if start + self.no_match < end { end = start + Breaks::words(&t.units[start..]).following(self.no_match)? }
        Some(Passage { start, end, matches: vec![], score: f32::NAN })
    }

    fn show(&self, p: &Passage, t: &Text) -> String {
        let mut out = String::new();
        let plain = |out: &mut String, from: usize, to: usize| {
            let s = String::from_utf16_lossy(&t.units[from.min(to)..to]);
            if !self.html { return out.push_str(&s) }
            for c in s.chars() { match c { '"' => out.push_str("&quot;"), '&' => out.push_str("&amp;"), '<' => out.push_str("&lt;"), '>' => out.push_str("&gt;"), '\'' => out.push_str("&#x27;"), '/' => out.push_str("&#x2F;"), c => out.push(c) } }
        };
        let mut at = p.start;
        let most = p.end;
        let mut matches = p.matches.iter().peekable();
        while let Some(m) = matches.next() {
            let mut end = m.end;
            while let Some(n) = matches.next_if(|n| n.start < end) { end = end.max(n.end) }
            // The last one may go on after the passage.
            end = end.min(most);
            if m.start > at { plain(&mut out, at, m.start) }
            if end > at { out.push_str(&self.before); plain(&mut out, m.start.max(at), end); out.push_str(&self.after); at = end }
        }
        plain(&mut out, at, p.end.max(at));
        // A whole value is left as it is.
        if self.most == 0 { out } else { out.trim_matches(|c| c <= ' ').to_string() }
    }
}

/// How much a passage is worth: more for words that are there more often, for being short, and for coming first.
fn score(p: &Passage, length: usize) -> f32 {
    const PIVOT: f32 = 87.0;
    let mut words: Vec<(&str, f32, usize)> = vec![];
    for m in &p.matches { match words.iter_mut().find(|(k, ..)| *k == m.key) { Some((_, n, _)) => *n += 1.0, None => words.push((&m.key, 1.0, m.often)) } }
    let docs = 1.0 + length as f32 / PIVOT;
    let norm = 1.2 * (0.25 + 0.75 * ((p.end - p.start) as f32 / PIVOT));
    let sum: f32 = words.iter().map(|(_, n, often)| 2.2 * (1.0 + (docs as f64 + 0.5) / (*often as f64 + 0.5)).ln() as f32 * (n / (n + norm))).sum();
    sum * (1.0 + 1.0 / (PIVOT as f64 + p.start as f64).ln() as f32)
}

/// Finds the passage around a match in one value. Has to be asked in order.
struct Cutter<'t> { length: usize, main: Option<Breaks<'t>>, words: Breaks<'t>, size: usize, window: (usize, usize), inner: usize }
impl<'t> Cutter<'t> {
    fn new(value: &'t [u16], how: &How) -> Self {
        Cutter { length: value.len(), main: (how.most > 0).then(|| if how.by_word { Breaks::words(value) } else { Breaks::sentences(value) }), words: Breaks::words(value), size: if how.by_word { 0 } else { how.size }, window: (usize::MAX, 0), inner: 0 }
    }
    /// Around the middle of the match, to be exact.
    fn around(&mut self, start: usize, end: usize) -> (usize, usize) {
        let Some(main) = &mut self.main else { return (0, self.length) };
        let offset = start + ((end - start) / 2).max(1);
        let at = offset - 1;
        if self.size == 0 { return (main.preceding(offset), main.following((start + (end - start) / 2).min(end - 1)).unwrap_or(self.length)) }
        let (mut start, mut end);
        if offset > self.window.0 && offset < self.window.1 { (start, end) = (self.inner, self.window.1) } else {
            (start, end) = (main.preceding(offset), main.following(at).unwrap_or(self.length));
            while end - start < self.size { match main.after(end) { Some(more) if more - start <= self.size => end = more, _ => break } }
            self.window = (start, end);
        }
        // Too long: as much as fits before the match, and the rest after it.
        if end - start > self.size {
            if offset > start + self.size { start = start.max(self.words.preceding(offset - self.size)) }
            let rest = self.size.saturating_sub(offset - start);
            if offset + rest < self.window.1 { end = self.window.1.min(self.words.following(offset + rest).unwrap_or(self.length)) }
        }
        self.inner = end;
        (start, end)
    }
}
