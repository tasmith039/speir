//! `knn`, as a query and beside one, and the `dense_vector` query: records by how near a vector of theirs is to another one.
use crate::error::{EsError, Res, token};
use crate::look::{Look, Scan};
use crate::mapping::FieldDef;
use crate::nested::{Among, Test};
use crate::places::Found;
use crate::query::{Ctx, Opts, Q, all, boosted, cant, none, object, text};
use crate::search::{Inner, matching};
use crate::vectors::{Best, Element, Fixed, Like, Near, NearestObject, Space, asked_vector, nearest};
use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use tantivy::query::{BooleanQuery, Occur};

/// The query that stands for what a `knn` beside the query found. Nobody can ask for it by accident.
pub const FOUND: &str = "\0near";
/// How many hits a search has when it doesn't say.
const USUAL: usize = 10;

/// What a search knows that a `knn` in it needs.
#[derive(Clone, Default)]
pub struct Around {
    /// Only the records that this is true for are there: it's the filter of the alias that was named.
    pub filter: Option<Value>,
    /// How many hits were asked for.
    pub size: Option<usize>,
    /// What was found for each `knn` beside the query, in this index.
    pub near: Arc<Vec<Res<Before>>>,
    /// What was found for the queries in it, as each is built more than once.
    pub found: Arc<Mutex<HashMap<String, Fixed>>>,
}
/// What was found before the search, and the nested field it was in.
#[derive(Clone, Default)]
pub struct Before { path: Option<String>, fixed: Fixed }

fn wrong(what: &str, why: String) -> EsError { EsError::new(400, "x_content_parse_exception", format!("[{what}] {why}")) }

/// A vector to compare with that's in another record.
pub struct Lookup { pub index: String, pub id: String, pub path: String }
impl Lookup {
    fn parse(b: &Value) -> Res<Self> {
        let none = |name: &str| EsError::new(400, "named_object_not_found_exception", format!("unknown field [{name}]"));
        let o = object(b, "query_vector_builder")?;
        let (name, v) = o.iter().next().ok_or_else(|| none("query_vector_builder"))?;
        if ["text_embedding", "embedding"].contains(&name.as_str()) { return Err(EsError::unsupported(format!("[{name}] in [query_vector_builder], as it has no models; it has [lookup], which takes the vector of another record"))) }
        if name != "lookup" { return Err(none(name)) }
        let l = v.as_object().ok_or_else(|| wrong("lookup", format!("Expected START_OBJECT but was: {}", token(v))))?;
        const KEYS: [&str; 3] = ["id", "index", "path"];
        for (k, v) in l {
            if !KEYS.contains(&k.as_str()) && k != "routing" { return Err(wrong("lookup", format!("unknown field [{k}]"))) }
            if !v.is_string() { return Err(wrong("lookup", format!("{k} doesn't support values of type: {}", token(v)))) }
        }
        let missing: Vec<&str> = KEYS.into_iter().filter(|k| !l.contains_key(*k)).collect();
        if !missing.is_empty() { return Err(wrong("query_vector_builder", format!("failed to parse field [lookup]: Required [{}]", missing.join(", ")))) }
        if o.len() > 1 { return Err(EsError::new(400, "x_content_parse_exception", "parser for [query_vector_builder] did not end on END_OBJECT")) }
        let text = |k: &str| l[k].as_str().unwrap_or_default().to_string();
        Ok(Lookup { index: text("index"), id: text("id"), path: text("path") })
    }
}
/// Put the vectors of other records that a request asks to look up in their place. `find` gets each of them.
pub fn look_up(v: &mut Value, find: &dyn Fn(Lookup) -> Res<Value>) -> Res<()> {
    match v {
        Value::Object(o) => {
            if !o.contains_key("query_vector") && let Some(b) = o.get("query_vector_builder").filter(|b| b.is_object()) && let Ok(l) = Lookup::parse(b) {
                let vector = find(l)?;
                o.shift_remove("query_vector_builder");
                o.insert("query_vector".into(), vector);
            }
            o.values_mut().try_for_each(|v| look_up(v, find))
        }
        Value::Array(a) => a.iter_mut().filter(|v| v.is_object() || v.is_array()).try_for_each(|v| look_up(v, find)),
        _ => Ok(()),
    }
}

/// Where a `knn` is.
#[derive(Clone, Copy, PartialEq)]
pub enum Form { Beside, Query, Retriever }
/// What a `knn` asks for.
pub struct Knn<'a> { field: String, vector: &'a Value, k: Option<usize>, most: Option<usize>, filters: Vec<&'a Value>, similarity: Option<f32>, /** Whether to look at more than are needed first. */ again: Option<bool>, pub boost: f32, name: Option<&'a Value>, inner: Option<&'a Value> }

impl<'a> Knn<'a> {
    /// `size`: how many hits there are to be, which is also how many to find when it doesn't say.
    pub fn parse(o: &'a Map<String, Value>, form: Form, size: usize) -> Res<Self> {
        let what = "knn";
        const KEYS: [&str; 12] = ["field", "query_vector", "query_vector_builder", "k", "num_candidates", "visit_percentage", "filter", "similarity", "rescore_vector", "_name", "boost", "inner_hits"];
        if let Some(k) = o.keys().find(|k| !KEYS.contains(&k.as_str()) || *k == "inner_hits" && form != Form::Beside || *k == "boost" && form == Form::Retriever) { return Err(wrong(what, format!("unknown field [{k}]"))) }
        let kind = |k: &str, v: &Value| wrong(what, format!("{k} doesn't support values of type: {}", token(v)));
        let number = |k: &str| o.get(k).map(|v| match v { Value::Number(n) => Ok(n.as_f64().unwrap_or(f64::NAN)), Value::String(s) => s.trim().parse().map_err(|_| wrong(what, format!("failed to parse field [{k}]: For input string: \"{s}\""))), v => Err(kind(k, v)) }).transpose();
        for (k, right) in [("field", Value::is_string as fn(&Value) -> bool), ("_name", Value::is_string), ("inner_hits", Value::is_object), ("query_vector_builder", Value::is_object), ("filter", |v| v.is_object() || v.is_array()), ("query_vector", |v| !v.is_null() && !v.is_object() && !v.is_boolean())] {
            if let Some(v) = o.get(k).filter(|v| !right(v)) { return Err(kind(k, v)) }
        }
        let filters: Vec<&Value> = match o.get("filter") { None => vec![], Some(Value::Array(a)) => a.iter().collect(), Some(one) => vec![one] };
        if filters.iter().any(|f| f.as_object().is_none_or(Map::is_empty)) { return Err(wrong(what, "failed to parse field [filter]: query malformed, empty clause found".into())) }
        let mut again = None;
        if let Some(v) = o.get("rescore_vector") {
            let r = v.as_object().ok_or_else(|| kind("rescore_vector", v))?;
            if let Some(k) = r.keys().find(|k| *k != "oversample") { return Err(wrong("rescore_vector", format!("unknown field [{k}]"))) }
            // All of them are compared in full anyway.
            let n = r.get("oversample").ok_or_else(|| wrong(what, "failed to parse field [rescore_vector]: Required [oversample]".into()))?;
            let n = n.as_f64().or_else(|| n.as_str()?.parse().ok());
            again = n.map(|n| n > 0.0);
            if !n.is_some_and(|n| n >= 1.0 || n == 0.0) { return Err(EsError::new(400, "x_content_parse_exception", "Failed to build [rescore_vector] after last required field arrived: [oversample] must be >= 1.0 or 0")) }
        }
        let boost = number("boost")?.unwrap_or(1.0) as f32;
        if boost < 0.0 { let why = format!("negative [boost] are not allowed in [{}], use a value between 0 and 1 to deboost", json!({"knn": o})); return Err(if form == Form::Query { wrong(what, format!("failed to parse field [boost]: {why}")) } else { EsError::bad(why) }) }
        let field = o.get("field").and_then(Value::as_str).ok_or_else(|| EsError::bad("Required [field]"))?.to_string();
        // What's wrong with the numbers is said in another way inside a query.
        let bad = |why: &str| if form == Form::Query { EsError::new(400, "x_content_parse_exception", format!("Failed to build [knn] after last required field arrived: {why}")) } else { EsError::bad(why) };
        let count = |k: &str| Ok::<_, EsError>(number(k)?.map(|n| n as i64));
        let (mut k, most) = (count("k")?, count("num_candidates")?);
        if form == Form::Retriever && k.is_none() { return Err(EsError::bad("Required [k]")) }
        if form == Form::Beside { k = k.or(Some(size as i64)) }
        if k.is_some_and(|k| k < 1) { return Err(bad("[k] must be greater than 0")) }
        if let (Some(k), Some(n)) = (k, most) && n < k { return Err(bad("[num_candidates] cannot be less than [k]")) }
        if most.is_some_and(|n| n > 10_000) { return Err(bad("[num_candidates] cannot exceed [10000]")) }
        if number("visit_percentage")?.is_some_and(|p| !(0.0..=100.0).contains(&p)) { return Err(bad(if form == Form::Query { "[visit_percentage] must be between 0.0 and 100.0" } else { "[visit_percentage] must be between 0 and 100" })) }
        let vector = match (o.get("query_vector"), o.get("query_vector_builder")) {
            (Some(_), Some(_)) => return Err(bad("cannot provide both [query_vector_builder] and [query_vector]")),
            (Some(v), None) => v,
            // The kind that looks a record up is answered before the search: see `look_up`.
            (None, Some(b)) => return Err(Lookup::parse(b).err().unwrap_or_else(|| EsError::unsupported("[query_vector_builder] here"))),
            (None, None) => return Err(bad(if form == Form::Query { "either [query_vector] or [query_vector_builder] must be provided" } else { "either [query_vector_builder] or [query_vector] must be provided" })),
        };
        Ok(Knn { field, vector, k: k.map(|k| k as usize), most: most.map(|n| n.max(0) as usize), filters, similarity: number("similarity")?.map(|s| s as f32), again, boost, name: o.get("_name"), inner: o.get("inner_hits") })
    }
    /// All that a search has beside its query.
    pub fn beside(v: Option<&'a Value>, size: usize) -> Res<Vec<Self>> {
        let list = match v { None => return Ok(vec![]), Some(Value::Array(a)) => a.iter().collect(), Some(o @ Value::Object(_)) => vec![o], Some(v) => return Err(EsError::parse(format!("Unknown key for a {} in [knn].", token(v)))) };
        list.into_iter().map(|v| Knn::parse(v.as_object().ok_or_else(|| EsError::new(400, "x_content_parse_exception", format!("malformed knn format, within the knn search array only objects are allowed; found {}", token(v))))?, Form::Beside, size)).collect()
    }
    /// The query that stands for what this one finds, when it's number `n` of what was found.
    pub fn stand_in(&self, n: usize) -> Value {
        let mut o = json!({"n": n, "boost": self.boost});
        for (k, v) in [("_name", self.name), ("inner_hits", self.inner)] { if let Some(v) = v { o[k] = v.clone() } }
        json!({FOUND: o})
    }
    pub fn k(&self) -> usize { self.k.unwrap_or(USUAL) }
}

/// What a `knn` comes to in one index: what to compare vectors with, which records and which objects count, and the slot
/// that says which object a vector is of.
struct Looking<'c> { near: Near, first: Vec<Q>, tests: Vec<Test>, slot: Option<&'c str> }
/// The nearest records of an index.
pub struct Nearest { field: Arc<FieldDef>, pub best: Vec<Best>, wide: Option<Test> }

impl Ctx<'_> {
    /// The query that matches all of these.
    fn every(&self, filters: &[&Value]) -> Res<Option<Q>> {
        let mut qs: Vec<Q> = filters.iter().map(|f| self.query(f)).collect::<Res<_>>()?;
        Ok(match qs.len() { 0 => None, 1 => qs.pop(), _ => Some(Box::new(BooleanQuery::new(qs.into_iter().map(|q| (Occur::Must, q)).collect()))) })
    }
    /// For a condition on records, whatever it's in: it has nothing to do with scores, hits to show or nested objects.
    fn plain(&self, only: bool) -> Ctx<'_> {
        // (What limits them isn't about the runtime fields of the request.)
        let mut c = Ctx::new(self.index, if only { self.mapping } else { self.mapping.plain() }, self.searcher, self.only.filter(|_| only));
        c.now = self.now;
        c.unscored.set(true);
        c.filter.set(true);
        c.failed = if only || self.only.is_none() { self.failed.clone() } else { self.failed.secret() };
        if only { c.around = self.around.clone() }
        c
    }

    /// `None` when the index has no such field.
    fn looking(&self, asked: &Knn) -> Res<Option<Looking<'_>>> {
        let Some(f) = self.mapping.field(&asked.field) else { return Ok(None) };
        let space = f.space().ok_or_else(|| cant("[knn] queries are only supported on [dense_vector] fields".into()))?;
        if !space.indexed { return Err(cant(format!("to perform knn search on field [{}], its mapping must have [index] set to [true]", f.path))) }
        let near = Near::new(f.clone(), space, asked_vector(&space, asked.vector)?, None, asked.similarity.map(|s| space.least(s)));
        let slot = self.mapping.objects_slot(&f).filter(|_| f.nested.is_some());
        // Those that the alias and the API key leave come first: what's hidden may not take the place of what isn't.
        let mut first = vec![];
        let hidden = self.plain(false);
        if let Some(q) = hidden.every(&[self.only, self.around.filter.as_ref()].into_iter().flatten().collect::<Vec<_>>())? { first.push(q) }
        let own = self.plain(true);
        let mut tests = vec![];
        for q in &asked.filters {
            let around = self.nested.as_deref();
            let objects = match f.nested.as_deref() { Some(path) => own.about(q, path, around)?.iter().any(Option::is_some).then_some(path), None => None };
            match objects {
                // About the objects, or about both them and their records.
                Some(path) => tests.push(Test::Worth(Box::new(own.object_filter(q, path, around)?), 0.0)),
                None => first.push(own.query(q)?),
            }
        }
        if self.nested.is_none() { self.names.borrow_mut().extend(own.names.take()) } else if !own.names.borrow().is_empty() { return Err(EsError::unsupported("a [_name] in the [filter] of a [knn] inside [nested]")) }
        self.check_failed()?;
        Ok(Some(Looking { near, first, tests, slot }))
    }
    /// The `k` nearest records there are for whoever asks. `None` when the index has no such field.
    pub fn nearest(&self, asked: &Knn, k: usize) -> Res<Option<Nearest>> {
        let Some(Looking { near, first, tests, slot }) = self.looking(asked)? else { return Ok(None) };
        let among = if first.is_empty() { None } else { Some(matching(self.searcher, &BooleanQuery::new(first.into_iter().map(|q| (Occur::Must, q)).collect()))?) };
        let test = Test::Every(tests);
        let records = slot.and(among.as_ref()).map(|m| Test::Record(Among::new(self.searcher, m)));
        let best = if k == 0 { vec![] } else { nearest(self.searcher, &near, k, among.as_ref(), slot.filter(|_| !matches!(&test, Test::Every(t) if t.is_empty())).map(|s| (s, &test)))? };
        let field = near.field.clone();
        let wide = slot.map(|s| Test::Every([test, Test::Look(Arc::new(near), s.into(), 1.0)].into_iter().chain(records).collect()));
        Ok(Some(Nearest { field, best, wide }))
    }
    /// What a condition is about: the objects of these nested fields, which are `path` and those around it, or, for `None`, records.
    /// `around` is the nested field whose objects the [knn] itself is asked about, which a [nested] in its filter goes by.
    fn about(&self, q: &Value, path: &str, around: Option<&str>) -> Res<BTreeSet<Option<String>>> {
        let records = || BTreeSet::from([None]);
        let Some((name, body)) = q.as_object().and_then(|o| o.iter().next()) else { return Ok(records()) };
        let list = |k: &str| match body.get(k) { Some(Value::Array(a)) => a.iter().collect(), Some(o @ Value::Object(_)) => vec![o], _ => vec![] };
        let is_in = |n: &str, p: &str| n.strip_prefix(p).is_some_and(|r| r.starts_with('.'));
        let parts: Vec<&Value> = match name.as_str() {
            "bool" => ["must", "filter", "should", "must_not"].into_iter().flat_map(list).collect(),
            "constant_score" => list("filter"),
            "dis_max" => list("queries"),
            // Its objects are looked for in the innermost ones that both it and the [knn] are in.
            "nested" => {
                let own = body.get("path").and_then(Value::as_str).unwrap_or_default();
                let mut out = around;
                while let Some(o) = out && !is_in(own, o) { out = self.mapping.around(o) }
                if around.is_some_and(|a| self.mapping.around(a).is_some() && (own == a || is_in(a, own))) { return Err(EsError::unsupported(format!("[nested] on [{own}] in the [filter] of a [knn] inside [nested]"))) }
                return Ok(BTreeSet::from([out.map(str::to_string)]))
            }
            _ => {
                fn names<'v>(v: &'v Value, field: bool, out: &mut Vec<&'v str>) {
                    match v { Value::Object(o) => for (k, v) in o { out.push(k); names(v, ["field", "fields", "default_field", "like"].contains(&k.as_str()), out) }, Value::Array(a) => for v in a { names(v, field, out) }, Value::String(s) if field => out.push(s), _ => {} }
                }
                let mut ways = vec![path.to_string()];
                while let Some(o) = self.mapping.around(&ways[ways.len() - 1]) { ways.push(o.to_string()) }
                let mut all = vec![];
                names(body, false, &mut all);
                let mut out = BTreeSet::new();
                // Text with its own syntax can name any field.
                if ["query_string", "simple_query_string"].contains(&name.as_str()) && let Some(s) = body.get("query").and_then(Value::as_str) { for w in &ways { if s.contains(&format!("{w}.")) { out.extend([None, Some(w.clone())]) } } }
                for n in all {
                    let n = n.split('^').next().unwrap_or(n);
                    match ways.iter().find(|w| n == *w || is_in(n, w)) {
                        Some(w) if *w == path && self.mapping.nested_paths().iter().any(|p| is_in(p, path) && (n == p || is_in(n, p))) => return Err(EsError::unsupported(format!("[{n}], in a nested field further in, in the [filter] of a [knn]"))),
                        Some(w) => { out.insert(Some(w.clone())); }
                        None => if let Some(f) = self.mapping.field(n) {
                            if f.made.is_some() && around.is_some_and(|a| self.mapping.around(a).is_some()) { return Err(EsError::unsupported(format!("the runtime field [{n}] in the [filter] of a [knn] inside [nested]"))) }
                            out.insert(None);
                        }
                    }
                }
                return Ok(if out.is_empty() { records() } else { out })
            }
        };
        let mut out = BTreeSet::new();
        for q in parts { out.extend(self.about(q, path, around)?) }
        Ok(out)
    }
    /// A condition as a test for the objects of a nested field. What's in it about their record, or about an object around them,
    /// is true for all that are in it.
    fn object_filter(&self, q: &Value, path: &str, around: Option<&str>) -> Res<Test> {
        let (name, body) = object(q, "query")?.iter().next().ok_or_else(|| EsError::parse("[query] malformed, it needs exactly one query name"))?;
        let every = |v: Option<&Value>| -> Res<Vec<Test>> { match v { None | Some(Value::Null) => Ok(vec![]), Some(Value::Array(a)) => a.iter().map(|q| self.object_filter(q, path, around)).collect(), Some(one) => Ok(vec![self.object_filter(one, path, around)?]) } };
        let about = self.about(q, path, around)?;
        if about.len() < 2 {
            let Some(own) = about.into_iter().next().flatten() else { let q = self.query(q)?; return Ok(Test::Record(Among::new(self.searcher, &matching(self.searcher, &*q)?))) };
            let t = self.test(&own, q)?;
            if t.is_slow() { return Err(EsError::unsupported("scripts and [min_score] in the [filter] of a [knn] on nested objects")) }
            return Ok(if own == path { t } else { Test::Above(Box::new(t), self.mapping.way_up(path, &own)) })
        }
        match name.as_str() {
            "bool" => {
                let o = object(body, name)?;
                crate::query::check(o, name, &["must", "filter", "should", "must_not", "minimum_should_match"])?;
                let (mut tests, should) = ([every(o.get("must"))?, every(o.get("filter"))?].concat(), every(o.get("should"))?);
                let min = crate::query::at_least(o, should.len(), !tests.is_empty())?;
                if min > should.len() { return Ok(Test::Never) }
                if min > 0 { tests.push(Test::AtLeast(min, should)) }
                tests.extend(every(o.get("must_not"))?.into_iter().map(|t| Test::Not(Box::new(t))));
                Ok(Test::Every(tests))
            }
            "constant_score" => Ok(Test::Every(every(body.get("filter"))?)),
            "dis_max" => Ok(Test::AtLeast(1, every(body.get("queries"))?)),
            _ => Err(EsError::unsupported(format!("[{name}] in the [filter] of a [knn] on fields of both the record and its nested objects"))),
        }
    }

    /// The `knn` query. `None` when it can't match anything here.
    pub fn knn(&self, body: &Value) -> Res<Option<Found>> {
        let size = self.around.size.unwrap_or(USUAL);
        let asked = Knn::parse(object(body, "knn")?, Form::Query, size)?;
        let most = asked.most.unwrap_or((size * 3).div_ceil(2).min(10_000));
        let Some(f) = self.mapping.field(&asked.field) else { return Ok(None) };
        if f.space().is_some_and(|s| s.indexed && s.takes_all(asked.again)) { return self.all_by_knn(&asked, f) }
        if most == 0 && asked.k.is_none() { return Err(cant("k must be at least 1, got: 0".into())) }
        let k = asked.k.unwrap_or(size.min(most));
        let key = format!("{k} {body}");
        let before = self.around.found.lock().expect("nothing panics here").get(&key).cloned();
        let fixed = match before {
            // Its filters have names for the hits.
            Some(fixed) if !body.to_string().contains("\"_name\"") => fixed,
            _ => {
                let Some(n) = self.nearest(&asked, k)? else { return Ok(None) };
                let fixed = Fixed::new(self.searcher, &n.best, n.wide);
                self.around.found.lock().expect("nothing panics here").insert(key, fixed.clone());
                fixed
            }
        };
        if self.outside(&f) { return Ok(None) }
        Ok(Some(Found { field: f, candidates: Box::new(fixed.clone()), look: Arc::new(fixed), score: asked.boost }))
    }
    /// A `knn` query that everything with a vector matches.
    fn all_by_knn(&self, asked: &Knn, field: Arc<FieldDef>) -> Res<Option<Found>> {
        let Some(Looking { near, mut first, mut tests, slot }) = self.looking(asked)? else { return Ok(None) };
        if self.outside(&field) { return Ok(None) }
        let all = |first: Vec<Q>| BooleanQuery::new(first.into_iter().map(|q| (Occur::Must, q)).collect());
        let Some(slot) = slot else {
            first.push(self.has(&field.path)?);
            let look: Arc<dyn Look> = Arc::new(near);
            let candidates: Q = if self.unscored.get() && asked.similarity.is_none() { Box::new(all(first)) } else { Box::new(Scan { candidates: Arc::new(all(first)), look: look.clone() }) };
            return Ok(Some(Found { field, candidates, look, score: asked.boost }))
        };
        // What has to be true for the record is a condition on its objects here, as there may be others beside this one.
        if !first.is_empty() { tests.push(Test::Record(Among::new(self.searcher, &matching(self.searcher, &all(first))?))) }
        Ok(Some(Found { field, candidates: crate::query::all(), look: Arc::new(NearestObject::new(near, slot, Test::Every(tests))), score: asked.boost }))
    }
    /// What a `knn` beside the query found, as a part of the query.
    pub fn found_before(&self, body: &Value) -> Res<Q> {
        let before = body["n"].as_u64().and_then(|n| self.around.near.get(n as usize)).ok_or_else(|| EsError::parse(format!("unknown query [{FOUND}]")))?.clone()?;
        if let (Some(path), Some(h), Some(wide)) = (&before.path, body.get("inner_hits"), before.fixed.wide()) { 
            let wide = wide.times(body["boost"].as_f64().unwrap_or(1.0) as f32);
            let name = body.get("_name").and_then(Value::as_str).map(|n| (n.to_string(), path.clone(), wide.clone()));
            let h = object(h, "inner_hits")?;
            let highlight = h.get("highlight").filter(|h| !h.is_null()).map(|h| crate::highlight::Highlight::parse(h, &self.inside(path, true), vec![])).transpose()?;
            self.show_inner(Inner::parse(h, path, wide, name.into_iter().collect(), self, highlight)?)?
        }
        if before.fixed.is_empty() { return Ok(none()) }
        let boost = body["boost"].as_f64().unwrap_or(1.0) as f32;
        Ok(if self.unscored.get() { Box::new(before.fixed) } else { boosted(Box::new(before.fixed), boost) })
    }

    /// The `dense_vector` query: every record with a vector, by how near that is.
    pub fn by_vector(&self, body: &Value) -> Res<Option<Found>> {
        let what = "dense_vector";
        let o: &Opts = object(body, what)?;
        if let Some(k) = o.keys().find(|k| !["field", "query_vector", "query_vector_builder", "similarity_function", "quantized", "boost", "_name"].contains(&k.as_str())) { return Err(wrong(what, format!("unknown field [{k}]"))) }
        if let Some((k, v)) = o.iter().find(|(_, v)| v.is_null()) { return Err(wrong(what, format!("{k} doesn't support values of type: {}", token(v)))) }
        let bad = |why: String| EsError::new(400, "x_content_parse_exception", format!("Failed to build [dense_vector] after last required field arrived: {why}"));
        let field = text(o.get("field").ok_or_else(|| EsError::bad("Required [field]"))?, what)?;
        if let Some(b) = o.get("query_vector_builder") { return Err(if o.contains_key("query_vector") { bad("[dense_vector] requires either [query_vector] or [query_vector_builder]".into()) } else { Lookup::parse(b).err().unwrap_or_else(|| EsError::unsupported("[query_vector_builder] here")) }) }
        let vector = o.get("query_vector").ok_or_else(|| bad("[dense_vector] requires either [query_vector] or [query_vector_builder]".into()))?;
        let like = o.get("similarity_function").map(|v| { let s = text(v, what)?; Like::named(&s).ok_or_else(|| bad(format!("Unknown [similarity_function] value [{s}]"))) }).transpose()?;
        let quick = match o.get("quantized") { None => false, Some(v) => v.as_bool().or_else(|| v.as_str()?.parse().ok()).ok_or_else(|| wrong(what, format!("failed to parse field [quantized]: Failed to parse value [{}] as only [true] or [false] are allowed.", v.as_str().unwrap_or(&v.to_string()))))? };
        if quick && like.is_some() { return Err(bad("[dense_vector] [similarity_function] cannot be used when [quantized] is true".into())) }
        let Some(f) = self.mapping.field(&field) else { return Ok(None) };
        let space = f.space().ok_or_else(|| cant("[dense_vector] queries are only supported on [dense_vector] fields".into()))?;
        if space.element == Element::Bit && like.is_some_and(|l| l != Like::L2) { return Err(cant("[l2_norm] is the only supported similarity for bit vectors".into())) }
        let asked = asked_vector(&Space { like: like.unwrap_or(space.like), indexed: true, ..space }, vector)?;
        if self.outside(&f) { return Ok(None) }
        let candidates = if self.nested.is_some() { all() } else { self.has(&f.path)? };
        Ok(Some(Found { candidates, look: Arc::new(Near::new(f.clone(), space, asked, like, None)), field: f, score: crate::query::boost(o)? }))
    }
}

/// The query that stands for number `n` of what was found.
pub fn stand_in(n: usize) -> Value { json!({FOUND: {"n": n}}) }
impl Before {
    /// Records with the scores that they have in a list.
    pub fn ranked(searcher: &tantivy::Searcher, of: &[Best]) -> Self { Before { path: None, fixed: Fixed::new(searcher, of, None) } }
    /// Whether it was found by the objects of a nested field.
    pub fn nested(&self) -> bool { self.path.is_some() }
    /// The records of one index among the nearest of all indexes.
    pub fn new(ctx: &Ctx, n: Nearest, best: &[Best]) -> Self { Before { path: n.field.nested.clone(), fixed: Fixed::new(ctx.searcher, best, n.wide) } }
}

/// The `k` nearest of what was found in several indexes, each of which has its place in the list.
pub fn together(of: &mut [Option<Nearest>], k: usize) -> Vec<Vec<Best>> {
    let mut all: Vec<(usize, Best)> = of.iter_mut().enumerate().flat_map(|(i, n)| n.as_mut().map(|n| std::mem::take(&mut n.best)).unwrap_or_default().into_iter().map(move |b| (i, b))).collect();
    all.sort_by(|(i, a), (j, b)| b.score.total_cmp(&a.score).then(i.cmp(j)).then_with(|| a.cmp(b)));
    let mut out = vec![vec![]; of.len()];
    for (i, b) in all.into_iter().take(k) { out[i].push(b) }
    out
}
