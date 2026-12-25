//! Queries with scripts in them: `script`, `script_score`, the one in `function_score`, and `terms_set`.
use super::records::Records;
use super::{Context, Mine, Runner, Script, in_query, number as as_number};
use crate::error::{EsError, Res, token};
use crate::index::Index;
use crate::late::{Check, Late, Ready, Tell, Turn, When};
use crate::mapping::{Mapping, Type};
use crate::painless::V;
use crate::query::{Ctx, Q, all, boost, boosted, cant, constant, never, object};
use crate::score::Failed;
use crate::numbers::java_single;
use serde_json::{Map, Value, json};
use std::sync::Arc;
use tantivy::columnar::Column;
use tantivy::query::{EnableScoring, Scorer, Weight};
use tantivy::{DocAddress, DocId, Score, Searcher, SegmentReader, TERMINATED};

/// Where a script that runs with a query finds its records, and tells what went wrong.
#[derive(Clone)]
pub struct Tried { script: Script, index: Arc<Index>, mapping: Arc<Mapping>, searcher: Searcher, failed: Failed, function: bool, /** The field whose objects it's about, if it isn't records. */ path: Option<Arc<str>> }
impl std::fmt::Debug for Tried { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "Tried({:?})", self.script) } }
impl Tried {
    pub fn records(&self, reader: &SegmentReader) -> std::rc::Rc<Records> { Records::of(&self.index, &self.mapping, &self.searcher, reader, self.path.as_deref()) }
    pub fn scored(&self) -> bool { self.script.scored() }
    /// Whether this is anywhere in what the script says.
    pub fn has(&self, text: &str) -> bool { self.script.text().contains(text) }
    /// Whether it went wrong before. Then there's no use in going on.
    pub fn stopped(&self) -> bool { self.failed.get().is_some() }
    pub fn fail(&self, e: EsError) { self.failed.set(e); }
    /// What records score now, given what they scored before.
    pub fn again(&self, searcher: &Searcher, at: &[(DocAddress, Score)]) -> Res<Vec<Score>> {
        let mut order: Vec<usize> = (0..at.len()).collect();
        order.sort_by_key(|i| at[*i].0);
        let (mut out, mut open): (Vec<Score>, Option<(u32, Box<dyn Tell>)>) = (vec![0.0; at.len()], None);
        for i in order {
            let (DocAddress { segment_ord, doc_id }, before) = at[i];
            if open.as_ref().is_none_or(|(s, _)| *s != segment_ord) { open = Some((segment_ord, self.open(searcher.segment_reader(segment_ord), 1.0)?)) }
            let now = open.as_mut().and_then(|(_, t)| t.tell(doc_id, &mut || before));
            if let Some(e) = self.failed.get() { return Err(e.clone()) }
            out[i] = now.unwrap_or_default() as f32;
        }
        Ok(out)
    }
    /// For a script that isn't about records.
    pub fn runner_alone(&self) -> Runner { Runner::new(&self.script, None) }
    pub fn runner(&self, reader: &SegmentReader) -> Runner { Runner::new(&self.script, Some(self.records(reader))) }
}
impl PartialEq for Tried { fn eq(&self, o: &Tried) -> bool { self.script.same(&o.script) } }
impl Check for Tried { fn weight(&self, _: EnableScoring<'_>) -> tantivy::Result<Box<dyn Ready>> { Ok(Box::new(self.clone())) } }
impl Ready for Tried { fn open(&self, reader: &SegmentReader, boost: Score) -> tantivy::Result<Box<dyn Tell>> { Ok(Box::new(Trying { boost: f64::from(boost), by: Mine::new(self.runner(reader)), object: 0, failed: self.failed.clone(), scored: self.script.scored(), context: self.script.context, function: self.function })) } }

struct Trying { by: Mine<Runner>, boost: f64, object: i64, failed: Failed, scored: bool, context: Context, function: bool }
impl Tell for Trying {
    fn about(&mut self, object: i64) { self.object = object }
    fn tell(&mut self, doc: DocId, before: &mut dyn FnMut() -> Score) -> Option<f64> {
        if self.failed.get().is_some() { return None }
        let before = if self.scored { f64::from(before()) } else { 0.0 };
        let fail = |e: EsError| { self.failed.set(e); None };
        match (self.by.on(doc, self.object, before, &[]), self.context) {
            (Err(e), _) => fail(e),
            (Ok(V::Bool(b)), _) => b.then_some(self.boost),
            (Ok(V::Double(n)), Context::Score) if self.function => if n < 0.0 { fail(EsError::bad(format!("script score function must not produce negative scores, but got: [{}]", java_single(n as f32)))) } else { Some(n + 0.0) },
            // (No score is below zero, not even this way: -0.0.)
            (Ok(V::Double(n)), Context::Score) => if n < 0.0 || n.is_nan() { fail(EsError::bad(format!("script_score script returned an invalid score [{}] for doc [{doc}]. Must be a non-negative score!", java_single(n as f32)))) } else { Some(n + 0.0) },
            (Ok(v), _) => as_number(&v).ok().flatten(),
        }
    }
}

/// How many of these terms a record must have, which it says itself or a script works out.
#[derive(Debug)]
struct Enough { terms: Vec<Q>, least: Least }
#[derive(Clone, Debug)]
enum Least { Field(Option<String>), Script(Arc<Tried>) }
struct EnoughReady { terms: Vec<Box<dyn Weight>>, least: Least }
struct EnoughTell { terms: Vec<Box<dyn Scorer>>, least: LeastOpen }
enum LeastOpen { Field(Option<Column<i64>>), Script(Mine<Runner>, Failed) }
impl Check for Enough { fn weight(&self, on: EnableScoring<'_>) -> tantivy::Result<Box<dyn Ready>> { Ok(Box::new(EnoughReady { terms: self.terms.iter().map(|q| q.weight(on)).collect::<tantivy::Result<_>>()?, least: self.least.clone() })) } }
impl Ready for EnoughReady {
    fn open(&self, reader: &SegmentReader, boost: Score) -> tantivy::Result<Box<dyn Tell>> {
        let least = match &self.least { Least::Field(slot) => LeastOpen::Field(slot.as_ref().map(|s| reader.fast_fields().column_opt(s)).transpose()?.flatten()), Least::Script(t) => LeastOpen::Script(Mine::new(t.runner(reader)), t.failed.clone()) };
        Ok(Box::new(EnoughTell { terms: self.terms.iter().map(|w| w.scorer(reader, boost)).collect::<tantivy::Result<_>>()?, least }))
    }
}
impl Tell for EnoughTell {
    fn tell(&mut self, doc: DocId, _: &mut dyn FnMut() -> Score) -> Option<f64> {
        let least = match &self.least {
            LeastOpen::Field(c) => c.as_ref()?.values_for_doc(doc).min()?,
            LeastOpen::Script(..) if self.failed() => return None,
            LeastOpen::Script(r, failed) => match r.at(doc, 0.0, &[]) { Ok(v) => match v.long() { Ok(n) => n, Err(_) => { failed.set(EsError::new(400, "null_pointer_exception", "a script gave no number for [minimum_should_match_script]")); return None } }, Err(e) => { failed.set(e); return None } },
        };
        let mut n = 0;
        let mut sum = 0.0;
        for t in &mut self.terms { let at = if t.doc() < doc { t.seek(doc) } else { t.doc() }; if at == doc && at != TERMINATED { n += 1; sum += f64::from(t.score()) } }
        (n >= least.max(1)).then_some(sum)
    }
}
impl EnoughTell { fn failed(&self) -> bool { matches!(&self.least, LeastOpen::Script(_, f) if f.get().is_some()) } }

impl Ctx<'_> {
    /// Nothing a script says is to be about a record that whoever asks may not see, not even what went wrong with it.
    pub fn guarded(&self, q: Q) -> Res<Q> {
        let Some(only) = self.only else { return Ok(q) };
        // (Not by the runtime fields of the request, which could stand in front of the fields that this is about. And when it
        // fails, nothing is to be shown.)
        let ctx = Ctx { failed: self.failed.secret(), ..Ctx::new(self.index, self.mapping.plain(), self.searcher, None) };
        ctx.unscored.set(true);
        Ok(crate::search::within(q, ctx.query(only)?))
    }
    pub fn tried(&self, v: &Value, context: Context, function: bool) -> Res<Tried> {
        let script = Script::parse(v, context).map_err(in_query)?;
        let script = if function { script.counted() } else { script };
        Ok(Tried { script, index: self.index.clone(), mapping: self.mapping.clone(), searcher: self.searcher.clone(), failed: self.failed.clone(), function, path: self.nested.as_deref().map(Into::into) })
    }
    /// The script of a sort, over records or over the objects at `path`.
    pub fn sorting(&self, v: &Value, context: Context, path: Option<&str>) -> Res<Arc<Tried>> {
        Ok(Arc::new(Tried { script: Script::parse(v, context)?, index: self.index.clone(), mapping: self.mapping.clone(), searcher: self.searcher.clone(), failed: self.failed.clone(), function: false, path: path.map(Into::into) }))
    }
    /// The script of a `rescore`.
    pub fn rescoring(&self, v: &Value) -> Res<Tried> {
        let v = v.as_object().ok_or_else(|| EsError::new(400, "parsing_exception", if v.is_null() { "unexpected token [VALUE_NULL] after [script]" } else { "rescore doesn't support [script]" }))?;
        if let Some(k) = v.keys().find(|k| *k != "script") { return Err(EsError::new(400, "x_content_parse_exception", format!("[script] unknown field [{k}]"))) }
        let s = v.get("script").filter(|s| !s.is_null()).ok_or_else(|| EsError::bad("script_score: script must not be null"))?;
        if !s.is_object() { return Err(EsError::new(400, "x_content_parse_exception", format!("[script] script doesn't support values of type: {}", token(s)))) }
        self.tried(s, Context::Score, false)
    }
    /// The script of a `script` query, and the rest of it.
    pub fn script_of<'v>(&self, body: &'v Value) -> Res<(Tried, &'v Map<String, Value>)> {
        let o = body.as_object().ok_or_else(|| EsError::parse("[script] query malformed, no start_object after query name"))?;
        if let Some(k) = o.keys().find(|k| !["script", "boost", "_name"].contains(&k.as_str())) { return Err(EsError::parse(format!("[script] query does not support [{k}]"))) }
        let script = match o.get("script") { None => return Err(EsError::parse("script must be provided with a [script] filter")), Some(v @ (Value::Null | Value::Number(_) | Value::Bool(_))) => return Err(EsError::parse(format!("[script] query does not support token [{}]", token(v)))), Some(s) => s };
        Ok((self.tried(script, Context::Filter, false)?, o))
    }
    pub fn script(&self, body: &Value) -> Res<Q> {
        let (tried, o) = self.script_of(body)?;
        let q = Late::new(self.guarded(constant(all(), 0.0))?, vec![(When::Must, Arc::new(tried))]);
        Ok(constant(Box::new(q), boost(o)?))
    }
    /// The script of a `script_score` query, its lowest score, and the rest of it.
    pub fn script_score_of<'v>(&self, body: &'v Value) -> Res<(Tried, Option<f32>, &'v Map<String, Value>)> {
        let o = object(body, "script_score")?;
        if let Some(k) = o.keys().find(|k| !["query", "script", "min_score", "boost", "_name"].contains(&k.as_str())) { return Err(EsError::new(400, "x_content_parse_exception", format!("[script_score] unknown field [{k}]"))) }
        let missing: Vec<&str> = ["query", "script"].into_iter().filter(|k| !o.contains_key(*k)).collect();
        if !missing.is_empty() { return Err(EsError::bad(format!("Required [{}]", missing.join(", ")))) }
        let least = match o.get("min_score") { None | Some(Value::Null) => None, Some(v) => Some(v.as_f64().or_else(|| v.as_str()?.parse().ok()).ok_or_else(|| EsError::new(400, "x_content_parse_exception", "[script_score] failed to parse field [min_score]"))? as f32) };
        // (Here, unlike elsewhere, it can't be only its text.)
        if !o["script"].is_object() { return Err(EsError::new(400, "x_content_parse_exception", format!("[script_score] script doesn't support values of type: {}", token(&o["script"])))) }
        Ok((self.tried(&o["script"], Context::Score, false)?, least, o))
    }
    pub fn script_score(&self, body: &Value) -> Res<Q> {
        let (tried, least, o) = self.script_score_of(body)?;
        // The score of the query inside only matters to a script that uses it.
        let before = self.unscored.replace(self.unscored.get() && least.is_none() || !tried.script.scored());
        let query = self.query(&o["query"]);
        self.unscored.set(before);
        let query = query?;
        if crate::query::is_never(&query) { return Ok(query) }
        Ok(boosted(Box::new(Late::turned(self.guarded(query)?, Turn { by: Arc::new(tried), least, inside: false })), boost(o)?))
    }
    /// The script of a `function_score`.
    pub fn script_function(&self, o: &Map<String, Value>) -> Res<Tried> {
        if let Some(k) = o.keys().find(|k| *k != "script") { return Err(EsError::parse(format!("script_score query does not support [{k}]"))) }
        self.tried(o.get("script").ok_or_else(|| EsError::parse("script_score requires 'script' field"))?, Context::Score, true).map_err(|e| if e.kind == "query_shard_exception" { EsError { reason: "script_score: the script could not be loaded".into(), ..e } } else { e })
    }

    pub fn terms_set(&self, body: &Value) -> Res<Q> {
        if self.nested.is_some() { return Err(EsError::unsupported("[terms_set] inside [nested]")) }
        let o = object(body, "terms_set")?;
        let mut fields = o.iter();
        let (Some((name, spec)), None) = (fields.next(), fields.next()) else { return Err(EsError::parse(if o.is_empty() { "[terms_set] unknown token [END_OBJECT]".into() } else { format!("[terms_set] query doesn't support multiple fields, found [{}] and [{}]", o.keys().next().expect("there are two"), o.keys().nth(1).expect("there are two")) })) };
        let spec = spec.as_object().ok_or_else(|| EsError::parse(format!("[terms_set] unknown token [{}] after [{name}]", token(spec))))?;
        const KEYS: [&str; 6] = ["terms", "minimum_should_match_field", "minimum_should_match_script", "minimum_should_match", "boost", "_name"];
        if let Some(k) = spec.keys().find(|k| !KEYS.contains(&k.as_str())) { return Err(EsError::parse(format!("[terms_set] query does not support [{k}]"))) }
        let values = spec.get("terms").and_then(Value::as_array).ok_or_else(|| EsError::bad("No terms has been specified"))?;
        let given: Vec<&str> = ["minimum_should_match_field", "minimum_should_match_script", "minimum_should_match"].into_iter().filter(|k| spec.contains_key(*k)).collect();
        if given.len() > 1 { return Err(EsError::bad(format!("A {} has already been specified", if given[0] == "minimum_should_match_field" { "minimum should match field" } else { "minimum should match script" }))) }
        let by = boost(spec)?;
        let least = match given.first() {
            None => return Err(EsError::bad("No minimum should match has been specified").with(json!({}))),
            Some(&"minimum_should_match_field") => {
                let n = spec["minimum_should_match_field"].as_str().ok_or_else(|| EsError::parse("[terms_set] [minimum_should_match_field] must be a string"))?;
                match self.mapping.field(n) {
                    None => return Err(EsError::new(400, "query_shard_exception", format!("failed to create query: failed to find minimum_should_match field [{n}]"))),
                    Some(f) if matches!(f.ty, Type::Int { .. } | Type::Bool | Type::Date(_)) => Least::Field(Some(f.values().map_err(|e| cant(e.reason))?.into())),
                    Some(f) => return Err(cant(format!("[minimum_should_match_field] needs whole numbers, and [{n}] is of type [{}]", f.type_name()))),
                }
            }
            Some(&"minimum_should_match") => return Err(EsError::unsupported("[minimum_should_match] in [terms_set]; use [minimum_should_match_script] with the number")),
            Some(k) if !spec[*k].is_object() => return Err(EsError::parse(format!("[terms_set] query does not support [{k}]"))),
            Some(_) => {
                let mut tried = self.tried(&spec["minimum_should_match_script"], Context::Least, false)?;
                let mut params = (*tried.script.params).clone();
                params["num_terms"] = json!(values.len());
                tried.script.params = Arc::new(params);
                Least::Script(Arc::new(tried))
            }
        };
        if values.is_empty() || self.mapping.field(name).is_none() { return Ok(never()) }
        let each = || values.iter().map(|v| self.query(&json!({"term": {name.as_str(): {"value": v}}}))).collect::<Res<Vec<Q>>>();
        let q = self.guarded(constant(crate::query::any(each()?), 0.0))?;
        Ok(boosted(Box::new(Late::new(q, vec![(When::Must, Arc::new(Enough { terms: each()?, least }))])), by))
    }
}
