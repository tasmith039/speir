//! Span queries: words, or groups of words, by where they are in the text. How they are found and counted follows
//! Apache Lucene's spans (see NOTICE).
use crate::error::{EsError, Res};
use crate::heap::Heap;
use crate::mapping::{self, FieldDef, Type};
use crate::phrase::Bm25;
use crate::query::*;
use serde_json::Value;
use std::collections::BTreeSet;
use std::ops::Bound;
use std::sync::Arc;
use tantivy::fieldnorm::FieldNormReader;
use tantivy::postings::{Postings, SegmentPostings};
use tantivy::query::{EnableScoring, Explanation, Query, Scorer, Weight};
use tantivy::schema::{Field, IndexRecordOption};
use tantivy::{DocId, DocSet, Score, SegmentReader, TERMINATED, TantivyError, Term};

#[derive(Clone, Debug)]
pub enum Rule {
    /// Never matches, but the words beside it still count for the score.
    Nothing,
    Word(Term),
    /// So many words of any kind, between two others.
    Gap(i64),
    Any(Vec<Rule>),
    Near { rules: Vec<Rule>, slop: i64, ordered: bool },
    /// Without those that have one of the others in them, or so close before or after.
    Not { rule: Box<Rule>, other: Box<Rule>, before: i64, after: i64 },
    /// Within the first words of the text.
    First(Box<Rule>, i64),
    /// Those that have one of the others in them, or are in one of them.
    Around { rule: Box<Rule>, other: Box<Rule>, inside: bool },
}
/// Where it starts and ends, and how many words are between its parts.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Span { start: i64, end: i64, width: i64 }

impl Rule {
    /// The words that count for the score.
    fn words<'r>(&'r self, out: &mut BTreeSet<&'r Term>) {
        match self {
            Rule::Word(t) => { out.insert(t); }
            Rule::Nothing | Rule::Gap(_) => {}
            Rule::Any(rules) | Rule::Near { rules, .. } => for r in rules { r.words(out) },
            Rule::Not { rule, .. } | Rule::First(rule, _) => rule.words(out),
            Rule::Around { rule, other, .. } => { rule.words(out); other.words(out) }
        }
    }
    /// `None` when nothing in this segment can match.
    fn open(&self, reader: &SegmentReader) -> tantivy::Result<Option<Node>> {
        let one = |r: &Rule| r.open(reader).map(|n| n.map(Box::new));
        let what = match self {
            Rule::Nothing => return Ok(None),
            Rule::Word(t) => { let Some(p) = reader.inverted_index(t.field())?.read_postings(t, IndexRecordOption::WithFreqsAndPositions)? else { return Ok(None) }; What::Word(p) }
            Rule::Gap(n) => What::Gap(*n),
            Rule::Any(rules) => {
                let mut nodes = vec![];
                for r in rules { nodes.extend(r.open(reader)?) }
                if nodes.is_empty() { return Ok(None) }
                What::Any(nodes)
            }
            Rule::Near { rules, slop, ordered } => {
                let mut nodes = vec![];
                for r in rules { let Some(n) = r.open(reader)? else { return Ok(None) }; nodes.push(n) }
                What::Near { nodes, slop: *slop, ordered: *ordered }
            }
            Rule::Not { rule, other, before, after } => { let Some(node) = one(rule)? else { return Ok(None) }; What::Not { node, other: one(other)?, before: *before, after: *after } }
            Rule::First(rule, end) => { let Some(node) = one(rule)? else { return Ok(None) }; What::First(node, *end) }
            Rule::Around { rule, other, inside } => { let (Some(node), Some(other)) = (one(rule)?, one(other)?) else { return Ok(None) }; What::Around { node, other, inside: *inside } }
        };
        Ok(Some(Node { what, found: vec![] }))
    }
}

struct Node { what: What, found: Vec<Span> }
enum What {
    Word(SegmentPostings), Gap(i64), Any(Vec<Node>), Near { nodes: Vec<Node>, slop: i64, ordered: bool },
    Not { node: Box<Node>, other: Option<Box<Node>>, before: i64, after: i64 }, First(Box<Node>, i64), Around { node: Box<Node>, other: Box<Node>, inside: bool },
}
impl Node {
    /// The first record from `target` on that has the words for it.
    fn next(&mut self, target: DocId) -> DocId {
        fn all<'n>(nodes: impl Iterator<Item = &'n mut Node>, target: DocId) -> DocId {
            let (mut nodes, mut at): (Vec<&mut Node>, DocId) = (nodes.collect(), target);
            'again: loop {
                for n in &mut nodes { let d = n.next(at); if d > at { at = d; if at >= TERMINATED { return TERMINATED } continue 'again } }
                return at;
            }
        }
        match &mut self.what {
            What::Word(p) => if p.doc() < target { p.seek(target) } else { p.doc() },
            What::Gap(_) => target,
            What::Any(nodes) => nodes.iter_mut().map(|n| n.next(target)).min().unwrap_or(TERMINATED),
            What::Near { nodes, .. } => all(nodes.iter_mut(), target),
            What::Not { node, .. } | What::First(node, _) => node.next(target),
            What::Around { node, other, .. } => all([&mut **node, &mut **other].into_iter(), target),
        }
    }
    /// Find all of them in a record.
    fn read(&mut self, doc: DocId) {
        let found = &mut self.found;
        found.clear();
        match &mut self.what {
            What::Word(p) => if p.doc() == doc {
                let mut at = vec![];
                p.positions(&mut at);
                found.extend(at.into_iter().map(|p| Span { start: p as i64, end: p as i64 + 1, width: 0 }));
            },
            What::Gap(_) => {}
            What::Any(nodes) => {
                for n in nodes.iter_mut() { if n.next(doc) == doc { n.read(doc) } else { n.found.clear() } }
                if let [one] = nodes.as_slice() { found.extend(&one.found); return }
                let mut queue = Heap::new(|a: &&[Span], b: &&[Span]| sooner(&a[0], &b[0]));
                for n in nodes.iter().filter(|n| !n.found.is_empty()) { queue.push(n.found.as_slice()) }
                while let Some(first) = queue.items.first_mut() {
                    found.push(first[0]);
                    *first = &first[1..];
                    if first.is_empty() { queue.pop(); } else { queue.sink() }
                }
            }
            What::Near { nodes, slop, ordered } => {
                for n in nodes.iter_mut() { n.read(doc); if n.found.is_empty() && !matches!(n.what, What::Gap(_)) { return } }
                if *ordered { in_order(nodes, *slop, found) } else { any_order(nodes, *slop, found) }
            }
            What::Not { node, other, before, after } => {
                node.read(doc);
                let others = match other { Some(o) => { if o.next(doc) == doc { o.read(doc) } else { o.found.clear() } o.found.as_slice() } None => &[] };
                let mut at = 0;
                for s in &node.found {
                    while others.get(at).is_some_and(|o| o.end <= s.start - *before) { at += 1 }
                    if others.get(at).is_none_or(|o| o.start - *after >= s.end) { found.push(*s) }
                }
            }
            What::First(node, end) => { node.read(doc); found.extend(node.found.iter().take_while(|s| s.start < *end).filter(|s| s.end <= *end)) }
            What::Around { node, other, inside } => {
                node.read(doc);
                other.read(doc);
                let mut at = 0;
                for s in &node.found {
                    while other.found.get(at).is_some_and(|o| if *inside { o.end < s.end } else { o.start < s.start }) { at += 1 }
                    let Some(o) = other.found.get(at) else { return };
                    if if *inside { o.start <= s.start } else { s.end >= o.end } { found.push(*s) }
                }
            }
        }
    }
}
fn sooner(a: &Span, b: &Span) -> bool { if a.start == b.start { a.end < b.end } else { a.start < b.start } }

/// One of each, in this order and without overlap. The first one moves on every time, the others only when they must.
fn in_order(nodes: &[Node], slop: i64, out: &mut Vec<Span>) {
    let mut at = vec![0; nodes.len()];
    for first in 0.. {
        let start = match &nodes[0].what { What::Gap(n) => Span { start: first, end: first + n, width: 0 }, _ => match nodes[0].found.get(first as usize) { Some(s) => *s, None => return } };
        let (mut end, mut width) = (start.end, 0);
        for (n, at) in nodes.iter().zip(&mut at).skip(1) {
            if let What::Gap(n) = n.what { end += n; continue }
            while n.found.get(*at).is_some_and(|s| s.start < end) { *at += 1 }
            let Some(s) = n.found.get(*at) else { return };
            width += s.start - end;
            end = s.end;
        }
        if width <= slop { out.push(Span { start: start.start, end, width }) }
    }
}

/// One of each, in any order. The one furthest behind moves on every time.
fn any_order(nodes: &[Node], slop: i64, out: &mut Vec<Span>) {
    let mut queue = Heap::new(|a: &&[Span], b: &&[Span]| sooner(&a[0], &b[0]));
    let (mut end, mut length) = (-1, 0);
    for n in nodes { let s = n.found[0]; end = end.max(s.end); length += s.end - s.start; queue.push(n.found.as_slice()) }
    loop {
        let first = &mut queue.items[0];
        let s = first[0];
        if end - s.start - length <= slop { out.push(Span { start: s.start, end, width: end - s.start }) }
        *first = &first[1..];
        let Some(next) = first.first() else { return };
        length += (next.end - next.start) - (s.end - s.start);
        end = end.max(next.end);
        queue.sink();
    }
}

/// `field` is the one whose length counts for the score. `wordless` finds the records that have it without any words.
#[derive(Clone, Debug)]
pub struct Spans { pub field: Field, pub lengths: Field, pub rule: Rule, pub wordless: Term }
impl Query for Spans {
    fn weight(&self, scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> {
        let mut words = BTreeSet::new();
        self.rule.words(&mut words);
        let bm25 = match scoring { EnableScoring::Enabled { statistics_provider: stats, .. } => Some(Bm25::new(stats, self.field, words.into_iter())?), _ => None };
        Ok(Box::new(SpansWeight { query: self.clone(), bm25 }))
    }
}
struct SpansWeight { query: Spans, bm25: Option<Bm25> }
impl Weight for SpansWeight {
    fn scorer(&self, reader: &SegmentReader, boost: Score) -> tantivy::Result<Box<dyn Scorer>> {
        let Some(node) = self.query.rule.open(reader)? else { return Ok(Box::new(tantivy::query::EmptyScorer)) };
        let empty = reader.inverted_index(self.query.wordless.field())?.read_postings(&self.query.wordless, IndexRecordOption::Basic)?;
        let mut s = SpansScorer { node, empty, norms: reader.get_fieldnorms_reader(self.query.lengths)?, bm25: self.bm25.map(|b| b.boosted(boost)), doc: 0 };
        s.find(0);
        Ok(Box::new(s))
    }
    fn explain(&self, reader: &SegmentReader, doc: DocId) -> tantivy::Result<Explanation> {
        let mut scorer = self.scorer(reader, 1.0)?;
        if scorer.doc() > doc || scorer.seek(doc) != doc { return Err(TantivyError::InvalidArgument(format!("document {doc} doesn't match"))) }
        Ok(Explanation::new("spans", scorer.score()))
    }
}
struct SpansScorer { node: Node, empty: Option<SegmentPostings>, norms: FieldNormReader, bm25: Option<Bm25>, doc: DocId }
impl SpansScorer {
    fn find(&mut self, target: DocId) -> DocId {
        self.doc = self.node.next(target);
        while self.doc < TERMINATED {
            self.node.read(self.doc);
            if !self.node.found.is_empty() { break }
            self.doc = self.node.next(self.doc + 1);
        }
        self.doc
    }
}
impl DocSet for SpansScorer {
    fn advance(&mut self) -> DocId { if self.doc < TERMINATED { self.find(self.doc + 1) } else { TERMINATED } }
    fn seek(&mut self, target: DocId) -> DocId { if target > self.doc { self.find(target) } else { self.doc } }
    fn doc(&self) -> DocId { self.doc }
    fn size_hint(&self) -> u32 { 0 }
}
impl Scorer for SpansScorer {
    fn score(&mut self) -> Score {
        let Some(bm25) = self.bm25 else { return 1.0 };
        let often: f32 = self.node.found.iter().fold(0.0, |n, s| n + 1.0 / (1.0 + s.width as f32));
        // The words may be from another field. Then a record without this one counts as one with one word in it.
        let length = match (self.norms.fieldnorm(self.doc), &mut self.empty) { (0, Some(p)) => { if p.doc() < self.doc { p.seek(self.doc); } (p.doc() != self.doc) as u32 } (n, _) => n.max(1) };
        bm25.score(often, length)
    }
}

/// What's in a request: a rule, and the field it's about. `scored` is the field that decides the score when that's
/// another one.
struct Part { rule: Rule, field: String, def: Option<Arc<FieldDef>>, scored: Option<Arc<FieldDef>> }
impl Part {
    /// The same, with something else to match.
    fn with(self, change: impl FnOnce(Rule) -> Rule) -> Part { Part { rule: change(self.rule), scored: None, ..self } }
}

impl Ctx<'_> {
    pub fn spans(&self, name: &str, body: &Value) -> Res<Q> {
        if self.marking() { return Err(EsError::unsupported(format!("[highlight] with [{name}]"))) }
        let part = self.span(name, body)?;
        Ok(boosted(self.span_query(&part)?, span_boost(name, body)?))
    }
    /// Words of one field, by where they are.
    pub fn in_places(&self, f: &FieldDef, rule: Rule) -> Res<Q> { self.span_query(&Part { rule, field: f.path.clone(), def: Some(Arc::new(f.clone())), scored: None }) }
    fn span_query(&self, p: &Part) -> Res<Q> {
        let Some(f) = p.scored.as_ref().or(p.def.as_ref()).filter(|_| !matches!(p.rule, Rule::Nothing)) else { return Ok(none()) };
        self.scored(f, None, Box::new(Spans { field: self.slot(f)?, lengths: self.lengths(f)?, rule: p.rule.clone(), wordless: Term::from_field_text(self.searcher.schema().get_field(mapping::FIELDS)?, &mapping::wordless(&f.path)) }))
    }
    /// A part of another span query.
    fn inner(&self, o: &Opts, outer: &str, key: &str) -> Res<Part> {
        let v = o.get(key).ok_or_else(|| EsError::parse(format!("{outer} must have [{key}] span query clause")))?;
        self.clause(v, outer, key)
    }
    fn clause(&self, v: &Value, outer: &str, key: &str) -> Res<Part> {
        let (Some((name, body)), Some(1)) = (v.as_object().and_then(|o| o.iter().next()), v.as_object().map(|o| o.len())) else { return Err(EsError::parse(format!("{outer} [{key}] must be of type span query"))) };
        if !SPANS.contains(&name.as_str()) { return Err(EsError::parse(format!("{outer} [{key}] must be of type span query"))) }
        let part = self.span(name, body)?;
        let boost = span_boost(name, body)?;
        if boost != 1.0 { return Err(EsError::parse(format!("{outer} [{key}] as a nested span clause can't have non-default boost value [{boost:?}]"))) }
        let named = |v: &Value| v.get("_name").map(|n| text(n, "_name")).transpose();
        let own = match named(body)? { None if name == "span_term" => body.as_object().and_then(|o| o.values().next()).map(named).transpose()?.flatten(), n => n };
        if let Some(n) = own { let q = self.span_query(&part)?; self.names.borrow_mut().push((n, q)); }
        Ok(part)
    }

    fn span(&self, name: &str, body: &Value) -> Res<Part> {
        let o = object(body, name)?;
        let number = |k: &str| -> Res<Option<i64>> { o.get(k).map(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()).filter(|n| i32::try_from(*n).is_ok()).ok_or_else(|| EsError::parse(format!("[{name}] failed to parse field [{k}]")))).transpose() };
        let clauses = || -> Res<&Vec<Value>> { o.get("clauses").and_then(Value::as_array).filter(|c| !c.is_empty()).ok_or_else(|| EsError::parse(format!("{name} must include [clauses]"))) };
        let same = |a: &Part, b: &Part, why: &str| if a.field == b.field { Ok(()) } else { Err(cant(why.to_string())) };
        Ok(match name {
            "span_term" => {
                let (field, o) = field_body(body, name, "value")?;
                check(&o, name, &["value", "term"])?;
                let v = text(o.get("value").or(o.get("term")).ok_or_else(|| EsError::bad("value cannot be null"))?, name)?;
                let Some(f) = self.in_text(&field, "Span term")? else { return Ok(Part { rule: Rule::Nothing, field, def: None, scored: None }) };
                Part { rule: if self.outside(&f) { Rule::Nothing } else { Rule::Word(Term::from_field_text(self.slot(&f)?, &v)) }, field: f.path.clone(), def: Some(f), scored: None }
            }
            "span_multi" => {
                check(o, name, &["match"])?;
                let q = object(o.get("match").ok_or_else(|| EsError::parse("[span_multi] must have [match] multi term query clause"))?, name)?;
                let (Some((kind, body)), 1) = (q.iter().next(), q.len()) else { return Err(EsError::parse("[span_multi] [match] must be of type multi term query")) };
                self.many(kind, body)?
            }
            "span_near" => {
                check(o, name, &["clauses", "slop", "in_order"])?;
                let ordered = o.get("in_order").map_or(Ok(true), |v| v.as_bool().ok_or_else(|| EsError::parse("[in_order] must be true or false")))?;
                let slop = number("slop")?.unwrap_or(0);
                let gap = |c: &Value| -> Option<Res<(String, i64)>> { let g = c.as_object()?.get("span_gap")?; Some(g.as_object().filter(|g| g.len() == 1).and_then(|g| g.iter().next()).and_then(|(f, n)| Some((f.clone(), n.as_i64().filter(|n| *n >= 0)?))).ok_or_else(|| EsError::parse("[span_gap] needs one field and a number of words"))) };
                let list = clauses()?;
                if let [one] = list.as_slice() { if gap(one).is_some() { return Err(EsError::unsupported("[span_near] with only a [span_gap]")) } return self.clause(one, name, "clauses") }
                let (mut parts, mut gaps): (Vec<Part>, Vec<String>) = (vec![], vec![]);
                for c in list {
                    parts.push(match gap(c) { Some(g) => { let (field, n) = g?; gaps.push(self.mapping.field(&field).map_or(field, |f| f.path.clone())); Part { rule: Rule::Gap(n), field: String::new(), def: None, scored: None } } None => self.clause(c, name, "clauses")? });
                }
                if !gaps.is_empty() && !ordered { return Err(cant("Gaps can only be added to ordered near queries".into())) }
                let whole: Vec<&Part> = parts.iter().filter(|p| !matches!(p.rule, Rule::Gap(_))).collect();
                let Some(first) = whole.first() else { return Err(EsError::unsupported("[span_near] with nothing but [span_gap]")) };
                for p in &whole { same(first, p, &format!("Cannot add clause to SpanNearQuery for field {}: it's on {}", first.field, p.field))? }
                if gaps.iter().any(|g| *g != first.field) { return Err(cant("[span_near] clauses must have same field".into())) }
                let (field, def) = (first.field.clone(), first.def.clone());
                Part { rule: Rule::Near { rules: parts.into_iter().map(|p| p.rule).collect(), slop, ordered }, field, def, scored: None }
            }
            "span_or" => {
                check(o, name, &["clauses"])?;
                let parts = clauses()?.iter().map(|c| self.clause(c, name, "clauses")).collect::<Res<Vec<_>>>()?;
                for p in &parts { same(&parts[0], p, "Clauses must have same field.")? }
                let (field, def) = (parts[0].field.clone(), parts[0].def.clone());
                Part { rule: Rule::Any(parts.into_iter().map(|p| p.rule).collect()), field, def, scored: None }
            }
            "span_not" => {
                check(o, name, &["include", "exclude", "dist", "pre", "post"])?;
                let (dist, pre, post) = (number("dist")?, number("pre")?, number("post")?);
                if dist.is_some() && (pre.is_some() || post.is_some()) { return Err(EsError::parse("span_not can either use [dist] or [pre] & [post] (or none)")) }
                let (rule, other) = (self.inner(o, name, "include")?, self.inner(o, name, "exclude")?);
                same(&rule, &other, "Clauses must have same field.")?;
                let near = |n: Option<i64>| dist.or(n).unwrap_or(0).max(0);
                rule.with(|r| Rule::Not { rule: Box::new(r), other: Box::new(other.rule), before: near(pre), after: near(post) })
            }
            "span_first" => {
                check(o, name, &["match", "end"])?;
                let part = self.inner(o, name, "match")?;
                let end = number("end")?.ok_or_else(|| EsError::parse("span_first must have [end] set for it"))?;
                if end < 0 { return Err(EsError::bad("parameter [end] needs to be positive.")) }
                part.with(|r| Rule::First(Box::new(r), end))
            }
            "span_containing" | "span_within" => {
                check(o, name, &["big", "little"])?;
                let (big, little) = (self.inner(o, name, "big")?, self.inner(o, name, "little")?);
                same(&big, &little, "big and little not same field")?;
                let inside = name == "span_within";
                let (rule, other) = if inside { (little, big) } else { (big, little) };
                rule.with(|r| Rule::Around { rule: Box::new(r), other: Box::new(other.rule), inside })
            }
            "span_field_masking" | "field_masking_span" => {
                check(o, name, &["query", "field"])?;
                let part = self.inner(o, name, "query")?;
                let field = o.get("field").and_then(Value::as_str).ok_or_else(|| EsError::parse("span_field_masking must have [field] set for it"))?;
                let def = self.mapping.field(field).filter(|f| matches!(f.ty, Type::Text { plain: false, .. })).ok_or_else(|| EsError::unsupported(format!("[{name}] on [{field}], which isn't a text field")))?;
                Part { rule: part.rule, field: def.path.clone(), scored: part.scored.or(part.def), def: Some(def) }
            }
            _ => unreachable!("only for span queries"),
        })
    }

    /// A text field. Only those know where in the text a word is.
    fn in_text(&self, name: &str, what: &str) -> Res<Option<Arc<FieldDef>>> {
        let Some(f) = self.lookup(name, "span_term")? else { return Ok(None) };
        if !matches!(f.ty, Type::Text { plain: false, .. }) { return Err(cant(format!("{what} query requires position data, but field {} was indexed without position data", f.path))) }
        Ok(Some(f))
    }

    /// Any word that a `prefix`, `wildcard`, `regexp`, `fuzzy` or `range` finds.
    fn many(&self, kind: &str, body: &Value) -> Res<Part> {
        let key = match kind { "prefix" | "wildcard" | "regexp" | "fuzzy" => "value", "range" => "", _ => return Err(EsError::parse("[span_multi] [match] must be of type multi term query")) };
        let (field, mut o) = field_body(body, kind, key)?;
        let Some(f) = self.in_text(&field, "Span multi term")? else { return Ok(Part { rule: Rule::Nothing, field, def: None, scored: None }) };
        if self.outside(&f) { return Ok(Part { rule: Rule::Nothing, field: f.path.clone(), def: Some(f), scored: None }) }
        let slot = self.slot(&f)?;
        let words = match kind {
            "range" => { check(&o, kind, &["gt", "gte", "lt", "lte"])?; let (low, high) = self.range_bounds(&f, &o)?; if low == Bound::Unbounded && high == Bound::Unbounded { return Err(cant("unsupported inner query: a [range] without an end".into())) } self.words_between(slot, low, high)? }
            "fuzzy" => {
                check(&o, kind, &["value", "fuzziness", "prefix_length", "max_expansions", "transpositions"])?;
                o.entry("fuzziness").or_insert("AUTO".into());
                let fuzzy = Fuzzy::parse(&o)?.expect("there is a fuzziness");
                self.fuzzy_words(&f, &text(o.get("value").unwrap_or(&Value::Null), kind)?, &fuzzy)?.into_iter().map(|w| w.1).collect()
            }
            _ => {
                if kind == "wildcard" && let Some(w) = o.remove("wildcard") { o.insert("value".into(), w); }
                check_like(&o, kind)?;
                if o.contains_key("rewrite") { return Err(EsError::unsupported("[rewrite] in [span_multi]")) }
                // Elasticsearch forgets about [case_insensitive] in a [prefix] here.
                let any_case = kind != "prefix" && any_case(&o)?;
                self.words_like(slot, &self.like_pattern(&f, kind, &text(o.get("value").unwrap_or(&Value::Null), kind)?, any_case)?, kind)?
            }
        };
        if words.len() > MAX_CLAUSES { return Err(too_many()) }
        Ok(Part { rule: Rule::Any(words.into_iter().map(|w| Rule::Word(Term::from_field_text(slot, &w))).collect()), field: f.path.clone(), def: Some(f), scored: None })
    }
    fn words_between(&self, slot: Field, low: Bound<Term>, high: Bound<Term>) -> Res<Vec<String>> {
        let mut found = BTreeSet::new();
        for seg in self.searcher.segment_readers() {
            let inv = seg.inverted_index(slot)?;
            let mut range = inv.terms().range();
            range = match &low { Bound::Included(t) => range.ge(t.serialized_value_bytes()), Bound::Excluded(t) => range.gt(t.serialized_value_bytes()), Bound::Unbounded => range };
            range = match &high { Bound::Included(t) => range.le(t.serialized_value_bytes()), Bound::Excluded(t) => range.lt(t.serialized_value_bytes()), Bound::Unbounded => range };
            let mut s = range.into_stream()?;
            while s.advance() { found.extend(std::str::from_utf8(s.key()).ok().map(str::to_string)); }
        }
        Ok(found.into_iter().collect())
    }
    fn words_like(&self, slot: Field, re: &str, kind: &str) -> Res<Vec<String>> {
        let re = tantivy_fst::Regex::new(re).map_err(|e| EsError::parse(format!("[{kind}] can't use this pattern: {e}")))?;
        let mut found = BTreeSet::new();
        for seg in self.searcher.segment_readers() {
            let inv = seg.inverted_index(slot)?;
            let mut s = inv.terms().search(&re).into_stream()?;
            while s.advance() { found.extend(std::str::from_utf8(s.key()).ok().map(str::to_string)); }
        }
        Ok(found.into_iter().collect())
    }
}

pub const SPANS: [&str; 10] = ["span_term", "span_multi", "span_near", "span_or", "span_not", "span_first", "span_containing", "span_within", "span_field_masking", "field_masking_span"];
fn span_boost(name: &str, body: &Value) -> Res<f32> {
    let o = object(body, name)?;
    if name == "span_term" && !o.contains_key("boost") { return o.values().next().and_then(Value::as_object).map_or(Ok(1.0), boost) }
    boost(o)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn node(at: &[(i64, i64)]) -> Node { Node { what: What::Any(vec![]), found: at.iter().map(|(start, end)| Span { start: *start, end: *end, width: 0 }).collect() } }
    fn found(near: fn(&[Node], i64, &mut Vec<Span>), nodes: &[Node], slop: i64) -> Vec<(i64, i64, i64)> { let mut out = vec![]; near(nodes, slop, &mut out); out.iter().map(|s| (s.start, s.end, s.width)).collect() }
    #[test]
    fn near() {
        let n = [node(&[(0, 1), (4, 5), (9, 10)]), node(&[(2, 3), (3, 4), (6, 7)])];
        assert_eq!(found(in_order, &n, 1), [(0, 3, 1), (4, 7, 1)]);
        assert_eq!(found(in_order, &n, 0), []);
        assert_eq!(found(any_order, &n, 0), [(3, 5, 2)]);
        assert_eq!(found(any_order, &n, 1), [(0, 3, 3), (2, 5, 3), (3, 5, 2), (4, 7, 3)]);
    }
}
