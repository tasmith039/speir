//! `sparse_vector` and `rank_features` fields, which hold words with a weight each, and `rank_feature` ones, which hold a number
//! that makes a record count for more.
//!
//! A weight is kept with 8 bits after the point, as Lucene does. That makes it a number of 16 bits, which is kept as the word's
//! place in the text, together with which of the field's objects the word is in.
use crate::error::{EsError, Res};
use crate::fields::single;
use crate::look::{Look, Scan, See};
use crate::mapping::{self, FieldDef, Type};
use crate::places::Found;
use crate::query::{Ctx, Opts, Q, any, boost, cant, check, none, object, text};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tantivy::columnar::Column;
use tantivy::postings::{Postings, SegmentPostings};
use tantivy::query::{EmptyScorer, EnableScoring, Explanation, Query, Scorer, TermQuery, Weight};
use tantivy::schema::IndexRecordOption;
use tantivy::tokenizer::{PreTokenizedString, Token};
use tantivy::{DocId, DocSet, InvertedIndexReader, Score, SegmentReader, TERMINATED, TantivyError, Term};

/// The queries that are in this file.
pub const WEIGHTS: [&str; 3] = ["sparse_vector", "weighted_tokens", "rank_feature"];

/// A weight as a record has it: a number above 0, or the text of one. `name` and `field` say what it's of, if it's wrong.
pub fn weight(v: &Value, name: &str, field: &str) -> Result<f32, String> {
    let n = match v { Value::Number(n) => n.as_f64().unwrap_or(f64::NAN) as f32, v => { let s = v.as_str().map_or_else(|| v.to_string(), str::to_string); s.trim().parse().map_err(|_| if s.trim().is_empty() { "empty String".into() } else { format!("For input string: \"{s}\"") })? } };
    let shown = crate::numbers::java_single(n);
    if n < f32::MIN_POSITIVE { return Err(format!("featureValue must be a positive normal float, got: {shown} for feature {name} on field {field} which is less than the minimum positive normal float: 1.1754944E-38")) }
    if !n.is_finite() { return Err(format!("featureValue must be finite, got: {shown} for feature {name} on field {field}")) }
    Ok(n)
}
/// A weight as it's kept. Where less is better, that's 1 divided by it, so that more is better for all of them.
pub fn kept(w: f32, up: bool) -> f32 { value(code(if up { w } else { 1.0 / w })) }
fn code(w: f32) -> u32 { w.to_bits() >> 15 }
fn value(code: u32) -> f32 { f32::from_bits(code << 15) }

/// A field's words in one record, in the form Tantivy takes. Each has the number of the object it's in, and its weight.
pub fn written(mut words: Vec<(String, u32, f32)>) -> PreTokenizedString {
    words.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)).then(b.2.total_cmp(&a.2)));
    // The same word twice in one object counts once, with the higher weight.
    words.dedup_by(|b, a| (&a.0, a.1) == (&b.0, b.1));
    PreTokenizedString { text: String::new(), tokens: words.into_iter().map(|(text, nth, w)| Token { position: (nth << 16 | code(w)) as usize, text, ..Token::default() }).collect() }
}

/// Which words of a query to leave out: those that nearly every record has, and that don't weigh much.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pruning { often: f32, light: f32, only: bool }
impl Pruning {
    const USUAL: Pruning = Pruning { often: 5.0, light: 0.4, only: false };
    fn read(v: &Value) -> Result<Self, String> {
        let o = v.as_object().ok_or("[pruning_config] must be an object")?;
        let mut p = Self::USUAL;
        for (k, v) in o {
            let number = || v.as_f64().or_else(|| v.as_str()?.parse().ok()).map(|n| n as f32).ok_or_else(|| format!("[{k}] must be a number, got {v}"));
            match k.as_str() {
                "tokens_freq_ratio_threshold" => { p.often = number()?; if !(1.0..=100.0).contains(&p.often) { return Err(format!("[tokens_freq_ratio_threshold] must be between [1] and [100], got {}", crate::numbers::java_single(p.often))) } }
                "tokens_weight_threshold" => { p.light = number()?; if !(0.0..=1.0).contains(&p.light) { return Err("[tokens_weight_threshold] must be between 0 and 1".into()) } }
                "only_score_pruned_tokens" => p.only = v.as_bool().or_else(|| v.as_str()?.parse().ok()).ok_or_else(|| format!("[{k}] must be true or false, got {v}"))?,
                _ => return Err(format!("[pruning_config] unknown field [{k}]")),
            }
        }
        Ok(p)
    }
    /// The `index_options` of a field, in the form Elasticsearch shows them. `None` when there's nothing to show.
    pub fn shown(v: &Value) -> Result<Option<Value>, String> {
        let o = v.as_object().ok_or("index_options should be a map")?;
        if let Some(k) = o.keys().find(|k| !["prune", "pruning_config"].contains(&k.as_str())) { return Err(format!("[index_options] unknown field [{k}]")) }
        let prune = o.get("prune").map(|v| v.as_bool().or_else(|| v.as_str()?.parse().ok()).ok_or_else(|| format!("[index_options] prune must be true or false, got {v}"))).transpose()?;
        let mut out = json!({});
        if let Some(p) = prune { out["prune"] = json!(p) }
        if let Some(c) = o.get("pruning_config") {
            let c = Self::read(c)?;
            if prune != Some(true) { return Err("[index_options] field [pruning_config] should only be set if [prune] is set to true".into()) }
            if c == Self::USUAL { return Ok(None) }
            out["pruning_config"] = json!({"tokens_freq_ratio_threshold": single(c.often), "tokens_weight_threshold": single(c.light)});
            if c.only { out["pruning_config"]["only_score_pruned_tokens"] = json!(true) }
        }
        Ok(Some(out))
    }
}

/// What a weight comes to in the score. The boost is part of it, as that's where Lucene rounds.
#[derive(Clone, Copy, Debug)]
enum How { Times(f32), Saturation(f32), Log(f32), Sigmoid(f32, f32) }
impl How {
    fn score(self, w: f32, boost: f32) -> f32 {
        match self {
            How::Times(q) => boost * q * w,
            How::Saturation(pivot) => boost * (1.0 - pivot / (w + pivot)),
            How::Log(scale) => (f64::from(boost) * f64::from(scale + w).ln()) as f32,
            How::Sigmoid(pivot, power) => { let p = f64::from(pivot).powf(f64::from(power)); (f64::from(boost) * (1.0 - p / (f64::from(w).powf(f64::from(power)) + p))) as f32 }
        }
    }
}

/// The records with a word, by its weight there.
#[derive(Clone, Debug)]
struct Word { term: Term, how: How }
impl Query for Word { fn weight(&self, _: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> { Ok(Box::new(self.clone())) } }
impl Weight for Word {
    fn scorer(&self, reader: &SegmentReader, boost: Score) -> tantivy::Result<Box<dyn Scorer>> {
        Ok(match reader.inverted_index(self.term.field())?.read_postings(&self.term, IndexRecordOption::WithFreqsAndPositions)? { Some(postings) => Box::new(WordScorer { postings, how: self.how, boost, places: vec![] }), None => Box::new(EmptyScorer) })
    }
    fn explain(&self, reader: &SegmentReader, doc: DocId) -> tantivy::Result<Explanation> {
        let mut s = self.scorer(reader, 1.0)?;
        if s.doc() > doc || s.seek(doc) != doc { return Err(TantivyError::InvalidArgument(format!("document {doc} doesn't match"))) }
        Ok(Explanation::new("weight", s.score()))
    }
}
struct WordScorer { postings: SegmentPostings, how: How, boost: f32, places: Vec<u32> }
impl DocSet for WordScorer {
    fn advance(&mut self) -> DocId { self.postings.advance() }
    fn seek(&mut self, target: DocId) -> DocId { if target > self.postings.doc() { self.postings.seek(target) } else { self.postings.doc() } }
    fn doc(&self) -> DocId { self.postings.doc() }
    fn size_hint(&self) -> u32 { self.postings.size_hint() }
}
impl Scorer for WordScorer { fn score(&mut self) -> Score { self.postings.positions(&mut self.places); self.places.iter().map(|p| self.how.score(value(p & 0xffff), self.boost)).fold(0.0, f32::max) } }

/// The same for the objects of a nested field.
#[derive(Clone, Debug)]
struct Words(Vec<Word>);
struct SeeWords { index: Arc<InvertedIndexReader>, words: Mutex<(DocId, Vec<(Word, SegmentPostings)>)> }
impl Look for Words {
    fn open(&self, reader: &SegmentReader) -> tantivy::Result<Option<Box<dyn See>>> {
        let Some(first) = self.0.first() else { return Ok(None) };
        let index = reader.inverted_index(first.term.field())?;
        let mut words = vec![];
        for w in &self.0 { if let Some(p) = index.read_postings(&w.term, IndexRecordOption::WithFreqsAndPositions)? { words.push((w.clone(), p)) } }
        Ok((!words.is_empty()).then(|| Box::new(SeeWords { index, words: Mutex::new((0, words)) }) as Box<dyn See>))
    }
}
impl See for SeeWords {
    fn see(&self, doc: DocId, mine: &dyn Fn(usize) -> bool) -> Option<f64> {
        let (mut found, mut places) = (None, vec![]);
        let mut words = self.words.lock().expect("nothing panics here");
        let back = std::mem::replace(&mut words.0, doc) > doc;
        for (w, postings) in &mut words.1 {
            // It only goes forward, but the hits to show are in another order.
            if back && postings.doc() > doc { let Ok(Some(p)) = self.index.read_postings(&w.term, IndexRecordOption::WithFreqsAndPositions) else { continue }; *postings = p }
            if postings.doc() < doc { postings.seek(doc); }
            if postings.doc() != doc { continue }
            postings.positions(&mut places);
            if let Some(p) = places.iter().find(|p| mine((*p >> 16) as usize)) { *found.get_or_insert(0.0) += f64::from(w.how.score(value(p & 0xffff), 1.0)) }
        }
        found
    }
}
/// The number of a `rank_feature` field.
#[derive(Clone, Debug)]
struct Number { slot: String, how: How }
struct SeeNumber { column: Column<f64>, how: How }
impl Look for Number { fn open(&self, r: &SegmentReader) -> tantivy::Result<Option<Box<dyn See>>> { Ok(r.fast_fields().column_opt(&self.slot)?.map(|column| Box::new(SeeNumber { column, how: self.how }) as Box<dyn See>)) } }
impl See for SeeNumber { fn see(&self, doc: DocId, mine: &dyn Fn(usize) -> bool) -> Option<f64> { self.column.values_for_doc(doc).enumerate().find(|(i, _)| mine(*i)).map(|(_, v)| f64::from(self.how.score(v as f32, 1.0))) } }

/// What a query on weights comes to: in which field, what to look for there, and the boost.
pub struct Weighing { field: Arc<FieldDef>, what: What, boost: f32 }
enum What { Words(Vec<Word>), Number(Number, Q) }
impl Weighing {
    /// As a query on records.
    pub fn query(self) -> Q {
        match self.what {
            What::Words(w) => crate::query::boosted(any(w.into_iter().map(|w| Box::new(w) as Q).collect()), self.boost),
            What::Number(n, all) => crate::query::boosted(Box::new(Scan { candidates: all.into(), look: Arc::new(n) }), self.boost),
        }
    }
    /// As something to look for in nested objects.
    pub fn found(self) -> Found {
        match self.what {
            What::Words(w) => Found { field: self.field, candidates: any(w.iter().map(|w| Box::new(TermQuery::new(w.term.clone(), IndexRecordOption::Basic)) as Q).collect()), look: Arc::new(Words(w)), score: self.boost },
            What::Number(n, _) => Found { field: self.field, candidates: crate::query::all(), look: Arc::new(n), score: self.boost },
        }
    }
}

fn wrong(what: &str, why: String) -> EsError { EsError::new(400, "x_content_parse_exception", format!("[{what}] {why}")) }
fn as_number(v: &Value) -> Option<f32> { v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()).map(|n| n as f32) }

impl Ctx<'_> {
    pub fn weighing(&self, name: &str, body: &Value) -> Res<Option<Weighing>> {
        match name {
            "sparse_vector" => {
                let o = object(body, name)?;
                check(o, name, &["field", "query_vector", "inference_id", "query", "prune", "pruning_config"])?;
                let field = o.get("field").map(|f| text(f, name)).transpose()?.ok_or_else(|| EsError::parse("[sparse_vector] Required [field]"))?;
                if o.contains_key("inference_id") || o.contains_key("query") { return Err(EsError::unsupported("[inference_id] in [sparse_vector], as it has no models; it takes a [query_vector]")) }
                let tokens = o.get("query_vector").and_then(Value::as_object).ok_or_else(|| EsError::parse("[sparse_vector] requires one of [query_vector] or [inference_id] for sparse_vector fields"))?;
                let tokens = tokens.iter().map(|(k, v)| Ok((k.clone(), v.as_f64().ok_or_else(|| EsError::parse(format!("weight must be a number, was [{}]", v.as_str().map_or_else(|| v.to_string(), str::to_string))))? as f32))).collect::<Res<Vec<_>>>()?;
                let flag = |v: &Value| v.as_bool().or_else(|| v.as_str()?.parse().ok()).ok_or_else(|| wrong(name, "[prune] must be true or false".into()));
                let prune = o.get("prune").map(flag).transpose()?;
                let config = o.get("pruning_config").map(|c| Pruning::read(c).map_err(|why| wrong(name, format!("failed to parse field [pruning_config]: {why}")))).transpose()?;
                let of = self.mapping.field(&field).map_or(Value::Null, |f| self.mapping.definition(&f.path)["index_options"].clone());
                let pruning = prune.unwrap_or(of["prune"] != false).then(|| config.or_else(|| Pruning::read(&of["pruning_config"]).ok()).unwrap_or(Pruning::USUAL));
                self.tokens(&field, tokens, pruning, boost(o)?)
            }
            "weighted_tokens" => {
                let (field, o) = crate::query::field_body(body, name, "tokens")?;
                check(&o, name, &["tokens", "pruning_config"])?;
                // Either `{word: weight, …}` or a list of such objects.
                let lists: Vec<&Opts> = match o.get("tokens") { Some(Value::Object(t)) => vec![t], Some(Value::Array(a)) => a.iter().filter_map(Value::as_object).collect(), _ => return Err(EsError::parse("[weighted_tokens] requires [tokens]")) };
                let tokens = lists.into_iter().flatten().map(|(k, v)| Ok((k.clone(), as_number(v).ok_or_else(|| EsError::parse(format!("[weighted_tokens] the weight of [{k}] must be a number, got {v}")))?))).collect::<Res<Vec<_>>>()?;
                let pruning = o.get("pruning_config").map(|c| Pruning::read(c).map_err(EsError::parse)).transpose()?;
                self.tokens(&field, tokens, pruning, boost(&o)?)
            }
            _ => self.rank_feature(object(body, name)?),
        }
    }
    /// The records with this word in a field that has weights, by its weight.
    pub fn weighed_word(&self, f: &FieldDef, word: &str) -> Res<Weighing> { Ok(Weighing { field: Arc::new(f.clone()), what: What::Words(vec![Word { term: Term::from_field_text(self.slot(f)?, word), how: How::Times(1.0) }]), boost: 1.0 }) }

    fn tokens(&self, field: &str, mut tokens: Vec<(String, f32)>, pruning: Option<Pruning>, boost: f32) -> Res<Option<Weighing>> {
        let Some(f) = self.lookup(field, "sparse_vector")? else { return Ok(None) };
        if !matches!(f.ty, Type::Features { sparse: true, .. }) { return Err(cant(format!("field [{field}] must be type [sparse_vector] but is type [{}]", f.type_name()))) }
        if let Some((_, w)) = tokens.iter().find(|t| t.1 < 0.0 || !t.1.is_finite()) { return Err(cant(format!("boost must be a positive float, got {}", crate::numbers::java_single(*w)))) }
        let slot = self.slot(&f)?;
        if self.outside(&f) { return Ok(None) }
        if let Some(p) = pruning { self.prune(&f, &mut tokens, p)? }
        let words = tokens.into_iter().map(|(w, q)| Word { term: Term::from_field_text(slot, &w), how: How::Times(q) }).collect();
        Ok(Some(Weighing { field: f, what: What::Words(words), boost }))
    }
    /// Leave out the words that don't say much: see `Pruning`.
    fn prune(&self, f: &FieldDef, tokens: &mut Vec<(String, f32)>, p: Pruning) -> Res<()> {
        let slot = self.slot(f)?;
        let objects = self.mapping.objects_slot(f);
        // How many have the field, how many words they have together, and how many different ones there are.
        let (mut having, mut all, mut different) = (0u64, 0u64, 0usize);
        for r in self.searcher.segment_readers() {
            let index = r.inverted_index(slot)?;
            all += index.total_num_tokens();
            different = different.max(index.terms().num_terms());
            if let Some(o) = objects { having += r.fast_fields().column_opt::<i64>(o)?.map_or(0, |c| u64::from(c.values.num_vals())) }
        }
        let often = |w: &str| -> Res<u64> {
            let term = Term::from_field_text(slot, w);
            if objects.is_none() { return Ok(self.searcher.doc_freq(&term)?) }
            let mut n = 0;
            for r in self.searcher.segment_readers() { if let Some(mut p) = r.inverted_index(slot)?.read_postings(&term, IndexRecordOption::WithFreqs)? { while p.doc() != TERMINATED { n += u64::from(p.term_freq()); p.advance(); } } }
            Ok(n)
        };
        if objects.is_none() {
            let names = self.searcher.schema().get_field(mapping::FIELDS)?;
            let count = |name: &str| self.searcher.doc_freq(&Term::from_field_text(names, name));
            having = count(&f.path)?.saturating_sub(count(&mapping::wordless(&f.path))?);
        }
        if having == 0 || different == 0 { tokens.clear(); return Ok(()) }
        let usual = all as f32 / having as f32 / different as f32;
        let best = tokens.iter().fold(0f32, |m, t| m.max(t.1));
        let mut left = vec![];
        for (w, q) in tokens.drain(..) {
            let n = often(&w)?;
            let keep = n > 0 && ((n as f32 / having as f32) < p.often * usual || q > p.light * best);
            if keep != p.only { left.push((w, q)) }
        }
        *tokens = left;
        Ok(())
    }

    fn rank_feature(&self, o: &Opts) -> Res<Option<Weighing>> {
        let ways = ["log", "saturation", "sigmoid", "linear"];
        if let Some(k) = o.keys().find(|k| !ways.contains(&k.as_str()) && !["field", "boost", "_name"].contains(&k.as_str())) { return Err(wrong("feature", format!("unknown field [{k}]"))) }
        let boost = boost(o)?;
        let asked: Vec<(&str, &Value)> = ways.iter().filter_map(|k| Some((*k, o.get(*k)?))).collect();
        let (name, way) = asked.first().copied().unwrap_or(("saturation", &Value::Null));
        let number = |k: &str| match way.get(k) { None => Ok(None), Some(v) => as_number(v).map(Some).ok_or_else(|| wrong(name, format!("[{k}] must be a number, got {v}"))) };
        let needed = |k: &str| number(k)?.ok_or_else(|| wrong("feature", format!("failed to parse field [{name}]: Required [{k}]")));
        let allowed: &[&str] = match name { "log" => &["scaling_factor"], "saturation" => &["pivot"], "sigmoid" => &["pivot", "exponent"], _ => &[] };
        if let Some(k) = way.as_object().and_then(|w| w.keys().find(|k| !allowed.contains(&k.as_str()))) { return Err(wrong("feature", format!("failed to parse field [{name}]: [{name}] unknown field [{k}]"))) }
        let (pivot, scale, power) = (if name == "sigmoid" { Some(needed("pivot")?) } else { number("pivot")? }, if name == "log" { needed("scaling_factor")? } else { 1.0 }, if name == "sigmoid" { needed("exponent")? } else { 1.0 });
        let field = text(o.get("field").ok_or_else(|| EsError::bad("Required [field]"))?, "rank_feature")?;
        if asked.len() > 1 { return Err(EsError::bad("Can only specify one of [log], [saturation], [sigmoid] and [linear]")) }
        // A feature's name comes after the field's.
        let (f, word) = match self.lookup(&field, "rank_feature")? {
            Some(f) if matches!(f.ty, Type::Feature { .. }) => (f, None),
            Some(f) => return Err(cant(format!("[rank_feature] query only works on [rank_feature] fields and features of [rank_features] fields, not [{}]", f.type_name()))),
            None => match field.rsplit_once('.').and_then(|(of, name)| Some((self.mapping.own(of).filter(|f| matches!(f.ty, Type::Features { sparse: false, .. }) && f.nested == self.nested)?, name))) { Some((f, name)) => (f.clone(), Some(name)), None => return Ok(None) },
        };
        let up = !matches!(f.ty, Type::Feature { up: false } | Type::Features { up: false, .. });
        if name == "log" && !up && word.is_none() { return Err(cant("Cannot use the [log] function with a field that has a negative score impact as it would trigger negative scores".into())) }
        if name == "log" && !(scale >= 1.0) { return Err(cant(format!("scalingFactor must be >= 1, got: {}", crate::numbers::java_single(scale)))) }
        if let Some(p) = pivot.filter(|p| !(*p > 0.0)) { return Err(cant(format!("pivot must be > 0, got: {}", crate::numbers::java_single(p)))) }
        if name == "sigmoid" && !(power > 0.0) { return Err(cant(format!("exp must be > 0, got: {}", crate::numbers::java_single(power)))) }
        if self.outside(&f) { return Ok(None) }
        let term = word.map(|w| Ok::<_, EsError>(Term::from_field_text(self.slot(&f)?, w))).transpose()?;
        let how = match name { "log" => How::Log(scale), "sigmoid" => How::Sigmoid(pivot.unwrap_or(1.0), power), "linear" => How::Times(1.0), _ => How::Saturation(match pivot { Some(p) => p, None => self.middle(&f, term.as_ref())? }) };
        let what = match term { Some(term) => What::Words(vec![Word { term, how }]), None => What::Number(Number { slot: f.slot()?.into(), how }, if self.nested.is_some() { none() } else { self.has(&f.path)? }) };
        Ok(Some(Weighing { field: f, what, boost }))
    }
    /// About the middle of a feature's weights: the average of the numbers they're kept as.
    fn middle(&self, f: &FieldDef, term: Option<&Term>) -> Res<f32> {
        let (mut sum, mut n) = (0f64, 0u64);
        for r in self.searcher.segment_readers() {
            match term {
                None => if let Some(c) = r.fast_fields().column_opt::<f64>(f.slot()?)? { for i in 0..c.values.num_vals() { sum += f64::from(code(c.values.get_val(i) as f32)); n += 1 } },
                Some(t) => if let Some(mut p) = r.inverted_index(t.field())?.read_postings(t, IndexRecordOption::WithFreqsAndPositions)? { let mut places = vec![]; while p.doc() != TERMINATED { p.positions(&mut places); for p in &places { sum += f64::from(p & 0xffff); n += 1 } p.advance(); } },
            }
        }
        Ok(if n == 0 { 1.0 } else { value((sum / n as f64) as f32 as u32) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights_as_kept() {
        assert_eq!([1.0, 0.3, 69999.0, 2.5f32].map(|w| kept(w, true)), [1.0, 0.2998047, 69888.0, 2.5]);
        assert_eq!([2.0, 8.0, 3.0f32].map(|w| kept(w, false)), [0.5, 0.125, 0.33300781]);
        assert!(weight(&json!(0), "a", "s").is_err() && weight(&json!(1e39), "a", "s").is_err() && weight(&json!("x"), "a", "s").is_err());
        assert_eq!(weight(&json!("2"), "a", "s"), Ok(2.0));
        let w = written(vec![("b".into(), 1, 1.0), ("b".into(), 0, 2.0), ("a".into(), 0, 1.0), ("a".into(), 0, 3.0)]);
        assert_eq!(w.tokens.iter().map(|t| (t.text.as_str(), t.position >> 16, value(t.position as u32 & 0xffff))).collect::<Vec<_>>(), [("a", 0, 3.0), ("b", 0, 2.0), ("b", 1, 1.0)]);
    }
}
