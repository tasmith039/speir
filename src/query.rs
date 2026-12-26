//! Elasticsearch query JSON → Tantivy query. Anything not understood is an error, never skipped.
use crate::asks::{Ask, Asks, Piece, Places};
use crate::dates;
use crate::error::{EsError, Res, token};
use crate::mapping::{self, FieldDef, Kind, Mapping, Precision, Type, Typed, unsigned};
use crate::index::Index;
use crate::intervals::{Intervals, Rule, Sieve, Where};
use crate::ip;
use crate::highlight::Highlight;
use crate::marks::{Find, Mark};
use crate::late::{Check, Late, When};
use crate::runtime::{self, Is};
use crate::look::Scan;
use crate::features::{WEIGHTS, Weighing};
use crate::near::{Around, FOUND};
use crate::nested::{Asked, Join, Nested, Place, Test};
use crate::places::Found;
use crate::places::PLACES;
use crate::ranges;
use crate::search::{Condition, Inner};
use crate::phrase::{Bm25, Phrase, Same};
use crate::scripts::Context;
use crate::regexp::{ANY, Flags, translate};
use crate::spans::{self, SPANS};
use levenshtein_automata::{DFA, Distance, LevenshteinAutomatonBuilder, SINK_STATE};
use serde_json::{Map, Value, json};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Bound;
use std::sync::Arc;
use crate::within::{self, InText, OfObjects, What};
use crate::zones::Zone;
use tantivy::query::*;
use tantivy::schema::{Field, IndexRecordOption};
use tantivy::{Searcher, Term};

pub type Q = Box<dyn Query>;
pub const MAX_CLAUSES: usize = 4096;

pub struct Ctx<'a> {
    pub index: &'a Arc<Index>,
    /// A query for the records that whoever asks may see, when that isn't all of them.
    pub only: Option<&'a Value>,
    pub mapping: &'a Arc<Mapping>,
    pub searcher: &'a Searcher,
    pub now: i64,
    /// Inside something that ignores scores, such as [filter].
    pub unscored: Cell<bool>,
    /// Work out the scores of what's in filters too, because those of named queries are to be shown.
    pub all_scores: Cell<bool>,
    /// Whether this is a filter, whatever the scores are for.
    pub filter: Cell<bool>,
    /// The queries that have a [_name].
    pub names: RefCell<Vec<(String, Q)>>,
    /// Those of the functions in a [function_score], which come after its own.
    pub functions: RefCell<Vec<(String, Q)>>,
    /// What to look for in the text of the records found, when that's to be shown.
    pub marks: RefCell<Option<Vec<Mark>>>,
    /// What went wrong while scoring, if anything did.
    pub failed: crate::score::Failed,
    /// The nested field whose objects are being searched.
    pub nested: Option<String>,
    /// The conditions on nested objects that have a [_name].
    pub tests: RefCell<Vec<Condition>>,
    /// The [inner_hits] asked for, when there are hits to show them with.
    pub inner: RefCell<Option<Vec<Inner>>>,
    pub around: Around,
}

pub fn none() -> Q { Box::new(EmptyQuery) }
pub fn all() -> Q { Box::new(AllQuery) }
pub fn constant(q: Q, score: f32) -> Q { if is_never(&q) { return q } if q.is::<AllQuery>() { return Box::new(Every(score)) } if q.is::<EmptyQuery>() { return Box::new(Nowhere) } if let Some((q, t)) = of_objects(&q) { return Box::new(OfObjects { candidates: q.into(), test: Test::Worth(Box::new(t), score) }) } match q.downcast::<Late>() { Ok(l) => Box::new(l.always(score)), Err(q) => Box::new(ConstScoreQuery::new(q, score)) } }
pub fn boosted(q: Q, boost: f32) -> Q { if boost == 1.0 || is_never(&q) { return q } if let Some(e) = q.downcast_ref::<Every>() { return Box::new(Every(e.0 * boost)) } if q.is::<EmptyQuery>() { return Box::new(Nowhere) } if let Some((q, t)) = of_objects(&q) { return Box::new(OfObjects { candidates: q.into(), test: t.boosted(boost) }) } match q.downcast::<Late>() { Ok(l) => Box::new(l.boosted(boost)), Err(q) => Box::new(BoostQuery::new(q, boost)) } }

/// Every record, with this score.
#[derive(Clone, Debug)]
struct Every(f32);
impl Query for Every { fn weight(&self, on: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> { ConstScoreQuery::new(Box::new(AllQuery), self.0).weight(on) } }
/// What a score for no records comes to.
#[derive(Clone, Debug)]
struct Nowhere;
impl Query for Nowhere { fn weight(&self, on: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> { EmptyQuery.weight(on) } }
/// For a query on nested objects that has parts: what finds the records that might match, and what tells for an object. `None`
/// for any other.
fn of_objects(q: &Q) -> Option<(Q, Test)> {
    fn has_some(q: &dyn Query) -> bool { q.is::<OfObjects>() || q.downcast_ref::<BooleanQuery>().is_some_and(|b| b.clauses().iter().any(|c| has_some(&*c.1))) }
    if has_some(&**q) { objects_in(&**q) } else { None }
}
pub fn objects_in(q: &dyn Query) -> Option<(Q, Test)> {
    if let Some(o) = q.downcast_ref::<OfObjects>() { return Some((o.candidates.box_clone(), o.test.clone())) }
    if q.is::<EmptyQuery>() || q.is::<Nowhere>() || q.is::<Never>() { return Some((none(), Test::Never)) }
    if q.is::<AllQuery>() { return Some((all(), Test::Always)) }
    if let Some(e) = q.downcast_ref::<Every>() { return Some((all(), Test::Worth(Box::new(Test::Always), e.0))) }
    let b = q.downcast_ref::<BooleanQuery>()?;
    let (mut must, mut tests, mut should, mut may) = (vec![], vec![], vec![], vec![]);
    for (occur, q) in b.clauses() {
        let (q, t) = objects_in(&**q)?;
        match occur { Occur::Must => { must.push((Occur::Must, q)); tests.push(t) } Occur::Should => { should.push(q); may.push(t) } Occur::MustNot => tests.push(Test::Not(Box::new(t))) }
    }
    if must.is_empty() && should.is_empty() { return Some((none(), Test::Never)) }
    let min = b.get_minimum_number_should_match().max(must.is_empty() as usize);
    if min > 0 { must.push((Occur::Must, any(should))) }
    tests.push(Test::AtLeast(min, may));
    Some((Box::new(BooleanQuery::new(must)), Test::Every(tests)))
}

/// What a query is called. Those on a field have it beside their other options.
pub fn names_of<'v>(name: &str, b: &'v Map<String, Value>) -> impl Iterator<Item = &'v Value> {
    let on_a_field = !["bool", "nested", "constant_score", "dis_max", "function_score", "boosting"].contains(&name) && (!name.starts_with("span_") || name == "span_term");
    b.get("_name").into_iter().chain(b.values().filter(move |_| on_a_field).filter_map(|v| v.get("_name")))
}

/// Matches nothing in this index, whatever is in it. Elasticsearch sees that beforehand and doesn't search such an index,
/// so nothing else in the request can fail there. The queries that come to this are the ones it does that for.
#[derive(Clone, Debug)]
struct Never;
impl Query for Never { fn weight(&self, on: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> { EmptyQuery.weight(on) } }
pub fn never() -> Q { Box::new(Never) }
pub fn is_never(q: &Q) -> bool { q.is::<Never>() }
pub fn any(mut qs: Vec<Q>) -> Q {
    match qs.len() { 0 => none(), 1 => qs.pop().unwrap(), _ => Box::new(BooleanQuery::with_minimum_required_clauses(qs.into_iter().map(|q| (Occur::Should, q)).collect(), 1)) }
}
pub fn best_of(mut qs: Vec<Q>, tie: f32) -> Q {
    if qs.len() > 1 && qs.iter().any(|q| of_objects(q).is_some()) && let Some((found, tests)) = qs.iter().map(|q| objects_in(&**q)).collect::<Option<(Vec<Q>, Vec<Test>)>>() { return Box::new(OfObjects { candidates: any(found).into(), test: Test::Best(tests, tie) }) }
    if qs.iter().all(|q| q.is::<EmptyQuery>() || q.is::<Nowhere>()) { return none() }
    match qs.len() { 0 => none(), 1 => qs.pop().unwrap(), _ => Box::new(DisjunctionMaxQuery::with_tie_breaker(qs, tie)) }
}

/// Give queries that read positions or columns the other conditions to check first. Scores are lost.
pub fn narrow(q: Q, within: Arc<dyn Query>) -> Result<Q, Q> {
    let both = |a: Arc<dyn Query>| -> Arc<dyn Query> { Arc::new(BooleanQuery::new(vec![(Occur::Must, a.box_clone()), (Occur::Must, within.box_clone())])) };
    if let Some(i) = q.downcast_ref::<Intervals>() { return Ok(Box::new(Intervals { rule: i.rule.clone(), scored: i.scored, within: Some(match &i.within { None => within.clone(), Some(w) => both(w.clone()) }) })) }
    if let Some(n) = q.downcast_ref::<Nested>() { return Ok(Box::new(Nested { candidates: both(n.candidates.clone()), ..n.clone() })) }
    if let Some(s) = q.downcast_ref::<Scan>() { return Ok(Box::new(Scan { candidates: both(s.candidates.clone()), look: s.look.clone() })) }
    Err(q)
}
/// All of these, the slow ones last.
fn narrowed(filters: Vec<Q>) -> Vec<Q> {
    let slow = |q: &Q| q.downcast_ref::<Intervals>().is_some() || q.downcast_ref::<Nested>().is_some() || q.downcast_ref::<Scan>().is_some();
    let (slow, mut rest): (Vec<Q>, Vec<Q>) = filters.into_iter().partition(slow);
    for q in slow {
        let within: Arc<dyn Query> = match rest.len() { 0 => { rest.push(q); continue } 1 => rest.pop().unwrap().into(), _ => Arc::new(BooleanQuery::new(rest.drain(..).map(|q| (Occur::Must, q)).collect())) };
        rest.push(narrow(q, within).unwrap_or_else(|q| q));
    }
    rest
}

/// What scoring needs to know about a field, counted the way Lucene does.
#[derive(Clone, Copy, Debug)]
struct FieldStats {
    /// Records with a word in the field. (Tantivy counts every record, which misjudges fields only some records have.)
    docs: u64,
    /// Treat every word as being in this many records. Spellings a typo might mean share one rarity, or a rare
    /// misspelling would outrank the word that was typed.
    shared: Option<u64>,
}
struct Stats<'a> { inner: &'a dyn Bm25StatisticsProvider, field: FieldStats }
impl Bm25StatisticsProvider for Stats<'_> {
    fn total_num_tokens(&self, f: Field) -> tantivy::Result<u64> { self.inner.total_num_tokens(f) }
    fn total_num_docs(&self) -> tantivy::Result<u64> { Ok(self.field.docs) }
    fn doc_freq(&self, t: &Term) -> tantivy::Result<u64> { Ok(self.field.shared.map_or_else(|| self.inner.doc_freq(t), Ok)?.min(self.field.docs)) }
}
/// A query on one field, scored with that field's statistics.
#[derive(Clone, Debug)]
struct Scored { q: Arc<dyn Query>, stats: FieldStats }
impl Query for Scored {
    fn weight(&self, scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> {
        match scoring {
            EnableScoring::Enabled { searcher, statistics_provider } => self.q.weight(EnableScoring::enabled_from_statistics_provider(&Stats { inner: statistics_provider, field: self.stats }, searcher)),
            off => self.q.weight(off),
        }
    }
}

struct Typos(DFA);
impl tantivy_fst::Automaton for Typos {
    type State = u32;
    fn start(&self) -> u32 { self.0.initial_state() }
    fn is_match(&self, s: &u32) -> bool { matches!(self.0.distance(*s), Distance::Exact(_)) }
    fn can_match(&self, s: &u32) -> bool { *s != SINK_STATE }
    fn accept(&self, s: &u32, b: u8) -> u32 { self.0.transition(*s, b) }
}

#[derive(Clone, Copy)]
pub struct Fuzzy { auto: Option<(usize, usize)>, edits: u8, prefix: usize, max_expansions: usize, transpositions: bool }
impl Fuzzy {
    pub fn parse(o: &Opts) -> Res<Option<Self>> {
        let get = |k: &str, d: usize| -> Res<usize> { o.get(k).map_or(Ok(d), |v| v.as_u64().map(|n| n as usize).ok_or_else(|| EsError::parse(format!("[{k}] must be a whole number")))) };
        let mut f = Fuzzy { auto: None, edits: 0, prefix: get("prefix_length", 0)?, max_expansions: get("max_expansions", 50)?, transpositions: o.get("fuzzy_transpositions").or(o.get("transpositions")).is_none_or(|v| v != false) };
        let Some(v) = o.get("fuzziness") else { return Ok(None) };
        let s = v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string());
        let bad = || EsError::parse(format!("failed to parse fuzziness [{s}]"));
        match s.strip_prefix("AUTO") {
            Some("") => f.auto = Some((3, 6)),
            Some(rest) => {
                let (a, b) = rest.strip_prefix(':').and_then(|r| r.split_once(',')).ok_or_else(bad)?;
                f.auto = Some((a.parse().map_err(|_| bad())?, b.parse().map_err(|_| bad())?));
            }
            None => { f.edits = s.parse().ok().filter(|n| *n <= 2).ok_or_else(bad)? }
        }
        Ok(Some(f))
    }
    fn edits_for(&self, word: &str) -> u8 {
        match self.auto { None => self.edits, Some((low, high)) => match word.chars().count() { n if n < low => 0, n if n < high => 1, _ => 2 } }
    }
}

pub type Opts<'v> = Map<String, Value>;

/// Queries that Elasticsearch has and Speir doesn't.
const ELSEWHERE: [&str; 11] = ["combined_fields", "common", "has_child", "has_parent", "parent_id", "percolate", "rule", "semantic", "shape", "text_expansion", "wrapper"];
/// The text of a word.
fn word_of(t: &Term) -> String { t.value().as_str().unwrap_or_default().to_string() }
/// A query that can't work on this index, though there's nothing wrong with how it's written.
/// Put the values that [terms] queries want from a field of another record in their place. `find` gets that record, by its index, id
/// and routing. When there isn't one, or it has none, there's nothing to match.
pub fn look_up_terms(v: &mut Value, found: &mut HashMap<String, Value>, find: &dyn Fn(&str, &str, Option<&str>) -> Res<Option<Value>>) -> Res<()> {
    match v {
        Value::Array(a) => a.iter_mut().try_for_each(|v| look_up_terms(v, found, find)),
        Value::Object(o) => {
            for (k, v) in o {
                // Those are the records and the values of someone else's.
                if ["script", "params", "doc", "docs"].contains(&k.as_str()) { continue }
                if k != "terms" || !v.is_object() { look_up_terms(v, found, find)?; continue }
                // An aggregation has objects too, such as [order], but none that say where a record is.
                for (_, l) in v.as_object_mut().into_iter().flatten().filter(|(_, l)| l.get("index").is_some() || l.get("path").is_some() && l.get("id").is_some()) {
                    let known = l.to_string();
                    if let Some(there) = found.get(&known) { *l = there.clone(); continue }
                    let wanted = l.as_object().into_iter().flatten();
                    let mut has: HashMap<&str, String> = HashMap::new();
                    for (k, v) in wanted {
                        if !["index", "id", "path", "routing"].contains(&k.as_str()) { return Err(EsError::new(400, "parsing_exception", format!("[terms] query does not support [{k}] within lookup element"))) }
                        if v.is_null() && k == "routing" { continue }
                        has.insert(k, mapping::plain_text(v).ok_or_else(|| EsError::new(400, "parsing_exception", format!("[terms] query does not support [{k}] within lookup element")))?);
                    }
                    let need = |k: &str| has.get(k).ok_or_else(|| EsError::bad(format!("[terms] query lookup element requires specifying the {k}.")));
                    let (index, id, path) = (need("index")?, need("id")?, need("path")?);
                    let mut values = vec![];
                    if let Some(record) = find(index, id, has.get("routing").map(String::as_str))? { values_in(&record, &path.split('.').collect::<Vec<_>>(), &mut values) }
                    let values = Value::Array(values);
                    found.insert(known, values.clone());
                    *l = values;
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}
/// What a record has at a path, whose parts can be together in one name.
fn values_in(v: &Value, path: &[&str], out: &mut Vec<Value>) {
    match v {
        Value::Null => {}
        Value::Array(a) => a.iter().for_each(|v| values_in(v, path, out)),
        Value::Object(o) if !path.is_empty() => if let Some((v, n)) = (1..=path.len()).find_map(|n| Some((o.get(&path[..n].join(".")).filter(|v| !v.is_null())?, n))) { values_in(v, &path[n..], out) },
        v => out.push(v.clone()),
    }
}
/// A mistake in a query that isn't the one of the request. It doesn't say then that it couldn't be made.
pub fn bare(e: EsError) -> EsError { match e.reason.strip_prefix("failed to create query: ") { Some(why) if e.kind == "query_shard_exception" => EsError { index: e.index.clone(), ..EsError::bad(why).alone() }, _ => e } }
pub fn cant(why: String) -> EsError { EsError::new(400, "query_shard_exception", format!("failed to create query: {why}")) }

pub fn too_many() -> EsError { EsError::new(400, "too_many_clauses", format!("maxClauseCount is set to {MAX_CLAUSES}")) }

/// A query without its name, or without its boost, which is in the query or in what it says of its field.
pub fn without(q: &mut Value, what: &str) {
    let Some(body) = q.as_object_mut().and_then(|o| o.values_mut().next()?.as_object_mut()) else { return };
    body.shift_remove(what);
    if body.len() == 1 && let Some(field) = body.values_mut().next().and_then(Value::as_object_mut) { field.shift_remove(what); }
}
/// What's left of a query for a `pinned` one, which takes no notice of its boost. That of a single filter is 0.
fn scored(mut q: Value) -> Value {
    without(&mut q, "boost");
    let Some(b) = q["bool"].as_object() else { return q };
    let clauses = |k: &str| match b.get(k) { Some(Value::Array(a)) => a.iter().collect(), Some(one) if one.is_object() => vec![one], _ => vec![] };
    let [must, should, mut filter, not] = ["must", "should", "filter", "must_not"].map(clauses);
    filter.dedup();
    let one = match (must.as_slice(), should.as_slice(), filter.as_slice(), not.as_slice()) { ([q], [], [], []) | ([], [q], [], []) => scored((*q).clone()), ([], [], [q], []) => json!({"constant_score": {"filter": q}}), _ => return q };
    match b.get("_name") { Some(n) => json!({"bool": {"must": [one], "_name": n}}), None => one }
}
/// How many [should] clauses of a [bool] must match. At least one when nothing else has to, even if asked for 0.
pub fn at_least(o: &Opts, should: usize, required: bool) -> Res<usize> {
    let min = o.get("minimum_should_match").map_or(Ok(0), |v| min_should_match(v, should))?;
    // With nothing but [must_not], there's nothing it could be about.
    Ok(match (should, required) { (0, false) => 0, (_, false) => min.max(1), _ => min })
}
pub fn check(o: &Opts, query: &str, allowed: &[&str]) -> Res<()> {
    match o.keys().find(|k| !allowed.contains(&k.as_str()) && !["boost", "_name"].contains(&k.as_str())) {
        Some(k) => Err(EsError::parse(format!("[{query}] query does not support [{k}] in Speir"))),
        // These say that there's none, or no limit. (What's looked for says more about it later.)
        None => match o.iter().find(|(k, v)| v.is_null() && query != "range" && !["must", "filter", "should", "must_not", "minimum_should_match", "query", "value"].contains(&k.as_str())) {
            Some((k, _)) => Err(EsError::parse(format!("[{query}] unknown token [VALUE_NULL] after [{k}]"))),
            None => Ok(()),
        },
    }
}
pub fn boost(o: &Opts) -> Res<f32> {
    o.get("boost").map_or(Ok(1.0), |b| b.as_f64().filter(|b| *b >= 0.0).map(|b| b as f32).ok_or_else(|| EsError::parse("[boost] must be a number that isn't negative")))
}
pub fn object<'v>(v: &'v Value, query: &str) -> Res<&'v Opts<'v>> { v.as_object().ok_or_else(|| EsError::parse(format!("[{query}] query malformed, expected an object"))) }
pub fn text(v: &Value, query: &str) -> Res<String> {
    match v { Value::String(s) => Ok(s.clone()), Value::Number(_) | Value::Bool(_) => Ok(v.to_string()), _ => Err(EsError::parse(format!("[{query}] needs a single value, got {v}"))) }
}

/// `{"field": {opts}}` or the short form `{"field": value}`, which becomes `{key: value}`.
pub fn field_body(v: &Value, query: &str, key: &str) -> Res<(String, Opts<'static>)> {
    let o = object(v, query)?;
    let mut entries = o.iter().filter(|(k, _)| !["boost", "_name"].contains(&k.as_str()));
    let (Some((field, body)), None) = (entries.next(), entries.next()) else { return Err(EsError::parse(format!("[{query}] query needs exactly one field"))) };
    let mut opts = match body { Value::Object(b) => b.clone(), other => Map::from_iter([(key.to_string(), other.clone())]) };
    if let Some(b) = o.get("boost") { opts.insert("boost".into(), b.clone()); }
    Ok((field.clone(), opts))
}

/// "2", 2, "-1", "75%", "-25%"
pub fn min_should_match(v: &Value, clauses: usize) -> Res<usize> {
    let s = v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string());
    let bad = || EsError::parse(format!("Speir doesn't support minimum_should_match [{s}]"));
    // "3<90% 25<-3": up to 3, all of them. Up to 25, 90%. Above that, all but 3.
    if s.contains('<') {
        let mut rule = None;
        for part in s.replace(" <", "<").replace("< ", "<").split_whitespace() {
            let (above, then) = part.split_once('<').ok_or_else(bad)?;
            if clauses as i64 <= above.parse::<i64>().map_err(|_| bad())? { break }
            rule = Some(then.to_string());
        }
        return rule.map_or(Ok(clauses), |r| min_should_match(&json!(r), clauses));
    }
    let n = match s.trim().strip_suffix('%') {
        Some(p) => { let p: i64 = p.parse().map_err(|_| bad())?; let part = clauses as i64 * p.abs() / 100; if p < 0 { clauses as i64 - part } else { part } }
        None => { let n: i64 = s.trim().parse().map_err(|_| bad())?; if n < 0 { clauses as i64 + n } else { n } }
    };
    Ok(n.max(0) as usize)
}

/// Add text to a regular expression, to be matched as it is or in either case.
pub fn regex_literal(s: &str, any_case: bool, out: &mut String) {
    for c in s.chars() {
        let mut forms = vec![c];
        if any_case { forms.extend(c.to_lowercase().chain(c.to_uppercase())); forms.sort(); forms.dedup() }
        if forms.len() > 1 { out.push('[') }
        for c in &forms { if c.is_ascii() && !c.is_ascii_alphanumeric() { out.push_str(&format!("\\x{{{:x}}}", *c as u32)) } else { out.push(*c) } }
        if forms.len() > 1 { out.push(']') }
    }
}
/// A mistake in a field's part of a query, when mistakes are to be left out. What Speir can't do stays an error.
pub fn lenient(q: Res<Q>, on: bool) -> Res<Q> { match q { Err(e) if on && e.status < 500 && !e.reason.contains("Speir") => Ok(none()), q => q } }
/// What a `prefix`, `wildcard` or `regexp` may have besides its text.
pub fn check_like(o: &Opts, kind: &str) -> Res<()> {
    check(o, kind, if kind == "regexp" { &["value", "case_insensitive", "rewrite", "flags", "max_determinized_states"] } else { &["value", "case_insensitive", "rewrite"] })?;
    for (k, v) in o {
        // The rest changes scores, or which patterns are too much for Elasticsearch.
        let fine = match k.as_str() { "rewrite" => v == "constant_score" || v == "constant_score_blended", "flags" => v.as_str().is_some_and(|f| f.eq_ignore_ascii_case("ALL")), "max_determinized_states" => v.as_u64().is_some_and(|n| n >= 10_000), _ => true };
        if !fine { return Err(EsError::unsupported(format!("[{k}: {v}] in [{kind}]"))) }
    }
    Ok(())
}
pub fn any_case(o: &Opts) -> Res<bool> { o.get("case_insensitive").map_or(Ok(false), |v| v.as_bool().ok_or_else(|| EsError::parse("[case_insensitive] must be true or false"))) }

impl<'a> Ctx<'a> {
    pub fn new(index: &'a Arc<Index>, mapping: &'a Arc<Mapping>, searcher: &'a Searcher, only: Option<&'a Value>) -> Self { Ctx { index, only, mapping, searcher, now: chrono::Utc::now().timestamp_millis(), unscored: Cell::new(false), all_scores: Cell::new(false), filter: Cell::new(false), names: RefCell::default(), functions: RefCell::default(), marks: RefCell::new(None), failed: Default::default(), nested: None, tests: RefCell::default(), inner: RefCell::default(), around: Around::default() } }
    /// Build something whose score isn't used.
    pub fn filtering<T>(&self, build: impl FnOnce() -> T) -> T {
        let before = self.unscored.replace(!self.all_scores.get());
        let filter = self.filter.replace(true);
        let out = build();
        self.unscored.set(before);
        self.filter.set(filter);
        out
    }

    /// Build something whose [inner_hits] aren't shown.
    pub fn alone<T>(&self, build: impl FnOnce() -> T) -> T {
        let before = self.inner.take();
        let out = build();
        self.inner.replace(before);
        out
    }

    pub fn query(&self, v: &Value) -> Res<Q> {
        let o = object(v, "query")?;
        let mut it = o.iter();
        let (Some((name, body)), None) = (it.next(), it.next()) else { return Err(EsError::parse("[query] malformed, it needs exactly one query name")) };
        // Only a [bool] right in a filter leaves out what's optional.
        let filter = self.filter.get();
        if !["bool", "constant_score", "query_string", "simple_query_string"].contains(&name.as_str()) { self.filter.set(false) }
        let built = self.taking(|| self.one(name, body));
        crate::analysis::scripted::wrong().map_err(crate::scripts::in_query)?;
        self.filter.set(filter);
        let (q, marks) = built?;
        self.put(|| {
            let marks = self.together(&q, marks);
            let boost = || body.get("boost").or_else(|| body.as_object()?.values().find_map(|v| v.get("boost"))).is_some_and(|b| b.as_f64() != Some(1.0));
            match name.as_str() {
                "function_score" => vec![Mark::Under(q.box_clone().into(), marks)],
                "constant_score" if !filter => vec![Mark::Part(q.box_clone().into(), marks)],
                "boosting" => vec![Mark::Part(q.box_clone().into(), marks)],
                _ if boost() => self.apart(&q, marks),
                _ => marks,
            }
        });
        // What was found by the objects of a nested field has no name in Elasticsearch's answer.
        let nameless = name == FOUND && body["n"].as_u64().and_then(|n| self.around.near.get(n as usize)).is_some_and(|b| b.as_ref().is_ok_and(|b| b.nested()));
        if let Some(b) = body.as_object().filter(|_| !nameless) && self.nested.is_none() {
            for n in names_of(name, b) {
                self.names.borrow_mut().push((text(n, "_name")?, q.box_clone()));
            }
            if name == "function_score" { self.names.borrow_mut().append(&mut self.functions.borrow_mut()) }
        }
        Ok(q)
    }

    fn one(&self, name: &str, body: &Value) -> Res<Q> {
        if let Some(q) = self.metadata(name, body)? { return Ok(q) }
        match name {
            "match_all" => { let o = object(body, name)?; check(o, name, &[])?; Ok(constant(all(), boost(o)?)) }
            "match_none" => Ok(never()),
            "bool" => self.bool(body),
            "term" => {
                let (field, o) = field_body(body, name, "value")?;
                check(&o, name, &["value", "case_insensitive"])?;
                let v = o.get("value").ok_or_else(|| EsError::parse("[term] query needs a [value]"))?;
                let Some(f) = self.lookup(&field, name)? else { return Ok(never()) };
                if any_case(&o)? {
                    self.need_words(&f, name)?;
                    let mut re = String::new();
                    self.literal(&f, &self.normal(&f, &text(v, name)?), true, &mut re);
                    return Ok(constant(self.pattern(&f, &re, name, None)?, boost(&o)?));
                }
                Ok(boosted(self.term(&f, v)?, boost(&o)?))
            }
            "terms" => self.terms(body),
            "range" => self.range(body),
            "exists" => {
                let o = object(body, name)?;
                check(o, name, &["field"])?;
                let f = text(o.get("field").unwrap_or(&Value::Null), name)?;
                if f.contains('*') { return Err(EsError::unsupported("wildcards in [exists]")) }
                if !self.mapping.has(&f) { return Ok(never()) }
                Ok(constant(self.exists(&f)?, boost(o)?))
            }
            "ids" => {
                let o = object(body, name)?;
                check(o, name, &["values"])?;
                let field = self.searcher.schema().get_field(mapping::ID)?;
                let ids = o.get("values").and_then(Value::as_array).ok_or_else(|| EsError::parse("[ids] query needs [values]"))?;
                let most = self.mapping.limit("max_result_window");
                if ids.len() > most { return Err(cant(format!("Too many ids specified, allowed max result window is [{most}]"))) }
                if ids.is_empty() { return Ok(never()) }
                Ok(constant(Box::new(TermSetQuery::new(ids.iter().map(|v| Ok(Term::from_field_text(field, &text(v, name)?))).collect::<Res<Vec<_>>>()?)), boost(o)?))
            }
            "match" => {
                let (field, o) = field_body(body, name, "query")?;
                check(&o, name, &["query", "operator", "minimum_should_match", "fuzziness", "prefix_length", "max_expansions", "fuzzy_transpositions", "zero_terms_query", "lenient", "analyzer", "auto_generate_synonyms_phrase_query"])?;
                let Some(f) = self.lookup(&field, name)? else { return Ok(none()) };
                Ok(boosted(self.match_field(&f, &o)?, boost(&o)?))
            }
            "match_phrase" => {
                let (field, o) = field_body(body, name, "query")?;
                check(&o, name, &["query", "slop", "zero_terms_query", "analyzer"])?;
                let Some(f) = self.lookup(&field, name)? else { return Ok(none()) };
                Ok(boosted(self.phrase(&f, &o, false)?, boost(&o)?))
            }
            "match_phrase_prefix" => {
                let (field, o) = field_body(body, name, "query")?;
                check(&o, name, &["query", "slop", "max_expansions", "zero_terms_query", "analyzer"])?;
                let Some(f) = self.lookup(&field, name)? else { return Ok(none()) };
                Ok(boosted(self.phrase(&f, &o, true)?, boost(&o)?))
            }
            "match_bool_prefix" => {
                let (field, o) = field_body(body, name, "query")?;
                check(&o, name, &["query", "operator", "minimum_should_match", "analyzer"])?;
                let Some(f) = self.lookup(&field, name)? else { return Ok(none()) };
                Ok(boosted(self.bool_prefix(&f, &o)?, boost(&o)?))
            }
            "multi_match" => self.multi_match(body),
            "function_score" => self.function_score(body),
            "boosting" => self.boosting(body),
            "more_like_this" => self.more_like_this(body),
            "query_string" => self.query_string(body),
            "simple_query_string" => self.simple_query_string(body),
            "prefix" | "wildcard" | "regexp" => {
                let (field, mut o) = field_body(body, name, "value")?;
                if name == "wildcard" && let Some(w) = o.remove("wildcard") { o.insert("value".into(), w); }
                check_like(&o, name)?;
                let any_case = any_case(&o)?;
                let pattern = text(o.get("value").unwrap_or(&Value::Null), name)?;
                match name { "regexp" => self.short(&pattern, "regex", "Regexp Query request")?, "prefix" => self.short(&pattern, "prefix", "Prefix Query request")?, _ => {} }
                let Some(f) = self.lookup(&field, name)? else { return Ok(if name == "regexp" { none() } else { never() }) };
                let pattern = self.normal(&f, &pattern);
                Ok(boosted(self.like(&f, name, &pattern, any_case)?, boost(&o)?))
            }
            "fuzzy" => {
                let (field, mut o) = field_body(body, name, "value")?;
                check(&o, name, &["value", "fuzziness", "prefix_length", "max_expansions", "transpositions"])?;
                o.entry("fuzziness").or_insert("AUTO".into());
                let Some(f) = self.lookup(&field, name)? else { return Ok(never()) };
                self.need_words(&f, name)?;
                if f.key.is_some() { return Err(EsError::new(400, "query_shard_exception", "failed to create query: [fuzzy] queries are not currently supported on keyed [flattened] fields.")) }
                Ok(boosted(self.fuzzy_word(&f, &self.normal(&f, &text(o.get("value").unwrap_or(&Value::Null), name)?), &Fuzzy::parse(&o)?.unwrap())?, boost(&o)?))
            }
            "constant_score" => {
                let o = object(body, name)?;
                check(o, name, &["filter"])?;
                let filter = o.get("filter").ok_or_else(|| EsError::parse("[constant_score] requires a [filter]"))?;
                Ok(constant(self.filtering(|| self.query(filter))?, boost(o)?))
            }
            "dis_max" => {
                let o = object(body, name)?;
                check(o, name, &["queries", "tie_breaker"])?;
                let qs = o.get("queries").and_then(Value::as_array).ok_or_else(|| EsError::parse("[dis_max] requires [queries]"))?;
                Ok(boosted(best_of(qs.iter().map(|q| self.query(q).map(|q| if is_never(&q) { none() } else { q })).collect::<Res<_>>()?, o.get("tie_breaker").and_then(Value::as_f64).unwrap_or(0.0) as f32), boost(o)?))
            }
            "intervals" => self.intervals(body),
            span if SPANS.contains(&span) => self.spans(span, body),
            "nested" => self.nested(body),
            place if PLACES.contains(&place) => Ok(self.place(name, body)?.map_or_else(never, |f| if self.outside(&f.field) { none() } else { f.query() })),
            w if WEIGHTS.contains(&w) => Ok(self.weighing(name, body)?.map_or_else(none, Weighing::query)),
            "knn" => Ok(self.knn(body)?.map_or_else(none, |f| if self.unscored.get() { f.candidates } else { boosted(f.candidates, f.score) })),
            "dense_vector" => Ok(self.by_vector(body)?.map_or_else(none, Found::query)),
            "pinned" => self.pinned(body),
            FOUND => self.found_before(body),
            "script" => self.script(body),
            "script_score" => self.script_score(body),
            "terms_set" => self.terms_set(body),
            other if ELSEWHERE.contains(&other) => Err(EsError::parse(format!("Speir doesn't support the [{other}] query"))),
            other => Err(EsError::parse(format!("unknown query [{other}]"))),
        }
    }

    /// Words that look like this: a `prefix`, `wildcard` or `regexp`. Each match scores 1.
    pub fn like(&self, f: &FieldDef, query: &str, pattern: &str, any_case: bool) -> Res<Q> {
        self.need_words(f, query)?;
        if f.key.is_some() && query != "prefix" { return Err(cant(format!("[{query}] queries are not currently supported on keyed [flattened] fields."))) }
        let re = self.like_pattern(f, query, pattern, any_case)?;
        let word = match query { "wildcard" => !any_case && !pattern.contains(['*', '?', '\\']), "regexp" => !any_case && !pattern.contains(|c: char| c.is_ascii_punctuation()), _ => false };
        Ok(constant(self.pattern(f, &re, query, word.then_some(pattern))?, 1.0))
    }
    /// A `prefix`, `wildcard` or `regexp` as a regular expression.
    pub fn like_pattern(&self, f: &FieldDef, query: &str, pattern: &str, any_case: bool) -> Res<String> {
        let mut re = String::new();
        match query {
            "prefix" => { self.literal(f, pattern, any_case, &mut re); re.push_str(ANY); re.push('*') }
            "wildcard" => {
                let mut chars = pattern.chars();
                while let Some(c) = chars.next() {
                    match c { '*' => { re.push_str(ANY); re.push('*') } '?' => re.push_str(ANY), '\\' => regex_literal(&chars.next().unwrap_or('\\').to_string(), any_case, &mut re), c => regex_literal(&c.to_string(), any_case, &mut re) }
                }
            }
            _ => re = translate(pattern, Flags::ALL, any_case)?,
        }
        Ok(re)
    }

    /// A field by name. An unmapped field matches nothing, as in Elasticsearch; an object is an error.
    pub fn lookup(&self, name: &str, query: &str) -> Res<Option<Arc<FieldDef>>> {
        if name.contains('*') { return Err(EsError::unsupported(format!("wildcards in field names ([{name}] in [{query}])"))) }
        // Nested objects are records of their own: their fields are only found from inside [nested], and nothing else is.
        let f = self.mapping.field(name);
        if let Some(f) = f.as_ref().filter(|f| f.made.is_some() && self.nested.is_some()) { return Err(runtime::inside_nested(f)) }
        if let Some(f) = f.as_ref().filter(|f| f.kind() == Kind::Completion) { return Err(EsError::unsupported(format!("[{query}] on the [completion] field [{}]; it has the [completion] suggester for it", f.path))) }
        if self.marking() && self.nested.is_some() && f.as_ref().is_some_and(|f| f.nested != self.nested) { return Err(EsError::unsupported(format!("[highlight] with a query on [{name}] in [nested], which isn't in those objects"))) }
        Ok(f.filter(|f| self.nested.is_none() || f.nested == self.nested))
    }
    /// Whether a field is in nested objects that aren't being searched. Nothing is found in it then, though Elasticsearch
    /// does show it in `highlight`.
    pub fn outside(&self, f: &FieldDef) -> bool { f.nested != self.nested }
    /// A keyword as its field's normalizer leaves it.
    pub fn normal(&self, f: &FieldDef, s: &str) -> String { match &f.ty { Type::Keyword { normalizer: Some(n), .. } => self.mapping.analyzers.normalize(n, s), _ => s.into() } }
    /// A word of a field as a regular expression. In either case or not, the key it's under has to be right.
    fn literal(&self, f: &FieldDef, s: &str, any_case: bool, out: &mut String) { regex_literal(&f.word(""), false, out); regex_literal(s, any_case, out) }
    /// Queries on what isn't a field of the record itself.
    pub fn metadata(&self, query: &str, body: &Value) -> Res<Option<Q>> {
        let Some(o) = body.as_object() else { return Ok(None) };
        let (field, value, boost_in) = if query == "exists" { (o.get("field").and_then(Value::as_str).unwrap_or_default(), None, o) } else {
            let Some((field, v)) = o.iter().find(|(k, _)| k.starts_with('_') && mapping::METADATA.contains(&k.as_str())) else { return Ok(None) };
            (field.as_str(), Some(v.as_object().and_then(|v| ["value", "query", "wildcard"].iter().find_map(|k| v.get(*k))).unwrap_or(v)), v.as_object().unwrap_or(o))
        };
        if !mapping::METADATA.contains(&field) || [mapping::IGNORED, mapping::ROUTING].contains(&field) { return Ok(None) }
        let values = || -> Res<Vec<String>> { match (query, value) { ("terms", Some(Value::Array(a))) => a.iter().map(|v| text(v, query)).collect(), (_, Some(v)) => Ok(vec![text(v, query)?]), _ => Ok(vec![]) } };
        if let Some(v) = value.and(body.as_object()).and_then(|o| o.values().next()?.as_object()) { check(v, query, &["value", "query", "wildcard"])? }
        let nothing = || if query == "match" { none() } else { never() };
        let q = match (field, query) {
            (mapping::ID | "_index" | mapping::VERSION | mapping::SEQ, "exists") => all(),
            (mapping::ID, "term" | "terms" | "match") => { let f = self.searcher.schema().get_field(mapping::ID)?; Box::new(TermSetQuery::new(values()?.iter().map(|v| Term::from_field_text(f, v)).collect::<Vec<_>>())) }
            ("_index", "term" | "terms" | "match") => { let named = values()?; if named.iter().any(|v| self.index.is_called(|n| crate::search::glob(v, n))) { all() } else { nothing() } }
            ("_index", "prefix") => { let start = values()?.remove(0); if self.index.is_called(|n| n.starts_with(&start)) { all() } else { nothing() } }
            ("_index", "wildcard") => { let pattern = values()?.remove(0); if self.index.is_called(|n| crate::search::glob(&pattern, n)) { all() } else { nothing() } }
            (mapping::SOURCE | mapping::VERSION, _) => return Err(EsError::new(400, "query_shard_exception", format!("failed to create query: The {field} field is not searchable"))),
            _ => return Err(EsError::unsupported(format!("[{query}] on [{field}]"))),
        };
        Ok(Some(constant(q, boost(boost_in)?)))
    }
    /// Records that have a value for a field, or for one of the fields in an object.
    pub fn exists(&self, name: &str) -> Res<Q> {
        if self.nested.is_some() { return self.of_object(&json!({"exists": {"field": name}})) }
        let q = self.has(name)?;
        self.put(|| vec![Mark::There(self.mapping.field(name).map_or_else(|| format!("{name}."), |f| f.path.clone()), q.box_clone().into())]);
        Ok(q)
    }
    /// Whether there's something in a field can't be asked of all of them.
    fn may_exist(&self, name: &str) -> Res<()> {
        let inside = format!("{name}.");
        if self.mapping.fields().any(|f| matches!(f.ty, Type::Features { sparse: false, .. }) && (f.path == name || f.path.starts_with(&inside))) || self.mapping.field(name).is_some_and(|f| matches!(f.ty, Type::Features { sparse: false, .. })) { return Err(cant("[rank_features] fields do not support [exists] queries".into())) }
        Ok(())
    }
    pub fn has(&self, name: &str) -> Res<Q> {
        self.may_exist(name)?;
        let (own, inside) = (self.mapping.field(name), format!("{name}."));
        let made: Vec<_> = self.mapping.runtime().filter(|f| f.path == name || own.is_none() && f.path.starts_with(&inside)).map(|f| (f.clone(), Is::Any)).collect();
        if !made.is_empty() {
            let made = self.asking_one(made)?;
            return Ok(if own.is_none() && self.mapping.fields().any(|f| f.path.starts_with(&inside)) { any(vec![self.raw_term(mapping::FIELDS, name)?, made]) } else { made })
        }
        let Some(f) = own else { return self.raw_term(mapping::FIELDS, name) };
        if f.ty == Type::Binary && (f.doc_values || f.stored) && f.nested == self.nested { return self.raw_term(mapping::FIELDS, &f.path) }
        let Some(slot) = f.slot.as_deref().filter(|_| f.nested == self.nested) else { return Ok(none()) };
        if f.key.is_none() { return self.raw_term(mapping::FIELDS, &f.path) }
        // Every word that starts with the key.
        let field = self.searcher.schema().get_field(slot)?;
        let word = |s: String| Term::from_field_text(field, &s);
        let start = f.word("");
        Ok(Box::new(RangeQuery::new(Bound::Included(word(start.clone())), Bound::Excluded(word(start.trim_end_matches('\0').to_string() + "\x01")))))
    }
    fn pattern(&self, f: &FieldDef, re: &str, query: &str, word: Option<&str>) -> Res<Q> {
        self.mark(f, || word.map_or_else(|| Find::Like(re.into(), match query { "prefix" | "match_bool_prefix" => "prefix", "regexp" => "regexp", _ => "wildcard" }), |w| Find::Only(w.into())));
        if f.made.is_some() { return self.asking(f, Is::like(re, query)?) }
        if self.outside(f) { return Ok(none()) }
        if self.nested.is_some() {
            let (field, like) = (self.slot(f)?, Arc::new(tantivy_fst::Regex::new(re).map_err(|e| EsError::parse(format!("[{query}] can't use this pattern: {e}")))?));
            let objects = self.mapping.objects_slot(f).unwrap_or_default().to_string();
            let test = if let Type::Text { .. } = f.ty { Test::Look(Arc::new(InText { field, spans: f.sides[0].clone(), what: What::Like(like.clone()), bm25: None }), objects, 1.0) } else { Test::Like(Place { values: f.slot()?.into(), objects }, field, like.clone()) };
            return Ok(Box::new(OfObjects { candidates: Arc::new(RegexQuery::from_regex(like, field)), test }))
        }
        Ok(Box::new(RegexQuery::from_pattern(re, self.slot(f)?).map_err(|e| EsError::parse(format!("[{query}] can't use this pattern: {e}")))?))
    }
    pub fn slot(&self, f: &FieldDef) -> Res<Field> { Ok(self.searcher.schema().get_field(f.slot()?)?) }
    /// The same for those who only want the values that a query has for a field. For a runtime field, it isn't the place of anything.
    fn place_of(&self, f: &FieldDef) -> Res<Field> { if f.made.is_some() { Ok(Field::from_field_id(0)) } else { self.slot(f) } }
    /// The field with the lengths of this one's texts.
    pub fn lengths(&self, f: &FieldDef) -> Res<Field> { Ok(self.searcher.schema().get_field(match &f.lengths { Some(l) => l, None => f.slot()? })?) }
    fn need_words(&self, f: &FieldDef, query: &str) -> Res<()> {
        if f.has_words() || f.ty == Type::Binary { return Ok(()) }
        Err(EsError::new(400, "query_shard_exception", format!("failed to create query: Can only use {query} queries on {} fields - not on [{}] which is {}of type [{}]", if ["regexp", "fuzzy"].contains(&query) { "keyword and text" } else { "keyword, text and wildcard" }, f.path, if f.made.is_some() { "a runtime field " } else { "" }, f.type_name())))
    }
    fn raw_term(&self, field: &str, v: &str) -> Res<Q> {
        Ok(Box::new(TermQuery::new(Term::from_field_text(self.searcher.schema().get_field(field)?, v), IndexRecordOption::Basic)))
    }
    pub fn scored(&self, f: &FieldDef, shared: Option<u64>, q: Q) -> Res<Q> { Ok(Box::new(Scored { q: q.into(), stats: FieldStats { docs: self.docs_with(f)?, shared } })) }
    /// How many records have the field.
    fn docs_with(&self, f: &FieldDef) -> Res<u64> {
        let names = self.searcher.schema().get_field(mapping::FIELDS)?;
        let count = |name: &str| self.searcher.doc_freq(&Term::from_field_text(names, name));
        let path = f.parent.as_ref().filter(|_| f.key.is_some()).unwrap_or(&f.path);
        Ok(count(path)?.saturating_sub(count(&mapping::wordless(path))?).max(1))
    }
    pub fn word(&self, f: &FieldDef, w: &str) -> Res<Q> { self.same(f, &[w.into()]) }
    /// Any of these words, as if they were the same one.
    fn same(&self, f: &FieldDef, words: &[String]) -> Res<Q> {
        self.mark(f, || Find::Words(words.to_vec()));
        if self.outside(f) { return Ok(none()) }
        let slot = self.slot(f)?;
        if f.is_plain() && words.len() > 1 && !self.unscored.get() { return Err(EsError::unsupported(format!("synonyms in a search in [{}] of type [match_only_text]", f.path))) }
        if self.nested.is_some() { let q = self.in_objects(f, words.iter().map(|w| Term::from_field_text(slot, &f.word(w))).collect(), None)?; return Ok(if f.unranked() { constant(q, 1.0) } else { q }) }
        let q = self.counted(f, words.iter().map(|w| Term::from_field_text(slot, &f.word(w))).collect())?;
        if f.unranked() { Ok(constant(q, 1.0)) } else { self.scored(f, None, q) }
    }
    /// Objects with any of these words, as if they were the same one. `shared` is how many to count as having it, if that isn't
    /// how many do.
    fn in_objects(&self, f: &FieldDef, words: Vec<Term>, shared: Option<u64>) -> Res<Q> {
        let candidates: Arc<dyn Query> = Arc::new(TermSetQuery::new(words.iter().cloned()));
        let objects = self.mapping.objects_slot(f).unwrap_or_default().to_string();
        let scored = !self.unscored.get() && !f.unranked();
        let having = if !scored { 0 } else { match shared { Some(n) => n, None => words.iter().map(|w| self.objects_with(f, w)).collect::<Res<Vec<_>>>()?.into_iter().max().unwrap_or(0) } };
        let test = if let Type::Text { .. } = f.ty {
            let bm25 = if scored { let (docs, tokens) = self.object_words(f)?; Some(Bm25::of(docs, tokens, [having.min(docs)])) } else { None };
            Test::Look(Arc::new(InText { field: self.slot(f)?, spans: f.sides[0].clone(), what: What::Words(words), bm25 }), objects, 1.0)
        } else {
            let test = Test::Words(Place { values: f.slot()?.into(), objects }, words.iter().map(word_of).collect());
            if scored { Test::Worth(Box::new(test), self.rarity(f, having)?) } else { test }
        };
        Ok(Box::new(OfObjects { candidates, test }))
    }
    /// How many objects have a word.
    fn objects_with(&self, f: &FieldDef, word: &Term) -> Res<u64> {
        let (Some(slot), Some(objects)) = (f.slot.as_deref(), self.mapping.objects_slot(f)) else { return Ok(0) };
        let mut n = 0;
        for r in self.searcher.segment_readers() { n += if let Type::Text { .. } = f.ty { within::having(r, &f.sides[0], word)? } else { crate::nested::having(r, slot, objects, word)? } }
        Ok(n)
    }
    /// How many objects have words in a text field, and how many they have together.
    fn object_words(&self, f: &FieldDef) -> Res<(u64, u64)> {
        let (field, mut docs, mut tokens) = (self.slot(f)?, 0, 0);
        for r in self.searcher.segment_readers() {
            let found = self.index.once(self.searcher, r, &f.sides[0], || Ok((within::having_any(r, &f.sides[0])?, r.inverted_index(field)?.total_num_tokens())))?;
            (docs, tokens) = (docs + found.0, tokens + found.1);
        }
        Ok((docs.max(1), tokens))
    }
    /// A query on the objects being searched, as one that can be part of others.
    fn of_object(&self, q: &Value) -> Res<Q> { let (q, test) = self.one_object_test(q, 1.0)?; Ok(Box::new(OfObjects { candidates: q.into(), test })) }

    /// Words of a text field that count as one, by how often they are in a record. To be put in `scored`.
    fn counted(&self, f: &FieldDef, mut words: Vec<Term>) -> Res<Q> {
        if words.len() == 1 && f.lengths.is_none() { return Ok(Box::new(TermQuery::new(words.remove(0), IndexRecordOption::WithFreqs))) }
        Ok(Box::new(Same { field: self.slot(f)?, lengths: self.lengths(f)?, words }))
    }

    /// The field's exact value for a query. `Ok(None)` when no record could ever hold it, such as 4.5 in a `long`.
    pub fn value_term(&self, f: &FieldDef, v: &Value) -> Res<Option<Term>> {
        let field = self.place_of(f)?;
        if let Type::Text { .. } = f.ty { return Ok(Some(Term::from_field_text(field, &text(v, "term")?))) }
        if let Type::Int { .. } | Type::Unsigned = f.ty && let Some(n) = v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok())) && (n.fract() != 0.0 || n < 0.0 && f.ty == Type::Unsigned) { return Ok(None) }
        let typed = self.mapping.convert(&f.asked(), v).map_err(|e| EsError::new(400, "query_shard_exception", format!("failed to create query: {}", e.reason)))?;
        Ok(typed.map(|t| match t { Typed::Str(s) => Term::from_field_text(field, &f.word(&s)), Typed::Int(n) => Term::from_field_i64(field, n), Typed::Float(n) => Term::from_field_f64(field, n) }))
    }

    /// The first and last instant of a date in a query: a day means the whole day. In what the field holds,
    /// milliseconds or nanoseconds.
    pub fn moment(&self, formats: &[dates::Format], nanos: bool, v: &Value) -> Res<(Bound<i64>, Bound<i64>)> {
        let at = |up: bool| self.instant(formats, nanos, v, up, false, None);
        Ok((Bound::Included(at(false)?), Bound::Included(at(true)?)))
    }
    pub fn instant(&self, formats: &[dates::Format], nanos: bool, v: &Value, up: bool, as_text: bool, zone: Option<&Zone>) -> Res<i64> {
        let bad = || cant(format!("failed to parse date field [{v}]"));
        // A number is milliseconds whatever the field's format, unless the query has a format of its own.
        let m = match v { Value::Number(n) if !as_text => dates::parse(&n.to_string(), &[dates::Format::EpochMillis]).ok_or_else(bad)?, v => dates::parse_math_in(&text(v, "range")?, formats, self.now, up, zone).map_err(|e| cant(e.reason))? };
        if !nanos { return Ok(m.ms) }
        Ok(m.ms.saturating_mul(1_000_000).saturating_add(m.nanos as i64).max(0))
    }
    pub fn term(&self, f: &FieldDef, v: &Value) -> Res<Q> {
        if f.made.is_some() {
            let is = self.meant(f, v)?;
            if let Some(Is::Words(w)) = &is { self.mark(f, || Find::Words(w.iter().cloned().collect())) }
            return is.map_or_else(|| Ok(none()), |is| self.asking(f, is))
        }
        if self.nested.is_some() && !self.outside(f) {
            if !matches!(f.ty, Type::Text { .. }) { return self.of_object(&json!({"term": {f.path.as_str(): {"value": v}}})) }
            let Some(term) = self.value_term(f, v)? else { return Ok(none()) };
            self.mark(f, || Find::Words(term.value().as_str().map(str::to_string).into_iter().collect()));
            let q = self.in_objects(f, vec![term], None)?;
            return Ok(if f.unranked() { constant(q, 1.0) } else { q })
        }
        self.term_in_records(f, v)
    }
    /// The same for records, whichever of their objects have it.
    fn term_in_records(&self, f: &FieldDef, v: &Value) -> Res<Q> {
        if let Type::Point { .. } | Type::Shape { .. } = f.ty { return Err(cant(format!("Geometry fields do not support exact searching, use dedicated geometry queries instead: [{}]", f.path))) }
        if let Type::Range(_) = f.ty { return Ok(self.around(f, v)?.map_or_else(none, |f| if self.outside(&f.field) { none() } else { f.query() })) }
        if let Type::Vector(_) = f.ty { return Err(cant(format!("Field [{}] of type [dense_vector] doesn't support term queries", f.path))) }
        if let Type::Feature { .. } = f.ty { return Err(cant("Queries on [rank_feature] fields are not supported".into())) }
        if let Type::Features { .. } = f.ty { let word = text(v, "term")?; return Ok(if self.outside(f) { none() } else { self.weighed_word(f, &word)?.query() }) }
        if let Some((formats, nanos)) = f.date() {
            let ((low, high), field) = (self.moment(formats, nanos, v)?, self.slot(f)?);
            if self.outside(f) { return Ok(none()) }
            return Ok(constant(Box::new(RangeQuery::new(low.map(|x| Term::from_field_i64(field, x)), high.map(|x| Term::from_field_i64(field, x)))), 1.0));
        }
        if f.ty == Type::Ip {
            let (low, high) = self.addresses(f, v)?;
            return Ok(if self.outside(f) { none() } else { constant(Box::new(RangeQuery::new(Bound::Included(low), Bound::Included(high))), 1.0) });
        }
        let Some(term) = self.value_term(f, v)? else { return Ok(none()) };
        self.mark(f, || Find::Words(term.value().as_str().map(str::to_string).into_iter().collect()));
        if self.outside(f) { return Ok(none()) }
        let q: Q = if let Type::Text { .. } = f.ty { self.counted(f, vec![term])? } else { Box::new(TermQuery::new(term, IndexRecordOption::Basic)) };
        // How rare it is, and nothing else: a record that has both values isn't longer for it.
        if f.ty == Type::Bool && !f.unranked() {
            let field = self.place_of(f)?;
            let having = |b: i64| self.searcher.doc_freq(&Term::from_field_i64(field, b));
            let docs = self.docs_with(f)?;
            let (no, yes) = (having(0)?, having(1)?);
            let n = if self.mapping.convert(&f.asked(), v).ok().flatten().is_some_and(|t| matches!(t, Typed::Int(0))) { no } else { yes };
            return Ok(constant(q, Bm25::of(docs, no + yes, [n.min(docs)]).score(1.0, 1)));
        }
        // Numbers and dates score 1; words and keywords by how rare they are.
        Ok(if !f.unranked() && matches!(f.kind(), Kind::Text | Kind::Keyword) { self.scored(f, None, q)? } else { constant(q, 1.0) })
    }

    /// The first and last word of an address or a network, such as `10.0.0.0/8`.
    pub fn addresses(&self, f: &FieldDef, v: &Value) -> Res<(Term, Term)> {
        let s = text(v, "term")?;
        let (low, high) = if s.contains('/') { ip::network(&s) } else { ip::parse(&s).map(|a| (a, a)) }.map_err(|e| cant(e.reason))?;
        let field = self.place_of(f)?;
        Ok((Term::from_field_text(field, &ip::word(low)), Term::from_field_text(field, &ip::word(high))))
    }

    /// Whether a pattern isn't too long to look for.
    pub fn short(&self, pattern: &str, what: &str, place: &str) -> Res<()> {
        let (n, most) = (pattern.encode_utf16().count(), self.mapping.limit("max_regex_length"));
        if n > most { return Err(cant(format!("The length of {what} [{n}] used in the {place} has exceeded the allowed maximum of [{most}]. This maximum can be set by changing the [index.max_regex_length] index level setting."))) }
        Ok(())
    }
    fn terms(&self, body: &Value) -> Res<Q> {
        let o = object(body, "terms")?;
        let mut fields = o.iter().filter(|(k, _)| !["boost", "_name"].contains(&k.as_str()));
        let (Some((name, values)), None) = (fields.next(), fields.next()) else { return Err(EsError::parse("[terms] query needs exactly one field")) };
        // Where they were to be looked up, they have been: see `look_up_terms`.
        if values.is_object() { return Err(EsError::unsupported("looking up the values of [terms] in another record here")) }
        let values = values.as_array().ok_or_else(|| EsError::parse("[terms] query does not support a value that isn't a list"))?;
        if values.is_empty() { return Ok(never()) }
        let most = self.mapping.limit("max_terms_count");
        if values.len() > most { return Err(cant(format!("The number of terms [{}] used in the Terms Query request has exceeded the allowed maximum of [{most}]. This maximum can be set by changing the [index.max_terms_count] index level setting.", values.len()))) }
        let Some(f) = self.lookup(name, "terms")? else { return Ok(never()) };
        if f.made.is_some() {
            let is: Vec<Is> = values.iter().map(|v| self.meant(&f, v)).collect::<Res<Vec<_>>>()?.into_iter().flatten().collect();
            self.mark(&f, || Find::Words(is.iter().flat_map(|i| if let Is::Words(w) = i { w.iter().cloned().collect() } else { vec![] }).collect::<BTreeSet<_>>().into_iter().collect()));
            return Ok(if is.is_empty() { none() } else { constant(self.asking(&f, Is::Some(is))?, boost(o)?) })
        }
        if f.date().is_some() || f.ty == Type::Ip || f.is_special() { return Ok(constant(any(values.iter().map(|v| self.term(&f, v)).collect::<Res<_>>()?), boost(o)?)) }
        let mut terms = vec![];
        for v in values { terms.extend(self.value_term(&f, v)?) }
        self.mark(&f, || Find::Words(terms.iter().filter_map(|t| t.value().as_str().map(str::to_string)).collect::<BTreeSet<_>>().into_iter().collect()));
        Ok(if terms.is_empty() || self.outside(&f) { none() } else { constant(Box::new(TermSetQuery::new(terms)), boost(o)?) })
    }

    fn range(&self, body: &Value) -> Res<Q> {
        let (name, o, how) = self.range_of(body)?;
        check(&o, "range", &["gt", "gte", "lt", "lte", "format", "time_zone"])?;
        let Some(f) = self.lookup(&name, "range")? else { return Ok(never()) };
        if let Type::Range(_) = f.ty { return Ok(boosted(self.ranging(&f, &o, how)?.map_or_else(none, |f| if self.outside(&f.field) { none() } else { f.query() }), boost(&o)?)) }
        Ok(boosted(self.between(&f, &o)?, boost(&o)?))
    }

    /// The range as a query, scoring 1.
    pub fn between(&self, f: &FieldDef, o: &Opts) -> Res<Q> {
        if let Type::Range(_) = f.ty { return Ok(self.ranging(f, o, ranges::Relation::Intersects)?.map_or_else(none, |f| if self.outside(&f.field) { none() } else { f.query() })) }
        if f.is_special() { return Err(cant(format!("Field [{}] of type [{}] does not support range queries", f.path, f.type_name()))) }
        if self.nested.is_some() { return if self.outside(f) { Ok(none()) } else { self.of_object(&json!({"range": {f.path.as_str(): o}})) } }
        Ok(constant(match self.range_bounds(f, o)? {
            (Bound::Unbounded, Bound::Unbounded) => self.exists(&f.path)?,
            (l, u) => {
                let word = |b: &Bound<Term>| b.as_ref().map(|t| t.value().as_str().unwrap_or_default().to_string());
                if f.has_words() { self.mark(f, || Find::Between(word(&l), word(&u))) }
                if f.made.is_some() { self.asking(f, Is::between(&l, &u))? } else if self.outside(f) { none() } else if f.date().is_some() && !self.reaches(f, &l, &u)? { never() } else { Box::new(RangeQuery::new(l, u)) }
            }
        }, 1.0))
    }
    /// Whether any date in this index could be in a range, going by the first and the last one. Those are of every record, so
    /// someone who may only see some of them isn't told: the answer shows which indexes were skipped.
    fn reaches(&self, f: &FieldDef, low: &Bound<Term>, high: &Bound<Term>) -> Res<bool> {
        if self.only.is_some() { return Ok(true) }
        let at = |b: &Bound<Term>| match b { Bound::Included(t) => t.value().as_i64(), Bound::Excluded(t) => t.value().as_i64(), Bound::Unbounded => None };
        for r in self.searcher.segment_readers() {
            let Some(c) = r.fast_fields().column_opt::<i64>(f.slot()?)? else { continue };
            let (first, last) = (c.min_value(), c.max_value());
            let past = at(low).is_some_and(|n| last < n || last == n && matches!(low, Bound::Excluded(_)));
            let before = at(high).is_some_and(|n| first > n || first == n && matches!(high, Bound::Excluded(_)));
            if c.values.num_vals() > 0 && !past && !before { return Ok(true) }
        }
        Ok(false)
    }
    pub fn range_bounds(&self, f: &FieldDef, o: &Opts) -> Res<(Bound<Term>, Bound<Term>)> {
        let field = self.place_of(f)?;
        if o.contains_key("gt") && o.contains_key("gte") || o.contains_key("lt") && o.contains_key("lte") { return Err(EsError::parse("[range] can't have both [gt] and [gte], or both [lt] and [lte]")) }
        let formats = match (f.date(), o.get("format")) { _ if f.ty == Type::Ip => vec![], (Some(_), Some(s)) => dates::plain(dates::parse_formats(s.as_str())?), (Some((d, _)), None) => d.to_vec(), (_, Some(_)) => return Err(EsError::parse("[format] only works on date fields")), _ => vec![] };
        // Elasticsearch then reads both as milliseconds, and fails on the text.
        if f.date().is_some() && !o.contains_key("format") && ["gt", "gte", "lt", "lte"].iter().filter_map(|k| o.get(*k)).filter(|v| !v.is_null()).map(Value::is_number).collect::<BTreeSet<_>>().len() > 1 {
            return Err(EsError::parse(format!("[range] on [{}] can't mix a number and text", f.path)));
        }
        let zone = o.get("time_zone").filter(|z| !z.is_null()).map(|z| z.as_str().and_then(Zone::named).ok_or_else(|| EsError::bad(format!("Unknown time-zone ID: {}", z.as_str().map_or_else(|| z.to_string(), str::to_string))))).transpose()?;
        let int = |n: i64| Term::from_field_i64(field, n);
        // Whole numbers become inclusive bounds: `gt: 10.5` on a long means `gte: 11`.
        let bound = |key: &str, open: bool, lower: bool| -> Res<Option<Bound<Term>>> {
            let Some(v) = o.get(key).filter(|v| !v.is_null()) else { return Ok(None) };
            let wrap = |t| if open { Bound::Excluded(t) } else { Bound::Included(t) };
            let number = || v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())).filter(|n: &f64| n.is_finite()).ok_or_else(|| cant(format!("[range] on [{}] needs a number, got {v}", f.path)));
            Ok(Some(match &f.ty {
                Type::Text { .. } => wrap(Term::from_field_text(field, &text(v, "range")?)),
                Type::Ip => wrap(Term::from_field_text(field, &ip::word(ip::parse(&text(v, "range")?).map_err(|e| cant(e.reason))?))),
                Type::Keyword { .. } | Type::Flattened { .. } | Type::Binary | Type::Completion { .. } | Type::Point { .. } | Type::Range(_) | Type::Shape { .. } | Type::Vector(_) | Type::Feature { .. } | Type::Features { .. } => wrap(Term::from_field_text(field, &f.word(&self.normal(f, &text(v, "range")?)))),
                Type::Float(Precision::Scaled(factor)) => {
                    let scaled = number()? * factor;
                    let n = if lower { if open { scaled.next_up() } else { scaled }.ceil() } else { if open { scaled.next_down() } else { scaled }.floor() };
                    Bound::Included(Term::from_field_f64(field, n / factor))
                }
                Type::Float(Precision::Double) => wrap(Term::from_field_f64(field, number()?)),
                Type::Float(_) => wrap(Term::from_field_f64(field, number()? as f32 as f64)),
                Type::Date(_) | Type::DateNanos(_) => wrap(int(self.instant(&formats, matches!(f.ty, Type::DateNanos(_)), v, open == lower, o.contains_key("format"), zone.as_deref())?)),
                Type::Bool => wrap(match self.mapping.convert(f, v)? { Some(Typed::Int(n)) => int(n), _ => return Ok(None) }),
                Type::Int { .. } => {
                    if let Some(n) = v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())) { wrap(int(n)) } else {
                        let n = number()?;
                        if n.fract() == 0.0 { wrap(int(n as i64)) } else { Bound::Included(int(if lower { n.ceil() } else { n.floor() } as i64)) }
                    }
                }
                Type::Unsigned => {
                    if let Some(n) = v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())) { wrap(int(unsigned(n))) } else {
                        let n = number()?;
                        // Outside of what fits, there's nothing on one side and everything on the other.
                        if n < 0.0 { if lower { Bound::Included(int(unsigned(0))) } else { Bound::Excluded(int(unsigned(0))) } }
                        else if n >= 18_446_744_073_709_551_616.0 { if lower { Bound::Excluded(int(unsigned(u64::MAX))) } else { Bound::Included(int(unsigned(u64::MAX))) } }
                        else if n.fract() == 0.0 { wrap(int(unsigned(n as u64))) } else { Bound::Included(int(unsigned(if lower { n.ceil() } else { n.floor() } as u64))) }
                    }
                }
            }))
        };
        let lower = match bound("gte", false, true)? { Some(b) => Some(b), None => bound("gt", true, true)? };
        let upper = match bound("lte", false, false)? { Some(b) => Some(b), None => bound("lt", true, false)? };
        Ok(match (lower, upper) {
            (None, None) => (Bound::Unbounded, Bound::Unbounded),
            // For one key of a flattened field, only its own words.
            (l, u) if f.key.is_some() => (l.unwrap_or_else(|| Bound::Included(Term::from_field_text(field, &f.word("")))), u.unwrap_or_else(|| Bound::Excluded(Term::from_field_text(field, &(f.key.clone().unwrap_or_default() + "\x01"))))),
            (l, u) => (l.unwrap_or(Bound::Unbounded), u.unwrap_or(Bound::Unbounded)),
        })
    }

    /// The same for the objects of a nested field.
    pub fn inside(&self, path: &str, unscored: bool) -> Self {
        Ctx { index: self.index, only: self.only, mapping: self.mapping, searcher: self.searcher, now: self.now, unscored: Cell::new(unscored), all_scores: self.all_scores.clone(), filter: Cell::new(true), names: RefCell::default(), functions: RefCell::default(), marks: RefCell::new(self.marking().then(Vec::new)), failed: self.failed.clone(), nested: Some(path.into()), tests: RefCell::default(), inner: RefCell::default(), around: self.around.clone() }
    }
    /// A query as a test for the objects of a nested field.
    pub fn test(&self, path: &str, query: &Value) -> Res<Test> { Ok(self.inside(path, true).object_test(query, 1.0)?.1) }
    fn nested(&self, body: &Value) -> Res<Q> {
        let o = object(body, "nested")?;
        check(o, "nested", &["path", "query", "score_mode", "ignore_unmapped", "inner_hits"])?;
        let path = text(o.get("path").unwrap_or(&Value::Null), "nested")?;
        let query = o.get("query").ok_or_else(|| EsError::parse("[nested] requires a [query]"))?;
        if !self.mapping.is_nested(&path) {
            if o.get("ignore_unmapped") == Some(&Value::Bool(true)) { return Ok(none()) }
            return Err(EsError::new(400, "query_shard_exception", format!("failed to create query: [nested] failed to find nested object under path [{path}]")));
        }
        let join = match o.get("score_mode").map_or(Some("avg"), Value::as_str) { Some("avg") => Join::Avg, Some("sum") => Join::Sum, Some("max") => Join::Max, Some("min") => Join::Min, Some("none") => Join::None, _ => return Err(EsError::bad(format!("No score mode for child query [{}] found", o["score_mode"]))) };
        if let Some(out) = self.nested.as_deref() && !path.strip_prefix(out).is_some_and(|p| p.starts_with('.')) { return Err(EsError::unsupported(format!("[nested] on [{path}] inside [nested] on [{out}], which it isn't in"))) }
        let hits = match o.get("inner_hits") { None | Some(Value::Null) => None, Some(v) => Some(v.as_object().ok_or_else(|| EsError::parse("[inner_hits] must be an object"))?) };
        let scored = !self.unscored.get() && join != Join::None;
        let inside = self.inside(&path, !scored && hits.is_none());
        if self.inner.borrow().is_some() { inside.inner.replace(Some(vec![])); }
        let (candidates, test) = inside.object_test(query, 1.0)?;
        let within = inside.inner.take().unwrap_or_default();
        if !within.is_empty() {
            if hits.is_none() { return Err(EsError::unsupported(format!("[inner_hits] of a [nested] inside [nested] on [{path}], which has none itself"))) }
            if !inside.tests.borrow().is_empty() { return Err(EsError::unsupported("a [_name] together with [inner_hits] inside of [inner_hits]")) }
        }
        if let Some(h) = hits {
            // What's to be shown goes by the query as it is for records, as all of it counts.
            let highlight = h.get("highlight").filter(|h| !h.is_null()).map(|h| {
                let c = self.inside(&path, false);
                c.filter.set(false);
                c.marks.replace(Some(vec![]));
                c.query(query)?;
                let found = c.marks.take().unwrap_or_default();
                Highlight::parse(h, &c, found)
            }).transpose()?;
            self.show_inner(Inner::parse(h, &path, test.wide(), inside.tests.borrow().clone(), self, highlight)?.with(within, self.mapping))?;
        }
        self.tests.borrow_mut().extend(inside.tests.take());
        let Some(count) = self.mapping.count_slot(&path) else { return Ok(none()) };
        // Elasticsearch shows these whichever object they're in.
        self.put(|| vec![Mark::Nested(inside.marks.take().unwrap_or_default())]);
        // Within the objects of another nested field, it's a test for each of those.
        if let Some(out) = &self.nested {
            let q = Box::new(OfObjects { candidates: candidates.into(), test: Test::Under(Box::new(test), self.mapping.way_up(&path, out), if scored { join } else { Join::None }) });
            return Ok(if self.unscored.get() { q } else if scored { boosted(q, boost(o)?) } else { constant(q, 0.0) })
        }
        let slow = test.is_slow();
        let by = if scored && slow { boost(o)? } else { 1.0 };
        let nested = Nested { candidates: candidates.into(), test: if by == 1.0 { test } else { test.boosted(by) }, count: count.into(), join: if scored { join } else { Join::None } };
        if slow {
            // A boost can make the difference for a lowest score.
            let first = self.guarded(constant(nested.candidates.box_clone(), 0.0))?;
            let q: Q = Box::new(Late::new(first, vec![(When::Must, Arc::new(nested))]));
            return Ok(if scored { q } else { constant(q, 0.0) })
        }
        let q: Q = Box::new(nested);
        // Alone in a [filter], leave it as it is, so that it can be narrowed down.
        Ok(if self.unscored.get() { q } else if scored { boosted(q, boost(o)?) } else { constant(q, 0.0) })
    }

    /// Have these objects shown with each hit, if there are any hits.
    pub fn show_inner(&self, inner: Inner) -> Res<()> {
        let Some(all) = &mut *self.inner.borrow_mut() else { return Ok(()) };
        if all.iter().any(|i| i.name == inner.name) { return Err(EsError::bad(format!("[inner_hits] already contains an entry for key [{}]", inner.name))) }
        all.push(inner);
        Ok(())
    }

    /// The `pinned` query: some records first, in the order they're given, and then what a query finds.
    fn pinned(&self, body: &Value) -> Res<Q> {
        let o = object(body, "pinned")?;
        check(o, "pinned", &["ids", "docs", "organic"])?;
        let list = |k: &str| -> Res<Option<&Vec<Value>>> { o.get(k).map(|v| v.as_array().ok_or_else(|| EsError::parse(format!("[pinned] {k} must be a list")))).transpose() };
        let named: Vec<(Option<&str>, String)> = match (list("ids")?, list("docs")?) {
            (Some(_), Some(_)) => return Err(EsError::bad("[ids] and [docs] cannot be used together")),
            (Some(ids), None) => ids.iter().map(|v| Ok((None, text(v, "pinned")?))).collect::<Res<_>>()?,
            (None, Some(docs)) => docs.iter().map(|d| Ok((d["_index"].as_str(), text(d.get("_id").ok_or_else(|| EsError::bad("Required [_id]"))?, "pinned")?))).collect::<Res<_>>()?,
            (None, None) => return Err(EsError::bad("[pinned] requires [ids] or [docs]")),
        };
        if named.len() > 100 { return Err(EsError::bad("Too many [ids] or [docs] in [pinned]: the most is 100")) }
        if (1..named.len()).any(|i| named[..i].contains(&named[i])) { return Err(EsError::bad("duplicate [ids] or [docs] in [pinned]")) }
        // The [inner_hits] in it aren't shown.
        let shown = self.inner.take();
        let mut organic = o.get("organic").ok_or_else(|| EsError::bad("[pinned] requires [organic]"))?.clone();
        // Neither does its [boost] count.
        organic = scored(organic);
        let organic = self.query(&organic);
        self.inner.replace(shown);
        let organic = organic?;
        let field = self.searcher.schema().get_field(mapping::ID)?;
        // Higher than any other score can be, and each a little higher than the one after it.
        let last = 0x7f00_0002u32 + named.len() as u32 - 1;
        let mut all: Vec<Q> = named.iter().zip(0..).filter(|((index, _), _)| index.is_none_or(|i| self.index.is_called(|n| n == i))).map(|((_, id), i)| constant(Box::new(TermQuery::new(Term::from_field_text(field, id), IndexRecordOption::Basic)), f32::from_bits(last - i))).collect();
        // Two of the highest scores there are can't be added up.
        let organic = if o["organic"].get(FOUND).is_some() { let ids = named.iter().map(|(_, id)| Term::from_field_text(field, id)); Box::new(BooleanQuery::new(vec![(Occur::Must, organic), (Occur::MustNot, Box::new(TermSetQuery::new(ids)))])) } else { organic };
        all.push(if is_never(&organic) { none() } else { organic });
        Ok(boosted(best_of(all, 0.0), boost(o)?))
    }

    /// What an object scores for a word in one of its fields: more when fewer objects have it.
    fn rarity(&self, f: &FieldDef, having: u64) -> Res<f32> {
        let (Some(slot), Some(objects)) = (f.slot.as_deref(), self.mapping.objects_slot(f)) else { return Ok(0.0) };
        let (mut docs, mut words) = (0u64, 0u64);
        for r in self.searcher.segment_readers() {
            let (n, w) = self.index.objects(self.searcher, r, slot, objects)?;
            (docs, words) = (docs + n, words + w);
        }
        if having == 0 { return Ok(0.0) }
        // BM25 for one word in a field that has no lengths.
        let idf = (1.0 + (docs.saturating_sub(having) as f64 + 0.5) / (having as f64 + 0.5)).ln() as f32;
        let weight = 2.2 * idf;
        let part = 1.0 / (1.2f32 * (0.25 + 0.75 / (words as f64 / docs as f64) as f32));
        Ok(weight - weight / (1.0 + part))
    }

    /// A query on the objects of a nested field, as a query that finds every record that might match, and an exact test.
    fn object_test(&self, v: &Value, times: f32) -> Res<(Q, Test)> {
        let found = self.one_object_test(v, times)?;
        // As in [query], those on a field have it beside their other options.
        if let Some((name, Value::Object(b))) = v.as_object().and_then(|o| o.iter().next()) {
            for n in b.get("_name").into_iter().chain(b.values().filter(|_| !["bool", "constant_score"].contains(&name.as_str())).filter_map(|v| v.get("_name"))) {
                // Its score is its own, whatever boosts there are around it.
                let before = self.tests.take();
                let own = if times == 1.0 { Ok(found.1.clone()) } else { self.unmarked(|| Ok(self.one_object_test(v, 1.0)?.1)) };
                self.tests.replace(before);
                self.tests.borrow_mut().push((text(n, "_name")?, self.nested.clone().unwrap_or_default(), own?));
            }
        }
        Ok(found)
    }
    fn one_object_test(&self, v: &Value, times: f32) -> Res<(Q, Test)> {
        let o = object(v, "query")?;
        let mut it = o.iter();
        let (Some((name, body)), None) = (it.next(), it.next()) else { return Err(EsError::parse("[query] malformed, it needs exactly one query name")) };
        let never = || Ok((none(), Test::Never));
        let worth = |t: Test, o: &Opts| -> Res<Test> { Ok(if self.unscored.get() { t } else { Test::Worth(Box::new(t), times * boost(o)?) }) };
        let place = |f: &FieldDef| -> Res<Place> { Ok(Place { values: f.slot()?.into(), objects: self.mapping.objects_slot(f).unwrap_or_default().into() }) };
        let unsupported = |f: &FieldDef| Err(EsError::unsupported(format!("[{name}] on [{}] of type [{}] inside [nested]", f.path, f.type_name())));
        let looking = |found: Option<Found>, more: f32| -> (Q, Test) { match found { None => (none(), Test::Never), Some(f) => { let objects = self.mapping.objects_slot(&f.field).unwrap_or_default().into(); (f.candidates, Test::Look(f.look, objects, f.score * more * times)) } } };
        let exactly = |f: &FieldDef, values: &[Value]| -> Res<Test> {
            if f.ty == Type::Ip { return Ok(Test::Between(place(f)?, values.iter().map(|v| { let (l, h) = self.addresses(f, v)?; Ok((Bound::Included(word_of(&l)), Bound::Included(word_of(&h)))) }).collect::<Res<_>>()?)) }
            if let Some((formats, nanos)) = f.date() { return Ok(Test::Ints(place(f)?, values.iter().map(|v| self.moment(formats, nanos, v)).collect::<Res<_>>()?)) }
            let mut terms = vec![];
            for v in values { terms.extend(self.value_term(f, v)?) }
            Ok(match f.ty {
                Type::Keyword { .. } => Test::Words(place(f)?, terms.iter().filter_map(|t| t.value().as_str().map(str::to_string)).collect()),
                Type::Float(_) => Test::Floats(place(f)?, terms.iter().filter_map(|t| t.value().as_f64()).map(|x| (Bound::Included(x), Bound::Included(x))).collect()),
                _ => Test::Ints(place(f)?, terms.iter().filter_map(|t| t.value().as_i64()).map(|x| (Bound::Included(x), Bound::Included(x))).collect()),
            })
        };
        // Which index an object is in is the same for all of them.
        if let Some(q) = self.metadata(name, body)? {
            if body.get(mapping::ID).is_some() { return Err(EsError::unsupported(format!("[{name}] on [{}] inside [nested]", mapping::ID))) }
            let o = object(body, name)?;
            return if o.contains_key("_index") && (q.is::<EmptyQuery>() || is_never(&q)) { never() } else { Ok((all(), worth(Test::Always, o.get("_index").and_then(Value::as_object).unwrap_or(o))?)) };
        }
        // What looks for words is put together as it is for records, from parts that are about objects.
        let in_words = || -> Res<(Q, Test)> {
            let q = self.one(name, body)?;
            let (q, t) = objects_in(&*q).ok_or_else(|| EsError::unsupported(format!("this [{name}] inside [nested]")))?;
            Ok((q, if times == 1.0 { t } else { t.boosted(times) }))
        };
        match name.as_str() {
            "match_all" => { let o = object(body, name)?; check(o, name, &[])?; Ok((all(), worth(Test::Always, o)?)) }
            "match_none" => never(),
            "constant_score" => { let o = object(body, name)?; check(o, name, &["filter"])?; let (q, t) = self.filtering(|| self.object_test(o.get("filter").ok_or_else(|| EsError::parse("[constant_score] requires a [filter]"))?, 1.0))?; Ok((q, worth(t, o)?)) }
            "term" if field_body(body, name, "value").is_ok_and(|(f, o)| o.contains_key("case_insensitive") || matches!(self.mapping.field(&f).map(|f| f.kind()), Some(Kind::Text))) => in_words(),
            "term" => {
                let (field, o) = field_body(body, name, "value")?;
                check(&o, name, &["value"])?;
                let v = o.get("value").ok_or_else(|| EsError::parse("[term] query needs a [value]"))?;
                let Some(f) = self.lookup(&field, name)? else { return never() };
                if let Type::Range(_) = f.ty { return Ok(looking(self.around(&f, v)?, boost(&o)?)) }
                if let Type::Features { .. } = f.ty { return Ok(looking(Some(self.weighed_word(&f, &text(v, name)?)?.found()), boost(&o)?)) }
                if f.is_special() { self.term_in_records(&f, v)?; }
                let test = exactly(&f, std::slice::from_ref(v))?;
                let test = match self.value_term(&f, v) { Ok(Some(word)) if !self.unscored.get() && f.date().is_none() && !f.unranked() && (f.kind() == Kind::Keyword || f.ty == Type::Bool) => Test::Worth(Box::new(test), self.rarity(&f, self.objects_with(&f, &word)?)? * times * boost(&o)?), _ => worth(test, &o)? };
                Ok((self.term_in_records(&f, v)?, test))
            }
            "match" | "match_phrase" | "match_phrase_prefix" | "match_bool_prefix" | "multi_match" | "query_string" | "simple_query_string" | "prefix" | "wildcard" | "regexp" | "fuzzy" | "nested" => in_words(),
            "exists" => {
                let o = object(body, name)?;
                check(o, name, &["field"])?;
                let path = text(o.get("field").unwrap_or(&Value::Null), name)?;
                if path.contains('*') { return Err(EsError::unsupported("wildcards in [exists]")) }
                self.may_exist(&path)?;
                // An object exists when any field in it does.
                let (mut tests, inside) = (vec![], format!("{path}."));
                for f in self.mapping.fields().filter(|f| (f.path == path || f.path.starts_with(&inside)) && f.nested == self.nested) {
                    tests.extend(self.mapping.objects_slot(f).filter(|_| f.slot.is_some() || f.ty == Type::Binary && (f.doc_values || f.stored)).map(|s| Test::Exists(s.into())));
                }
                Ok((all(), worth(Test::AtLeast(1, tests), o)?))
            }
            "terms" => {
                let q = self.terms(body)?;
                let (field, values) = object(body, name)?.iter().find(|(k, _)| !["boost", "_name"].contains(&k.as_str())).unwrap();
                let Some(f) = self.lookup(field, name)? else { return never() };
                if let Type::Text { .. } = f.ty {
                    let mut words = vec![];
                    for v in values.as_array().into_iter().flatten() { words.extend(self.value_term(&f, v)?) }
                    let found = self.filtering(|| self.in_objects(&f, words, None))?;
                    return Ok((q, worth(objects_in(&*found).map_or(Test::Never, |f| f.1), object(body, name)?)?))
                }
                if let Type::Range(_) = f.ty { let tests = values.as_array().into_iter().flatten().map(|v| Ok(looking(self.around(&f, v)?, 1.0).1)).collect::<Res<_>>()?; return Ok((q, worth(Test::AtLeast(1, tests), object(body, name)?)?)) }
                if let Type::Features { .. } = f.ty { let tests = values.as_array().into_iter().flatten().map(|v| Ok(looking(Some(self.weighed_word(&f, &text(v, name)?)?.found()), 1.0).1)).collect::<Res<_>>()?; return Ok((q, worth(Test::AtLeast(1, tests), object(body, name)?)?)) }
                Ok((q, worth(exactly(&f, values.as_array().map_or(&[], Vec::as_slice))?, object(body, name)?)?))
            }
            "range" => {
                let (field, o, how) = self.range_of(body)?;
                check(&o, name, &["gt", "gte", "lt", "lte", "format", "time_zone"])?;
                let Some(f) = self.lookup(&field, name)? else { return never() };
                if let Type::Range(_) = f.ty { return Ok(looking(self.ranging(&f, &o, how)?, boost(&o)?)) }
                if f.is_special() { self.between(&f, &o)?; }
                let (low, high) = self.range_bounds(&f, &o)?;
                let test = match f.ty {
                    Type::Text { .. } => return unsupported(&f),
                    Type::Keyword { .. } | Type::Ip => Test::Between(place(&f)?, vec![(low.as_ref().map(word_of), high.as_ref().map(word_of))]),
                    Type::Float(_) => { let x = |b: &Bound<Term>| b.as_ref().map(|t| t.value().as_f64().unwrap()); Test::Floats(place(&f)?, vec![(x(&low), x(&high))]) }
                    _ => { let x = |b: &Bound<Term>| b.as_ref().map(|t| t.value().as_i64().unwrap()); Test::Ints(place(&f)?, vec![(x(&low), x(&high))]) }
                };
                Ok((if let (Bound::Unbounded, Bound::Unbounded) = (&low, &high) { all() } else { Box::new(RangeQuery::new(low, high)) }, worth(test, &o)?))
            }
            "bool" => {
                let o = object(body, name)?;
                check(o, name, &["must", "filter", "should", "must_not", "minimum_should_match"])?;
                let times = times * boost(o)?;
                let list = |key: &str| -> Res<Vec<(Q, Test)>> {
                    match o.get(key) { None | Some(Value::Null) => Ok(vec![]), Some(Value::Array(a)) => a.iter().map(|q| self.object_test(q, times)).collect(), Some(one) => Ok(vec![self.object_test(one, times)?]) }
                };
                let (mut required, should, not) = (list("must")?, list("should")?, self.alone(|| self.filtering(|| self.unmarked(|| list("must_not"))))?);
                required.extend(self.filtering(|| list("filter"))?.into_iter().map(|(q, t)| (q, Test::Worth(Box::new(t), 0.0))));
                if required.is_empty() && should.is_empty() && not.is_empty() { return Ok((all(), worth(Test::Always, o)?)) }
                let min = at_least(o, should.len(), !required.is_empty())?;
                if min > should.len() { return never() }
                let (mut clauses, mut tests) = (vec![(Occur::Must, all())], vec![]);
                for (q, t) in required { clauses.push((Occur::Must, q)); tests.push(t) }
                let (qs, ts): (Vec<Q>, Vec<Test>) = should.into_iter().unzip();
                if min > 0 { clauses.push((Occur::Must, any(qs))) }
                // What's optional still counts for the score.
                if min > 0 || !self.unscored.get() { tests.push(Test::AtLeast(min, ts)) }
                tests.extend(not.into_iter().map(|(_, t)| Test::Not(Box::new(t))));
                if clauses.len() > 1 { clauses.remove(0); }
                Ok((Box::new(BooleanQuery::new(clauses)), Test::Every(tests)))
            }
            "script" => {
                let (tried, o) = self.script_of(body)?;
                Ok((all(), worth(Test::Late(Box::new(Test::Always), Asked { by: Arc::new(tried), decides: true, least: None, boost: 1.0, inside: false, failed: self.failed.clone() }), o)?))
            }
            "script_score" => {
                let (tried, least, o) = self.script_score_of(body)?;
                let before = self.unscored.replace(self.unscored.get() && least.is_none() || !tried.scored());
                let first = self.object_test(&o["query"], 1.0);
                self.unscored.set(before);
                let (q, first) = first?;
                if self.unscored.get() && least.is_none() { return Ok((q, first)) }
                Ok((q, Test::Late(Box::new(first), Asked { by: Arc::new(tried), decides: false, least, boost: times * boost(o)?, inside: false, failed: self.failed.clone() })))
            }
            "function_score" => {
                let (o, least) = self.functions_of(body)?;
                let before = self.unscored.replace(self.unscored.get() && least.is_none());
                let first = self.object_test(o.get("query").unwrap_or(&json!({"match_all": {}})), 1.0);
                self.unscored.set(before);
                let ((q, first), by) = (first?, self.scores(o)?);
                if self.unscored.get() && least.is_none() { return Ok((q, first)) }
                Ok((q, Test::Late(Box::new(first), Asked { by, decides: false, least, boost: times * boost(o)?, inside: true, failed: self.failed.clone() })))
            }
            "boosting" => {
                let (o, positive, by) = self.boosting_of(body)?;
                let (q, first) = self.object_test(positive, 1.0)?;
                if self.unscored.get() { return Ok((q, first)) }
                Ok((q, Test::Late(Box::new(first), Asked { by, decides: false, least: None, boost: times * boost(o)?, inside: true, failed: self.failed.clone() })))
            }
            "dis_max" => {
                let o = object(body, name)?;
                check(o, name, &["queries", "tie_breaker"])?;
                let tie = o.get("tie_breaker").map_or(Ok(0.0), |v| v.as_f64().ok_or_else(|| EsError::parse("[tie_breaker] must be a number")))? as f32;
                let times = times * boost(o)?;
                let (qs, tests): (Vec<Q>, Vec<Test>) = match o.get("queries") { Some(Value::Array(a)) => a.iter().map(|q| self.object_test(q, times)).collect::<Res<Vec<_>>>()?, Some(one) => vec![self.object_test(one, times)?], None => return Err(EsError::parse("[dis_max] requires 'queries' field with at least one clause")) }.into_iter().unzip();
                if qs.is_empty() { return never() }
                Ok((any(qs), Test::Best(tests, tie)))
            }
            place if PLACES.contains(&place) => Ok(looking(self.place(name, body)?, 1.0)),
            w if WEIGHTS.contains(&w) => Ok(looking(self.weighing(name, body)?.map(Weighing::found), 1.0)),
            "knn" => Ok(looking(self.knn(body)?, 1.0)),
            "dense_vector" => Ok(looking(self.by_vector(body)?, 1.0)),
            other => Err(EsError::unsupported(format!("[{other}] inside [nested]"))),
        }
    }

    fn intervals(&self, body: &Value) -> Res<Q> {
        let (field, mut o) = field_body(body, "intervals", "")?;
        let boost = boost(&o)?;
        o.remove("boost"); o.remove("_name");
        let Some(f) = self.lookup(&field, "intervals")? else { return Ok(none()) };
        // Elasticsearch looks in a field by that name, finds nothing, and doesn't say why.
        if f.path != field { return Err(EsError::unsupported(format!("[intervals] on [{field}], another name for [{}]", f.path))) }
        let rule = self.interval_rule(&f, &Value::Object(o))?;
        self.mark(&f, || Find::Rule(rule.clone()));
        if self.outside(&f) { return Ok(none()) }
        // A script is only to be asked about records that are looked for.
        if rule.has_script() {
            let first = Intervals { rule: rule.without_scripts(), within: None, scored: false };
            let scored = !self.unscored.get();
            let q: Q = Box::new(Late::new(self.guarded(constant(Box::new(first), 0.0))?, vec![(When::Must, Arc::new(Intervals { rule, within: None, scored }))]));
            return Ok(if scored { boosted(q, boost) } else { constant(q, 0.0) })
        }
        if self.unscored.get() {
            if let Some(words) = rule.any_word() { return Ok(any(words.into_iter().map(|t| Box::new(TermQuery::new(t, IndexRecordOption::Basic)) as Q).collect())) }
            return Ok(Box::new(Intervals { rule, within: None, scored: false }));
        }
        Ok(boosted(Box::new(Intervals { rule, within: None, scored: true }), boost))
    }

    fn interval_rule(&self, f: &FieldDef, v: &Value) -> Res<Rule> {
        let o = object(v, "intervals")?;
        let (Some((name, body)), 1) = (o.iter().next(), o.len()) else { return Err(EsError::parse("[intervals] needs exactly one rule")) };
        let rule = object(body, name)?;
        let max_gaps = match rule.get("max_gaps") { None => None, Some(v) => { let n = v.as_i64().ok_or_else(|| EsError::parse("[max_gaps] must be a whole number"))?; u32::try_from(n).ok() } };
        let ordered = rule.get("ordered").map_or(Ok(false), |v| v.as_bool().ok_or_else(|| EsError::parse("[ordered] must be true or false")))?;
        let list = || -> Res<Vec<Rule>> { rule.get("intervals").and_then(Value::as_array).ok_or_else(|| EsError::parse(format!("[{name}] needs a list of [intervals]")))?.iter().map(|r| self.interval_rule(f, r)).collect() };
        let together = |rules: Vec<Rule>| Rule::all(rules, ordered, max_gaps).map_err(EsError::unsupported);
        let found = match name.as_str() {
            "match" => {
                check(rule, "intervals", &["query", "max_gaps", "ordered", "analyzer", "use_field", "filter"])?;
                let other = match rule.get("use_field") {
                    None => None,
                    Some(n) => { let n = text(n, "intervals")?; Some(self.lookup(&n, "intervals")?.filter(|f| f.path == n).ok_or_else(|| EsError::unsupported(format!("[use_field] with [{n}], which isn't a field of its own")))?) }
                };
                let f = other.as_deref().unwrap_or(f);
                if !matches!(f.ty, Type::Text { .. }) { return Err(cant(format!("Can only use interval queries on text fields - not on [{}] which is of type [{}]", f.path, f.type_name()))) }
                let slot = self.slot(f)?;
                let word = |w: &String| Rule::Word(Term::from_field_text(slot, w));
                let full = |mut at: Box<dyn Iterator<Item = usize> + '_>| if (0..).zip(&mut at).any(|(i, at)| i != at) { Err(EsError::unsupported("[intervals] with words the analyzer leaves out")) } else { Ok(()) };
                let asks = self.asks(f, rule)?;
                let rules = if asks.graph {
                    asks.pieces()?.into_iter().map(|p| match p {
                        Piece::Same(words, _) if words.len() > 1 => Err(EsError::unsupported("[intervals] with synonyms of one word beside others of several words, of which Elasticsearch only looks for the first")),
                        Piece::Same(words, _) => Ok(word(&words[0])),
                        Piece::Ways(ways, _) => Ok(Rule::any(ways.iter().map(|way| { full(Box::new(way.iter().map(|w| w.0)))?; Rule::all(way.iter().map(|(_, w)| word(w)).collect(), true, Some(0)).map_err(EsError::unsupported) }).collect::<Res<_>>()?)),
                    }).collect::<Res<_>>()?
                } else {
                    let places = asks.places();
                    full(Box::new(places.iter().map(|p| p.0)))?;
                    places.iter().map(|(_, words)| if let [one] = words.as_slice() { word(one) } else { Rule::any(words.iter().map(word).collect()) }).collect()
                };
                let found = together(rules)?;
                if rule.contains_key("use_field") { Rule::Field(Box::new(found)) } else { found }
            }
            "any_of" => {
                check(rule, "intervals", &["intervals", "filter"])?;
                Rule::any(list()?)
            }
            "all_of" => {
                check(rule, "intervals", &["intervals", "max_gaps", "ordered", "filter"])?;
                together(list()?)?
            }
            other => return Err(EsError::parse(format!("Speir doesn't support [{other}] in [intervals]; it has match, any_of and all_of"))),
        };
        let Some(filter) = rule.get("filter") else { return Ok(found) };
        let filter = filter.as_object().ok_or_else(|| EsError::new(400, "x_content_parse_exception", format!("[{name}] filter doesn't support values of type: {}", token(filter))))?;
        let mut each = filter.iter();
        let (Some((how, other)), None) = (each.next(), each.next()) else { return Err(EsError::parse(if filter.is_empty() { "Expected [FIELD_NAME] but got [END_OBJECT]" } else { "Expected [END_OBJECT] but got [FIELD_NAME]" })) };
        let by = if how == "script" {
            if !other.is_object() { return Err(EsError::new(400, "x_content_parse_exception", format!("[script] Expected START_OBJECT but was: {}", token(other)))) }
            Sieve::Script(Arc::new(self.tried(other, Context::Interval, false)?))
        } else {
            let not = how.strip_prefix("not_");
            let at = match not.unwrap_or(how) { "containing" => Where::Inside, "contained_by" => Where::Around, "overlapping" => Where::Over, "before" if not.is_none() => Where::After, "after" if not.is_none() => Where::Before, _ => return Err(cant(format!("Unknown filter type [{how}]"))) };
            let other = Box::new(self.interval_rule(f, other)?);
            if not.is_some() { Sieve::HasNot(at, other) } else { Sieve::Has(at, other) }
        };
        found.only(by).map_err(EsError::unsupported)
    }

    fn bool(&self, body: &Value) -> Res<Q> {
        let o = object(body, "bool")?;
        check(o, "bool", &["must", "filter", "should", "must_not", "minimum_should_match"])?;
        let mut parts = vec![];
        // What's wrong with a clause in this index doesn't matter when another one can't match anything here.
        let mut wrong = None;
        let clauses = |key: &str| match o.get(key) { None | Some(Value::Null) => &[][..], Some(Value::Array(a)) => a, Some(one) => std::slice::from_ref(one) };
        let mut list = |key: &str, occur: Occur| -> Res<Vec<Q>> {
            clauses(key).iter().map(|q| match self.taking(|| self.query(q)) {
                Ok((q, marks)) => { parts.push((occur, marks)); Ok(q) }
                Err(e) if e.is_alone() => { wrong.get_or_insert(e); parts.push((occur, vec![])); Ok(none()) }
                Err(e) => Err(e),
            }).collect()
        };
        let (must, filter, should, must_not) = (list("must", Occur::Must)?, self.filtering(|| list("filter", Occur::Must))?, list("should", Occur::Should)?, self.alone(|| self.filtering(|| list("must_not", Occur::MustNot)))?);
        let excluded = clauses("must_not").iter().any(|q| self.is_every(q));
        if excluded || must.iter().chain(&filter).any(is_never) || must.is_empty() && filter.is_empty() && must_not.is_empty() && !should.is_empty() && should.iter().all(is_never) {
            self.each(&none(), parts, 0, 0..0);
            return Ok(never());
        }
        if let Some(e) = wrong { return Err(e) }
        if must.is_empty() && filter.is_empty() && should.is_empty() && must_not.is_empty() { return Ok(constant(all(), boost(o)?)) }
        let required = !must.is_empty() || !filter.is_empty();
        let min = at_least(o, should.len(), required)?;
        let filters = must.len()..must.len() + filter.len();
        if min > should.len() { self.each(&none(), parts, min, filters); return Ok(none()) }
        if !required && should.is_empty() { parts.push((Occur::Must, vec![Mark::Other(all().into())])) }
        // What takes long to tell, or may fail, is only asked of records that match the rest.
        let mut late: Vec<(When, Arc<dyn Check>)> = vec![];
        let mut hold = |when: When, all: Vec<Q>| -> Vec<Q> { all.into_iter().filter_map(|q| match q.downcast::<Late>() { Ok(l) => { late.push((when, Arc::new(*l) as Arc<dyn Check>)); None } Err(q) => Some(q) }).collect() };
        let (must, must_not) = (hold(When::Must, must), hold(When::Not, must_not));
        let filter = hold(When::Must, filter.into_iter().map(|q| if q.is::<Late>() { constant(q, 0.0) } else { q }).collect());
        let should = if required && min == 0 { hold(When::Maybe, should) } else { should };
        let required = !must.is_empty() || !filter.is_empty();
        let mut clauses: Vec<(Occur, Q)> = must.into_iter().map(|q| (Occur::Must, q)).collect();
        clauses.extend(narrowed(filter).into_iter().map(|q| (Occur::Must, constant(q, 0.0))));
        clauses.extend(should.into_iter().map(|q| (Occur::Should, q)));
        clauses.extend(must_not.into_iter().map(|q| (Occur::MustNot, q)));
        // Nothing required: start from every record.
        if !required && min == 0 { clauses.push((Occur::Must, constant(all(), 0.0))) }
        let mut q: Q = Box::new(BooleanQuery::with_minimum_required_clauses(clauses, min));
        if !late.is_empty() { q = Box::new(Late::new(q, late)) }
        self.each(&q, parts, min, filters);
        Ok(boosted(q, boost(o)?))
    }

    /// Whether a query is for every record, as far as Elasticsearch sees beforehand.
    fn is_every(&self, q: &Value) -> bool {
        let Some((name, body)) = q.as_object().and_then(|o| o.iter().next()) else { return false };
        name == "match_all" || name == "bool" && body.as_object().is_some_and(Map::is_empty) || ["term", "terms", "prefix", "wildcard"].contains(&name.as_str()) && body.get("_index").is_some() && matches!(self.metadata(name, body), Ok(Some(q)) if !is_never(&q))
    }

    /// The words of a query's text, for a text field or one that was given an analyzer.
    pub fn asks(&self, f: &FieldDef, o: &Opts) -> Res<Asks> {
        let own = match &f.ty { Type::Text { search_analyzer, .. } => search_analyzer, _ => "keyword" };
        let name = o.get("analyzer").and_then(Value::as_str).unwrap_or(own);
        Asks::new(&self.mapping.analyzers.get(name)?, &text(o.get("query").unwrap_or(&Value::Null), "match")?)
    }
    pub fn ask(&self, f: &FieldDef, a: &Ask, how: &How) -> Res<Q> {
        match a {
            Ask::Word(w) => match how.fuzzy { Some(fz) => self.fuzzy_word(f, w, fz), None => self.word(f, w) },
            Ask::Start(w) => {
                let mut re = String::new();
                regex_literal(w, false, &mut re);
                re.push_str(ANY);
                re.push('*');
                Ok(constant(self.pattern(f, &re, "match_bool_prefix", None)?, 1.0))
            }
            Ask::Same(words) => self.same(f, words),
            Ask::Phrase(places, starts) => self.phrase_of(f, places, how.slop, starts.then_some(how.most)),
            Ask::Every(all) => self.several(all.iter().map(|a| self.taking(|| self.ask(f, a, how))).collect::<Res<_>>()?, Occur::Must),
            Ask::OneOf(all) => self.several(all.iter().map(|a| self.taking(|| self.ask(f, a, how))).collect::<Res<_>>()?, Occur::Should),
        }
    }
    fn several(&self, qs: Vec<(Q, Vec<Mark>)>, occur: Occur) -> Res<Q> {
        let min = (occur == Occur::Should) as usize;
        let (qs, parts): (Vec<Q>, Vec<_>) = qs.into_iter().map(|(q, marks)| (q, (occur, marks))).unzip();
        let q: Q = if qs.is_empty() { none() } else { Box::new(BooleanQuery::with_minimum_required_clauses(qs.into_iter().map(|q| (occur, q)).collect(), min)) };
        self.each(&q, parts, min, 0..0);
        Ok(q)
    }
    fn no_words(&self, o: &Opts) -> Q { if o.get("zero_terms_query").is_some_and(|z| z == "all") { constant(all(), 1.0) } else { none() } }

    /// Combine per-word queries by `operator` and `minimum_should_match`. One that isn't one of `many` is what it is, however
    /// many are asked for.
    fn combine(&self, qs: Vec<(Q, Vec<Mark>)>, many: bool, o: &Opts) -> Res<Q> {
        let and = match o.get("operator").and_then(Value::as_str).map(str::to_lowercase).as_deref() { None | Some("or") => false, Some("and") => true, Some(x) => return Err(EsError::parse(format!("[operator] must be and/or, got [{x}]"))) };
        if qs.is_empty() { return Ok(none()) }
        let min = match o.get("minimum_should_match") {
            Some(v) if !and => min_should_match(v, qs.len())?.max(1),
            // When all of them have to match, none is left that only should.
            Some(v) if many && min_should_match(v, 0)? > 0 => { self.each(&none(), qs.into_iter().map(|(_, marks)| (Occur::Must, marks)).collect(), 1, 0..0); return Ok(none()) }
            _ => 1,
        };
        let occur = if and { Occur::Must } else { Occur::Should };
        let alone = qs.len() == 1 && (!many || min < 2);
        let (mut qs, parts): (Vec<Q>, Vec<_>) = qs.into_iter().map(|(q, marks)| (q, (occur, marks))).unzip();
        let q = if alone { qs.remove(0) } else if min > qs.len() { none() } else { Box::new(BooleanQuery::with_minimum_required_clauses(qs.into_iter().map(|q| (occur, q)).collect(), if and { 0 } else { min })) };
        self.each(&q, parts, if and || alone { 0 } else { min }, 0..0);
        Ok(q)
    }

    /// The queries that look for words can't be used on places and vectors.
    fn no_places(&self, f: &FieldDef, query: &str) -> Res<()> { if let Type::Point { .. } | Type::Shape { .. } | Type::Vector(_) | Type::Feature { .. } = f.ty { Err(cant(format!("Field [{}] of type [{}] does not support {query} queries", f.path, f.type_name()))) } else { Ok(()) } }
    pub fn match_field(&self, f: &FieldDef, o: &Opts) -> Res<Q> {
        self.no_places(f, "match")?;
        let v = o.get("query").ok_or_else(|| EsError::parse("[match] requires a [query]"))?;
        let fuzzy = Fuzzy::parse(o)?;
        if analyzed(f, o) {
            let asks = self.asks(f, o)?;
            if asks.words.is_empty() { return Ok(self.no_words(o)) }
            let (all, many) = asks.anywhere(false, way_phrases(o)?)?;
            let lax = o.get("lenient") == Some(&Value::Bool(true));
            let word = |a: &Ask| match (a, &fuzzy) {
                (Ask::Word(w), None) => lenient(self.term(f, &json!(w)), lax),
                (Ask::Word(w), Some(fz)) if matches!(f.ty, Type::Keyword { .. }) => self.fuzzy_word(f, &self.normal(f, w), fz),
                _ => Err(EsError::unsupported(format!("[analyzer] with {} on [{}] of type [{}]", if fuzzy.is_some() { "[fuzziness]" } else { "synonyms" }, f.path, f.type_name()))),
            };
            return self.combine(all.iter().map(|a| self.taking(|| word(a))).collect::<Res<_>>()?, many, o)
        }
        if !matches!(f.ty, Type::Text { .. }) {
            if let (Some(fz), Type::Keyword { .. }) = (&fuzzy, &f.ty) { return self.fuzzy_word(f, &self.normal(f, &text(v, "match")?), fz) }
            let found = if fuzzy.is_some() && !f.has_words() { Err(cant(format!("Can only use fuzzy queries on keyword and text fields - not on [{}] which is of type [{}]", f.path, f.type_name()))) } else { self.term(f, v) };
            return lenient(found, o.get("lenient") == Some(&Value::Bool(true)));
        }
        let asks = self.asks(f, o)?;
        if asks.words.is_empty() { return Ok(self.no_words(o)) }
        let (all, many) = asks.anywhere(false, way_phrases(o)?)?;
        let how = How { fuzzy: fuzzy.as_ref(), slop: 0, ..How::of(o)? };
        self.combine(all.iter().map(|a| self.taking(|| self.ask(f, a, &how))).collect::<Res<_>>()?, many, o)
    }

    /// The word and every indexed word within the allowed number of typos, ranked closest first.
    pub fn fuzzy_word(&self, f: &FieldDef, word: &str, fz: &Fuzzy) -> Res<Q> {
        let field = self.place_of(f)?;
        let edits = fz.edits_for(word);
        self.mark(f, || Find::Near { word: word.into(), edits, prefix: fz.prefix, transpositions: fz.transpositions });
        if f.made.is_some() {
            let (start, dfa): (String, _) = (word.chars().take(fz.prefix).collect(), LevenshteinAutomatonBuilder::new(edits, fz.transpositions).build_dfa(word));
            return self.asking(f, Is::Like(Arc::new(move |w| w.starts_with(&start) && matches!(dfa.eval(w), Distance::Exact(_))), format!("near {word}")))
        }
        if self.outside(f) { return Ok(none()) }
        if edits == 0 { return self.unmarked(|| self.word(f, word)) }
        let one = |t: &str| self.counted(f, vec![Term::from_field_text(field, t)]);
        let ranked = self.fuzzy_words(f, word, fz)?;
        if ranked.is_empty() { return Ok(none()) }
        if f.is_plain() && !self.unscored.get() { return Err(EsError::unsupported(format!("[fuzziness] in a search in [{}] of type [match_only_text]", f.path))) }
        if f.unranked() { return Ok(constant(any(ranked.into_iter().map(|(_, t, _)| Box::new(TermQuery::new(Term::from_field_text(field, &t), IndexRecordOption::Basic)) as Q).collect()), 1.0)) }
        if self.nested.is_some() {
            let having = if self.unscored.get() { None } else { Some(ranked.iter().map(|r| self.objects_with(f, &Term::from_field_text(field, &r.1))).collect::<Res<Vec<_>>>()?.into_iter().max().unwrap_or(0)) };
            return Ok(any(ranked.into_iter().map(|(b, t, _)| Ok(boosted(self.in_objects(f, vec![Term::from_field_text(field, &t)], having)?, b.max(0.0)))).collect::<Res<_>>()?))
        }
        let df = ranked.iter().map(|r| r.2).max().unwrap();
        self.scored(f, Some(df), any(ranked.into_iter().map(|(b, t, _)| Ok(boosted(one(&t)?, b.max(0.0)))).collect::<Res<_>>()?))
    }

    /// The words that a fuzzy one stands for, the closest ones first: how close, and how many records have them.
    pub fn fuzzy_words(&self, f: &FieldDef, word: &str, fz: &Fuzzy) -> Res<Vec<(f32, String, u64)>> {
        let len = word.chars().count();
        let mut ranked: Vec<(f32, String, u64)> = self.near(f, word, fz.edits_for(word), fz.prefix, fz.transpositions)?.into_iter().map(|(t, (d, df))| (1.0 - d as f32 / len.min(t.chars().count()).max(1) as f32, t, df)).collect();
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        ranked.truncate(fz.max_expansions);
        Ok(ranked)
    }
    /// Indexed words that are a few letters off from this one: how many, and how many records have them.
    pub fn near(&self, f: &FieldDef, word: &str, edits: u8, prefix: usize, transpositions: bool) -> Res<BTreeMap<String, (u8, u64)>> {
        let field = self.slot(f)?;
        let prefix: String = word.chars().take(prefix).collect();
        let dfa = || LevenshteinAutomatonBuilder::new(edits, transpositions).build_dfa(word);
        let measure = dfa();
        let mut found = BTreeMap::new();
        for seg in self.searcher.segment_readers() {
            let inv = seg.inverted_index(field)?;
            crate::ahead::dictionary(&self.searcher, seg, field);
            let mut s = inv.terms().search(Typos(dfa())).into_stream()?;
            while s.advance() {
                if !s.key().starts_with(prefix.as_bytes()) { continue }
                let (Distance::Exact(d), Ok(t)) = (measure.eval(s.key()), std::str::from_utf8(s.key())) else { continue };
                found.entry(t.to_string()).or_insert((d, 0)).1 += s.value().doc_freq as u64;
            }
        }
        Ok(found)
    }
    /// How many records have a word.
    pub fn word_count(&self, f: &FieldDef, word: &str) -> Res<u64> { Ok(self.searcher.doc_freq(&Term::from_field_text(self.slot(f)?, &f.word(word)))?) }
    /// How many records there are, counting nested objects as records too, and what was deleted but not yet cleaned up.
    pub fn objects(&self) -> Res<u64> { self.count_objects(true) }
    pub fn records(&self) -> Res<u64> { self.count_objects(false) }
    fn count_objects(&self, deleted: bool) -> Res<u64> {
        let mut n = 0;
        for seg in self.searcher.segment_readers() {
            n += if deleted { seg.max_doc() } else { seg.num_docs() } as u64;
            for path in self.mapping.nested_paths() {
                let Some(column) = self.mapping.count_slot(&path).map(|s| seg.fast_fields().i64(s)).transpose()? else { continue };
                n += (0..seg.max_doc()).filter(|d| deleted || !seg.is_deleted(*d)).filter_map(|d| column.first(d)).sum::<i64>() as u64;
            }
        }
        Ok(n)
    }

    /// Indexed words starting with `prefix`, in order, at most `max`.
    fn completions(&self, field: Field, prefix: &str, max: usize) -> Res<Vec<Term>> {
        let mut found = BTreeSet::new();
        for seg in self.searcher.segment_readers() {
            let inv = seg.inverted_index(field)?;
            let mut s = inv.terms().range().ge(prefix.as_bytes()).into_stream()?;
            let mut n = 0;
            while n < max && s.advance() && s.key().starts_with(prefix.as_bytes()) { found.insert(s.key().to_vec()); n += 1; }
        }
        Ok(found.into_iter().take(max).filter_map(|k| Some(Term::from_field_text(field, std::str::from_utf8(&k).ok()?))).collect())
    }

    pub fn phrase(&self, f: &FieldDef, o: &Opts, last_is_prefix: bool) -> Res<Q> {
        self.no_places(f, if last_is_prefix { "match_phrase_prefix" } else { "match_phrase" })?;
        if !matches!(f.ty, Type::Text { .. }) {
            if last_is_prefix { return Err(cant(format!("Can only use phrase prefix queries on text fields - not on [{}] which is of type [{}]", f.path, f.type_name()))) }
            if analyzed(f, o) {
                let mut asks = self.asks(f, o)?;
                return match asks.words.len() { 0 => Ok(self.no_words(o)), 1 => self.term(f, &json!(asks.words.remove(0).text)), _ => Err(cant(format!("Can only use phrase queries on text fields - not on [{}] which is of type [{}]", f.path, f.type_name()))) }
            }
            return self.term(f, o.get("query").unwrap_or(&Value::Null));
        }
        let asks = self.asks(f, o)?;
        if asks.words.is_empty() { return Ok(self.no_words(o)) }
        let how = How::of(o)?;
        if asks.graph && how.slop == 0 {
            // Elasticsearch makes a span query of this one.
            if self.marking() { return Err(EsError::unsupported("[highlight] of a phrase with synonyms of several words")) }
            if self.nested.is_some() { return Err(EsError::unsupported("a phrase with synonyms of several words inside [nested]")) }
            if self.outside(f) { return Ok(none()) }
            let field = self.slot(f)?;
            let word = |w: &String| spans::Rule::Word(Term::from_field_text(field, w));
            let some = |words: &[String], start: bool| -> Res<spans::Rule> {
                let mut rules: Vec<spans::Rule> = if !start { words.iter().map(word).collect() } else { self.starting(field, words, how.most)?.into_iter().map(spans::Rule::Word).collect() };
                Ok(if rules.len() == 1 { rules.remove(0) } else { spans::Rule::Any(rules) })
            };
            let near = |mut rules: Vec<spans::Rule>| if rules.len() == 1 { rules.remove(0) } else { spans::Rule::Near { rules, slop: 0, ordered: true } };
            let rules = asks.pieces()?.into_iter().map(|p| match p {
                Piece::Same(words, last) => some(&words, last && last_is_prefix),
                Piece::Ways(ways, last) => Ok(spans::Rule::Any(ways.into_iter().map(|way| {
                    let (mut rules, mut next, n) = (vec![], 0, way.len());
                    for (i, (at, w)) in way.into_iter().enumerate() {
                        if at > next { rules.push(spans::Rule::Gap((at - next) as i64)) }
                        rules.push(some(&[w], last && last_is_prefix && i + 1 == n)?);
                        next = at + 1;
                    }
                    Ok(near(rules))
                }).collect::<Res<_>>()?)),
            }).collect::<Res<Vec<_>>>()?;
            return if rules.is_empty() { Ok(none()) } else { self.in_places(f, near(rules)) };
        }
        self.ask(f, &asks.in_order(last_is_prefix)?, &how)
    }
    /// Words one after the other. With `most`, the last is the start of a word, and stands for that many words at most.
    fn phrase_of(&self, f: &FieldDef, places: &Places, slop: u32, most: Option<usize>) -> Res<Q> {
        self.mark(f, || if let ([(_, words)], None) = (places.as_slice(), most) { Find::Words(words.clone()) } else { Find::Phrase(places.clone(), slop, most) });
        if self.outside(f) { return Ok(none()) }
        let field = self.slot(f)?;
        let mut parts: Vec<(usize, Vec<Term>)> = places.iter().map(|(p, words)| (*p, words.iter().map(|w| Term::from_field_text(field, w)).collect())).collect();
        if let (Some(most), Some((_, starts))) = (most, places.last()) {
            let ends = self.starting(field, starts, most)?;
            if ends.is_empty() { return Ok(none()) }
            parts.last_mut().expect("just looked").1 = ends;
        }
        if self.nested.is_some() && parts.len() == 1 {
            let q = any(parts.remove(0).1.into_iter().map(|t| self.in_objects(f, vec![t], None)).collect::<Res<_>>()?);
            return Ok(if f.unranked() { constant(q, 1.0) } else { q })
        }
        if parts.len() == 1 && f.unranked() { return Ok(constant(any(parts.remove(0).1.into_iter().map(|t| self.counted(f, vec![t])).collect::<Res<_>>()?), 1.0)) }
        if parts.len() == 1 { return Ok(any(parts.remove(0).1.into_iter().map(|t| self.scored(f, None, self.counted(f, vec![t])?)).collect::<Res<_>>()?)) }
        if slop > 0 {
            let mut seen = BTreeSet::new();
            if parts.iter().flat_map(|(_, terms)| terms).any(|t| !seen.insert(t)) { return Err(EsError::unsupported("[slop] in a phrase that has the same word twice")) }
        }
        if self.nested.is_some() {
            let candidates = Arc::new(BooleanQuery::new(parts.iter().map(|p| (Occur::Must, Box::new(TermSetQuery::new(p.1.iter().cloned())) as Q)).collect()));
            let bm25 = if self.unscored.get() || f.unranked() { None } else { let (docs, tokens) = self.object_words(f)?; Some(Bm25::of(docs, tokens, parts.iter().flat_map(|p| &p.1).map(|t| self.objects_with(f, t)).collect::<Res<Vec<_>>>()?)) };
            let q: Q = Box::new(OfObjects { candidates, test: Test::Look(Arc::new(InText { field, spans: f.sides[0].clone(), what: What::Phrase(parts, slop), bm25 }), self.mapping.objects_slot(f).unwrap_or_default().into(), 1.0) });
            return Ok(if f.unranked() { constant(q, 1.0) } else { q })
        }
        let plain = slop == 0 && f.lengths.is_none() && parts.iter().all(|p| p.1.len() == 1);
        let q: Q = if plain { Box::new(PhraseQuery::new_with_offset(parts.into_iter().map(|(p, mut t)| (p, t.remove(0))).collect())) } else { Box::new(Phrase { field, lengths: self.lengths(f)?, parts, slop }) };
        if f.unranked() { Ok(constant(q, 1.0)) } else { self.scored(f, None, q) }
    }
    /// Indexed words that start with one of these, about `most` in all.
    fn starting(&self, field: Field, starts: &[String], most: usize) -> Res<Vec<Term>> {
        let mut found = BTreeSet::new();
        for s in starts {
            for t in self.completions(field, s, most)? { found.insert(t); if found.len() >= most { break } }
            if found.len() > most { break }
        }
        Ok(found.into_iter().collect())
    }

    pub fn bool_prefix(&self, f: &FieldDef, o: &Opts) -> Res<Q> {
        let v = o.get("query").unwrap_or(&Value::Null);
        self.no_places(f, "match_bool_prefix")?;
        if analyzed(f, o) { return Err(EsError::unsupported(format!("[analyzer] in [match_bool_prefix] on [{}] of type [{}]", f.path, f.type_name()))) }
        // A keyword is one word, and that's the last one.
        if let Type::Keyword { .. } = f.ty && f.key.is_none() { return self.like(f, "prefix", &self.normal(f, &text(v, "match_bool_prefix")?), false) }
        if !matches!(f.ty, Type::Text { .. }) { return self.term(f, v) }
        let (all, many) = self.asks(f, o)?.anywhere(true, way_phrases(o)?)?;
        let how = How { slop: 0, ..How::of(o)? };
        self.combine(all.iter().map(|a| self.taking(|| self.ask(f, a, &how))).collect::<Res<_>>()?, many, o)
    }

    fn multi_match(&self, body: &Value) -> Res<Q> {
        let o = object(body, "multi_match")?;
        check(o, "multi_match", &["query", "fields", "type", "operator", "minimum_should_match", "tie_breaker", "fuzziness", "prefix_length", "max_expansions", "fuzzy_transpositions", "zero_terms_query", "lenient", "slop", "analyzer", "auto_generate_synonyms_phrase_query"])?;
        let kind = o.get("type").map_or(Ok("best_fields"), |t| t.as_str().ok_or_else(|| EsError::parse("[multi_match] type must be a string")))?;
        let (fields, every) = self.fields_of(o.get("fields"), "multi_match")?;
        let mut o = o.clone();
        if every { o.entry("lenient").or_insert(json!(true)); }
        let (o, lax) = (&o, o.get("lenient") == Some(&json!(true)));
        if o.contains_key("fuzziness") && ["cross_fields", "phrase", "phrase_prefix"].contains(&kind) { return Err(EsError::parse(format!("Fuzziness not allowed for type [{kind}]"))) }
        if kind == "bool_prefix" && let Some(k) = ["fuzziness", "zero_terms_query", "slop"].into_iter().find(|k| o.get(*k).is_some_and(|v| v != "none")) { return Err(EsError::unsupported(format!("[{k}] with [multi_match] type [bool_prefix]"))) }
        let tie = o.get("tie_breaker").map_or(Ok(None), |t| t.as_f64().map(|t| Some(t as f32)).ok_or_else(|| EsError::parse("[tie_breaker] must be a number")))?;
        let each = |build: &dyn Fn(&FieldDef) -> Res<Q>| -> Res<Vec<Q>> { fields.iter().map(|(f, b)| Ok(boosted(self.part(|| lenient(build(f), lax))?, *b))).collect() };
        let q = match kind {
            "best_fields" => best_of(each(&|f| self.match_field(f, o))?, tie.unwrap_or(0.0)),
            "most_fields" => best_of(each(&|f| self.match_field(f, o))?, tie.unwrap_or(1.0)),
            "phrase" => best_of(each(&|f| self.phrase(f, o, false))?, tie.unwrap_or(0.0)),
            "phrase_prefix" => best_of(each(&|f| self.phrase(f, o, true))?, tie.unwrap_or(0.0)),
            "bool_prefix" if fields.iter().any(|(f, _)| f.made.is_some()) => return Err(EsError::unsupported("[multi_match] type [bool_prefix] on a runtime field")),
            "bool_prefix" => best_of(each(&|f| self.bool_prefix(f, o))?, tie.unwrap_or(1.0)),
            "cross_fields" => self.cross_fields(&fields, o)?,
            other => return Err(EsError::parse(format!("Speir doesn't support [multi_match] type [{other}]"))),
        };
        Ok(boosted(q, boost(o)?))
    }

    /// Treat the fields as one big field: each word may be in any of them.
    pub fn cross_fields(&self, fields: &[(Arc<FieldDef>, f32)], o: &Opts) -> Res<Q> {
        let mut text_fields = vec![];
        for (f, b) in fields {
            let Type::Text { search_analyzer, .. } = &f.ty else { return Err(EsError::unsupported(format!("[cross_fields] on [{}], which isn't a text field", f.path))) };
            if self.outside(f) { return Err(EsError::unsupported(format!("[cross_fields] on [{}], in nested objects", f.path))) }
            if f.is_plain() { return Err(EsError::unsupported(format!("[cross_fields] on [{}] of type [match_only_text]", f.path))) }
            text_fields.push((&**f, *b, search_analyzer));
        }
        let Some((first, _, analyzer)) = text_fields.first().copied() else { return Ok(none()) };
        if text_fields.iter().any(|(_, _, a)| *a != analyzer) { return Err(EsError::unsupported("[cross_fields] over fields with different analyzers")) }
        let (all, many) = self.asks(first, o)?.anywhere(false, way_phrases(o)?)?;
        if all.is_empty() { return Ok(self.no_words(o)) }
        let fields: Vec<(&FieldDef, f32)> = text_fields.iter().map(|(f, b, _)| (*f, *b)).collect();
        self.combine(all.iter().map(|a| self.taking(|| self.ask_all(&fields, a))).collect::<Res<_>>()?, many, o)
    }
    /// One part of a text, in any of some fields.
    fn ask_all(&self, fields: &[(&FieldDef, f32)], a: &Ask) -> Res<Q> {
        let words = match a {
            Ask::Word(w) | Ask::Start(w) => std::slice::from_ref(w),
            Ask::Same(words) => words,
            Ask::Phrase(places, _) => return Ok(best_of(fields.iter().map(|(f, b)| Ok(boosted(self.part(|| self.phrase_of(f, places, 0, None))?, *b))).collect::<Res<_>>()?, 0.0)),
            Ask::Every(all) => return self.several(all.iter().map(|a| self.taking(|| self.ask_all(fields, a))).collect::<Res<_>>()?, Occur::Must),
            Ask::OneOf(all) => return self.several(all.iter().map(|a| self.taking(|| self.ask_all(fields, a))).collect::<Res<_>>()?, Occur::Should),
        };
        // A word is as rare as it is in the field that has it most, and very slightly rarer in each field that has it less.
        let mut terms = vec![];
        for (f, b) in fields { for w in words { let t = Term::from_field_text(self.slot(f)?, w); terms.push((if self.nested.is_some() { self.objects_with(f, &t)? } else { self.searcher.doc_freq(&t)? }, *f, *b, t, w)) } }
        terms.sort_by_key(|(n, ..)| std::cmp::Reverse(*n));
        let (mut last, mut shared) = (terms[0].0, terms[0].0);
        let (mut each, mut marks) = (vec![], vec![]);
        for (n, f, b, t, w) in terms {
            if n < last { shared += 1; last = n }
            let q = if self.nested.is_some() { self.in_objects(f, vec![t], Some(shared))? } else { self.scored(f, Some(shared), self.counted(f, vec![t])?)? };
            marks.extend(self.together(&q, vec![Mark::In(f.path.clone(), Find::Shared(w.clone()))]));
            each.push(boosted(q, b));
        }
        let q = best_of(each, 0.0);
        let marks = self.together(&q, marks);
        self.put(|| marks);
        Ok(q)
    }
}

/// Whether a query splits its text into words for a field that doesn't do that by itself.
fn analyzed(f: &FieldDef, o: &Opts) -> bool { !matches!(f.ty, Type::Text { .. }) && o.get("analyzer").and_then(Value::as_str).is_some_and(|a| a != "keyword") }

/// The options for looking for one part of a text.
pub struct How<'o> { pub fuzzy: Option<&'o Fuzzy>, pub slop: u32, pub most: usize }
impl How<'_> {
    pub fn of(o: &Opts) -> Res<Self> {
        let slop = o.get("slop").map_or(Ok(0), |s| s.as_u64().ok_or_else(|| EsError::parse("[slop] must be a whole number")))? as u32;
        Ok(How { fuzzy: None, slop, most: o.get("max_expansions").and_then(Value::as_u64).unwrap_or(50) as usize })
    }
}
/// Whether synonyms of several words are phrases, or only words that all have to be there.
pub fn way_phrases(o: &Opts) -> Res<bool> { o.get("auto_generate_synonyms_phrase_query").map_or(Ok(true), |v| v.as_bool().ok_or_else(|| EsError::parse("[auto_generate_synonyms_phrase_query] must be true or false"))) }
