//! `more_like_this`: a search for the words that say the most about some text or some records.
//!
//! Which words those are follows Apache Lucene's MoreLikeThis (see NOTICE), down to the order in which it looks at them,
//! since that decides between words that say as much.
use crate::analysis::tokens;
use crate::error::{EsError, Res};
use crate::fields::collect;
use crate::mapping::{FieldDef, IGNORED, ROUTING, Type, plain_text};
use crate::query::*;
use crate::score::java_hash;
use crate::search::{glob, record};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use tantivy::query::{BooleanQuery, Occur};

const LONGEST_TEXT: usize = 5000;

/// Words and how often they were seen, in the order they were first seen in.
#[derive(Default)]
struct Words { count: Vec<(String, u64)>, at: HashMap<String, usize> }
impl Words {
    fn add(&mut self, w: String, n: u64) {
        if let Some(i) = self.at.get(&w) { self.count[*i].1 += n } else { self.at.insert(w.clone(), self.count.len()); self.count.push((w, n)) }
    }
    /// In the order of a Java HashMap.
    fn hashed(mut self) -> Vec<(String, u64)> {
        let mut size = 16usize;
        while self.count.len() * 4 > size * 3 { size *= 2 }
        self.count.sort_by_key(|(w, _)| { let h = java_hash(w) as u32; (h ^ (h >> 16)) as usize & (size - 1) });
        self.count
    }
}

/// Lucene's queue of the best few, worst first. Between equals, its way of keeping them decides.
struct Best { heap: Vec<(f32, (usize, String))>, most: usize }
impl Best {
    fn offer(&mut self, score: f32, w: (usize, String)) {
        if self.heap.len() < self.most {
            self.heap.push((score, w));
            let mut i = self.heap.len();
            while i > 1 && self.heap[i - 1].0 < self.heap[i / 2 - 1].0 { self.heap.swap(i - 1, i / 2 - 1); i /= 2 }
        } else if self.heap.first().is_some_and(|worst| worst.0 < score) { self.heap[0] = (score, w); self.sink() }
    }
    fn sink(&mut self) {
        let (mut i, n) = (1, self.heap.len());
        loop {
            let mut j = i * 2;
            if j < n && self.heap[j].0 < self.heap[j - 1].0 { j += 1 }
            if j > n || self.heap[j - 1].0 >= self.heap[i - 1].0 { return }
            self.heap.swap(i - 1, j - 1);
            i = j;
        }
    }
    fn pop(&mut self) -> Option<(f32, (usize, String))> {
        if self.heap.is_empty() { return None }
        let worst = self.heap.swap_remove(0);
        self.sink();
        Some(worst)
    }
}

/// Which words count, and for how much.
struct Rules { most: usize, seen: i64, least: i64, common: i64, shortest: i64, longest: i64, stop: HashSet<String>, skip: HashSet<(String, String)>, boost: f32, records: u64 }
impl Rules {
    fn wants(&self, field: &str, w: &str) -> bool {
        let n = w.encode_utf16().count() as i64;
        !(self.shortest > 0 && n < self.shortest || self.longest > 0 && n > self.longest || self.stop.contains(w) || !self.skip.is_empty() && self.skip.contains(&(field.to_string(), w.to_string())))
    }
    /// A query for the best words. Each is looked for in the field where the most records have it.
    fn pick(&self, ctx: &Ctx, fields: &[Arc<FieldDef>], words: Words, out: &mut Vec<Q>) -> Res<()> {
        let mut best = Best { heap: vec![], most: self.most.min(words.count.len()) };
        for (w, n) in words.hashed() {
            if self.seen > 0 && (n as i64) < self.seen { continue }
            let (mut records, mut field) = (0, 0);
            for (i, f) in fields.iter().enumerate().filter(|(_, f)| f.indexed && f.slot.is_some()) { let n = ctx.word_count(f, &w)?; if n > records { (records, field) = (n, i) } }
            if records == 0 || self.least > 0 && (records as i64) < self.least || records as i64 > self.common { continue }
            let rare = (((self.records + 1) as f64 / (records + 1) as f64).ln() + 1.0) as f32;
            best.offer(n as f32 * rare, (field, w));
        }
        let mut first = None;
        while let Some((score, w)) = best.pop() {
            let q = ctx.word(&fields[w.0], &w.1)?;
            out.push(if self.boost > 0.0 { boosted(q, self.boost * score / *first.get_or_insert(score)) } else { q });
        }
        Ok(())
    }
}

/// Text to be like, or a record.
enum Like { Text(String), Item(Item) }
struct Item { id: Option<String>, doc: Option<Value>, fields: Vec<String>, routing: Option<String>, version: Option<u64> }
fn likes(ctx: &Ctx, v: Option<&Value>) -> Res<Vec<Like>> {
    let list: Vec<&Value> = match v { None | Some(Value::Null) => vec![], Some(Value::Array(a)) => a.iter().collect(), Some(one) => vec![one] };
    list.into_iter().map(|v| {
        let Value::Object(o) = v else { return text(v, "more_like_this").map(Like::Text) };
        if let Some(k) = o.keys().find(|k| !["_index", "_id", "doc", "fields", "routing", "version"].contains(&k.as_str())) {
            return Err(if ["per_field_analyzer", "version_type"].contains(&k.as_str()) { EsError::unsupported(format!("[{k}] in [more_like_this]")) } else { EsError::parse(format!("failed to parse More Like This item. unknown field [{k}]")) });
        }
        let word = |k: &str| o.get(k).filter(|v| !v.is_null()).map(|v| text(v, "more_like_this")).transpose()?.map_or(Ok(None), |s| Ok::<_, EsError>(Some(s)));
        let item = Item { id: word("_id")?, doc: o.get("doc").cloned(), fields: names(o.get("fields"))?, routing: word("routing")?, version: o.get("version").and_then(Value::as_u64) };
        if item.id.is_some() == item.doc.is_some() { return Err(EsError::parse("failed to parse More Like This item. either [id] or [doc] can be specified, but not both!")) }
        if word("_index")?.is_some_and(|i| i != ctx.index.name) { return Err(EsError::unsupported("records of another index in [more_like_this]")) }
        Ok(Like::Item(item))
    }).collect()
}
fn names(v: Option<&Value>) -> Res<Vec<String>> {
    match v { None | Some(Value::Null) => Ok(vec![]), Some(Value::Array(a)) => a.iter().map(|v| text(v, "more_like_this")).collect(), Some(_) => Err(EsError::parse("[more_like_this] needs a list of [fields]")) }
}
fn has_words(f: &FieldDef) -> bool { f.key.is_none() && matches!(f.ty, Type::Text { .. } | Type::Keyword { wildcard: false, .. }) }
fn without_nulls(v: &Value) -> Value {
    match v { Value::Object(o) => o.iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), without_nulls(v))).collect(), Value::Array(a) => a.iter().filter(|v| !v.is_null()).map(without_nulls).collect(), v => v.clone() }
}

type Found = BTreeMap<String, (Arc<FieldDef>, Vec<(String, u64)>)>;

impl Ctx<'_> {
    pub fn more_like_this(&self, body: &Value) -> Res<Q> {
        let o = object(body, "more_like_this")?;
        check(o, "more_like_this", &["fields", "like", "unlike", "max_query_terms", "min_term_freq", "min_doc_freq", "max_doc_freq", "min_word_length", "max_word_length", "stop_words", "analyzer", "minimum_should_match", "fail_on_unsupported_field", "boost_terms", "include"])?;
        if self.marking() { return Err(EsError::unsupported("[highlight] with [more_like_this]")) }
        let number = |k: &str, d: i64| o.get(k).map_or(Ok(d), |v| v.as_i64().or_else(|| v.as_str()?.parse().ok()).ok_or_else(|| EsError::parse(format!("[more_like_this] failed to parse field [{k}]"))));
        let flag = |k: &str, d: bool| o.get(k).map_or(Ok(d), |v| v.as_bool().ok_or_else(|| EsError::parse(format!("[{k}] must be true or false"))));
        let (like, unlike) = (likes(self, o.get("like"))?, likes(self, o.get("unlike"))?);
        if like.is_empty() { return Err(EsError::parse("more_like_this requires 'like' to be specified")) }
        let most = number("max_query_terms", 25)?;
        if most <= 0 { return Err(EsError::parse("[more_like_this] requires 'maxQueryTerms' to be greater than 0")) }

        let every = o.get("fields").is_none_or(Value::is_null);
        let mut fields = names(o.get("fields"))?;
        if !every && fields.is_empty() { return Err(EsError::parse("more_like_this requires 'fields' to be non-empty")) }
        let strict = flag("fail_on_unsupported_field", true)?;
        let odd = |n: &String| self.mapping.field(n).is_some_and(|f| !has_words(&f) || f.path == IGNORED || f.path == ROUTING);
        if let Some(n) = fields.iter().find(|n| odd(n)).filter(|_| strict) { return Err(cant(format!("more_like_this only supports text/keyword fields: [{n}]"))) }
        fields.retain(|n| !odd(n));
        if !every && fields.is_empty() { return Ok(none()) }

        // Text is split into words the way the first field does it.
        let analyzer = o.get("analyzer").map(|a| text(a, "more_like_this")).transpose()?;
        let plain = |list: &[Like]| list.iter().any(|l| matches!(l, Like::Text(_)));
        let first = if plain(&like) || plain(&unlike) {
            let name = fields.first().ok_or_else(|| cant("[more_like_this] query cannot infer the field to analyze the free text, you should update the [index.query.default_field] index setting to a field that exists in the mapping or set the [fields] option in the query.".into()))?;
            match self.mapping.field(name) {
                Some(f) => Some((f.path.clone(), Some(f))),
                None if analyzer.is_some() => Some((name.clone(), None)),
                None => return Err(EsError::bad(format!("No analyzer configured for field {name}"))),
            }
        } else { None };
        let split = |s: &str| -> Res<Vec<String>> {
            let f = first.as_ref().and_then(|f| f.1.as_ref());
            Ok(match (&analyzer, f.map(|f| &f.ty)) {
                (Some(a), _) | (None, Some(Type::Text { analyzer: a, .. })) => tokens(&self.mapping.analyzers.get(a).map_err(|e| EsError::bad(e.reason))?, s).into_iter().take(LONGEST_TEXT).map(|t| t.text).collect(),
                _ => f.map(|f| self.normal(f, s)).into_iter().collect(),
            })
        };

        let mut rules = Rules {
            most: most as usize, seen: number("min_term_freq", 2)?, least: number("min_doc_freq", 5)?, common: number("max_doc_freq", i32::MAX as i64)?, shortest: number("min_word_length", 0)?, longest: number("max_word_length", 0)?,
            stop: names(o.get("stop_words"))?.into_iter().collect(), skip: HashSet::new(),
            boost: o.get("boost_terms").map_or(Ok(0.0), |v| v.as_f64().map(|b| b as f32).ok_or_else(|| EsError::parse("[boost_terms] must be a number")))?, records: self.records()?,
        };
        if rules.boost < 0.0 { return Err(EsError::bad(format!("boost must be a positive float, got {:?}", rules.boost))) }
        let mut skip = HashSet::new();
        for l in &unlike {
            match l {
                Like::Text(s) => { let f = first.as_ref().expect("there is text"); for w in split(s)? { skip.insert((f.0.clone(), w)); } }
                // Elasticsearch forgets about these when there's only text to be like.
                Like::Item(_) if !like.iter().any(|l| matches!(l, Like::Item(_))) => {}
                Like::Item(i) => for (path, (_, words)) in self.words_of(i, &fields)? { for (w, _) in words { skip.insert((path.clone(), w)); } },
            }
        }
        rules.skip = skip;

        let spec = o.get("minimum_should_match").cloned().unwrap_or(json!("30%"));
        let group = |qs: Vec<Q>| -> Res<Option<Q>> {
            let min = min_should_match(&spec, qs.len())?.max(1);
            Ok(if qs.is_empty() || min > qs.len() { None } else { Some(Box::new(BooleanQuery::with_minimum_required_clauses(qs.into_iter().map(|q| (Occur::Should, q)).collect(), min))) })
        };
        let (mut records, mut seen): (BTreeMap<String, (Arc<FieldDef>, Words)>, Words) = Default::default();
        let mut ids = vec![];
        for l in &like {
            match l {
                Like::Text(s) => { let f = first.as_ref().expect("there is text"); for w in split(s)? { if rules.wants(&f.0, &w) { seen.add(w, 1) } } }
                Like::Item(i) => {
                    ids.extend(i.id.clone());
                    for (path, (f, words)) in self.words_of(i, &fields)? {
                        let all = &mut records.entry(path).or_insert_with(|| (f.clone(), Words::default())).1;
                        for (w, n) in words { if rules.wants(&f.path, &w) { all.add(w, n) } }
                    }
                }
            }
        }
        let mut parts = vec![];
        for (_, (f, words)) in records { rules.pick(self, &[f], words, &mut parts)? }
        let mut found: Vec<Q> = group(parts)?.into_iter().collect();
        if first.is_some() {
            let named: Vec<Arc<FieldDef>> = fields.iter().filter_map(|n| self.mapping.field(n)).collect();
            for f in &named { self.own_words(f)? }
            let mut parts = vec![];
            rules.pick(self, &named, seen, &mut parts)?;
            found.extend(group(parts)?);
        }
        if found.is_empty() { return Ok(none()) }
        let q = any(found);
        if ids.is_empty() || flag("include", false)? { return Ok(boosted(q, boost(o)?)) }
        let same = self.query(&json!({"ids": {"values": ids}}))?;
        Ok(boosted(Box::new(BooleanQuery::new(vec![(Occur::Must, q), (Occur::MustNot, same)])), boost(o)?))
    }

    /// Nested objects are records of their own to Elasticsearch, so it counts their words differently.
    fn own_words(&self, f: &FieldDef) -> Res<()> { if f.nested.is_some() { Err(EsError::unsupported(format!("[more_like_this] on [{}], in a nested field; use [fields] to name the others", f.path))) } else { Ok(()) } }

    /// The words of a record in each of these fields, or in all of them.
    fn words_of(&self, item: &Item, fields: &[String]) -> Res<Found> {
        let mut out = Found::new();
        let mut put = |f: Arc<FieldDef>, values: Vec<String>| -> Res<()> {
            if values.is_empty() { return Ok(()) }
            self.own_words(&f)?;
            let mut count: BTreeMap<String, u64> = BTreeMap::new();
            if let Type::Text { analyzer, .. } = &f.ty { let a = self.mapping.analyzers.get(analyzer)?; for v in &values { for t in tokens(&a, v) { *count.entry(t.text).or_default() += 1 } } } else { for v in values { *count.entry(v).or_default() += 1 } }
            out.insert(f.path.clone(), (f, count.into_iter().collect()));
            Ok(())
        };
        // Elasticsearch looks at all fields of a record that comes with the search, whichever ones were asked for.
        let (source, routing, asked) = if let Some(id) = &item.id {
            let Some(r) = record(self.index, id, item.routing.as_deref(), self.only)? else { return Ok(out) };
            if item.version.is_some_and(|v| v != r.version) { return Ok(out) }
            (without_nulls(&r.source), r.routing, if item.fields.is_empty() { fields } else { &item.fields })
        } else {
            let doc = item.doc.clone().unwrap_or_default();
            // One that can't be a record is left out without a word about it.
            if self.mapping.document(self.searcher.schema(), "", None, &doc).is_err_and(|e| e.kind != "unsupported_operation_exception") { return Ok(out) }
            (doc, item.routing.clone(), item.fields.as_slice())
        };
        let own = |f: &FieldDef| asked.is_empty() || asked.iter().any(|n| if n.contains('*') { glob(n, &f.path) || self.mapping.matching(n).iter().any(|(_, m)| m.path == f.path) } else { self.mapping.field(n).is_some_and(|m| m.path == f.path) });
        let mut ignored = vec![];
        for f in self.mapping.fields() {
            if let Type::Flattened { .. } = f.ty { if item.doc.is_some() && own(f) && !collect(self.mapping, f, &source, None, None).0.is_empty() { return Err(EsError::unsupported(format!("[more_like_this] on a record with the flattened field [{}]", f.path))) } continue }
            let (values, left_out) = collect(self.mapping, f, &source, None, None);
            if !left_out.is_empty() { ignored.push(f.path.clone()) }
            if has_words(f) && f.indexed && own(f) { put(f.clone(), values.iter().filter_map(plain_text).collect())? }
        }
        let wide = |name: &str| asked.is_empty() || asked.iter().any(|n| n.contains('*') && glob(n, name));
        if wide(IGNORED) && let Some(f) = self.mapping.field(IGNORED) { put(f, ignored)? }
        if wide(ROUTING) && let Some(f) = self.mapping.field(ROUTING) { put(f, routing.into_iter().collect())? }
        Ok(out)
    }
}
