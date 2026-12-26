//! Pipelines: lists of processors that a record goes through on its way in, kept by a name. `PUT /_ingest/pipeline/{id}`
//! makes one, and `_simulate` shows what it does without saving anything.
use super::document::{Document, also, parse};
use super::processors::{Condition, Config, Does, class};
use super::{Incoming, METADATA, Processors};
use crate::error::{EsError, Res};
use crate::index::write_atomically;
use crate::painless::V;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

// ---- what goes wrong ------------------------------------------------------------------------------------------------
/// An error, and where in a pipeline it happened: in which kind of processor, with which tag, in which pipeline.
pub struct Failure { pub error: EsError, at: Option<(String, Option<String>, Option<String>)> }
impl From<EsError> for Failure { fn from(error: EsError) -> Self { Failure { error, at: None } } }
impl Failure {
    /// The first to say where it is counts, as that's the closest to it.
    fn at(mut self, kind: &str, tag: Option<&String>, d: &Document) -> Failure { if self.at.is_none() { self.at = Some((kind.into(), tag.cloned(), d.inside.borrow().last().cloned())) } self }
}
/// What's behind an error in the end, in its own words.
fn cause(e: &EsError) -> V {
    let body = e.body();
    let mut at = &body;
    while let Some(c) = at.get("caused_by").filter(|c| c.is_object()) { at = c }
    match &at["reason"] {
        Value::String(s) => { let own = ["x_content_parse_exception", "parsing_exception"].contains(&at["type"].as_str().unwrap_or_default()); V::text(s.split_once("] ").filter(|(at, _)| own && at.starts_with('[') && at[1..].split(':').all(|n| n.parse::<u32>().is_ok())).map_or(s.as_str(), |x| x.1)) }
        _ => V::Null,
    }
}

// ---- one step -------------------------------------------------------------------------------------------------------
/// What every processor did to a record, when that's asked for.
pub type Trace = Option<Vec<Value>>;
/// A processor of a pipeline, when it's used and what happens when it fails.
pub struct Step { kind: String, tag: Option<String>, description: Option<String>, cond: Option<Condition>, does: Does, ignore: bool, fails: Vec<Step> }
const EXPLAINED: [&str; 4] = ["on_failure_message", "on_failure_processor_type", "on_failure_processor_tag", "on_failure_pipeline"];

impl Step {
    /// `{"set": {…}}` as its name and what's in it.
    pub fn new(name: &str, v: Value) -> Res<Step> {
        let all = match v {
            Value::Object(o) => o,
            Value::String(s) if name == "script" => Map::from_iter([("source".to_string(), json!(s))]),
            v => return Err(also(parse(format!("property isn't a map, but of type [{}]", class(&v))), "processor_type", name)),
        };
        let mut c = Config::new("", all);
        let cond = c.any("if").map(|v| Condition::typed(&v).map(|()| v)).transpose()?;
        let (tag, description) = (c.maybe("tag")?, c.maybe("description")?);
        if !Does::known(name) { (c.kind, c.tag) = (name.into(), tag); return Err(c.about(Does::missing(name))) }
        let ignore = c.flag("ignore_failure", false)?;
        let fails = c.list("on_failure")?.map(steps).transpose()?;
        (c.kind, c.tag) = (name.into(), tag.clone());
        if fails.as_ref().is_some_and(Vec::is_empty) { return Err(c.bad("on_failure", "processors list cannot be empty")) }
        let does = Does::new(&mut c)?;
        let cond = cond.map(Condition::new).transpose().map_err(|e| c.about(e))?;
        c.done()?;
        Ok(Step { kind: name.into(), tag, description, cond, does, ignore, fails: fails.unwrap_or_default() })
    }
    /// Whether nobody looks at how it fails but the one that it's in.
    pub fn alone(&self) -> bool { self.fails.is_empty() }

    /// Do it to a record. When it's `false` afterwards, the record is dropped.
    pub fn run(&self, d: &Document, env: &Env, trace: &mut Trace) -> Result<bool, Failure> {
        let mut entry = json!({"processor_type": self.kind});
        if trace.is_some() { for (k, v) in [("tag", &self.tag), ("description", &self.description)] { if let Some(v) = v { entry[k] = json!(v) } } }
        if let Some(c) = &self.cond {
            // (What fails here isn't the processor's own mistake, so it can't ignore it either.)
            let holds = c.holds(d).map_err(|e| Failure::from(e).at("conditional", self.tag.as_ref(), d))?;
            if trace.is_some() { entry["if"] = json!({"condition": c.text(), "result": holds}) }
            if !holds { if let Some(t) = trace { entry["status"] = json!("skipped"); t.push(entry) } return Ok(true) }
        }
        let say = |trace: &mut Trace, status: &str, more: Option<(&str, Value)>| if let Some(t) = trace { let mut e = entry.clone(); e["status"] = json!(status); if let Some((k, v)) = more { e[k] = v } t.push(e) };
        let error = |e: &EsError| e.response()["error"].take();
        let (mut inner, mut missing) = (false, None);
        if trace.is_some() && let Does::Pipeline { name, skip } = &self.does && let Ok(name) = name.of(d) {
            match env.find(&name) {
                // The processors of that one say what they do themselves. First it's tried without that, to see if it ends.
                Ok(Some(p)) => { if !d.sure.get() { missing = p.circles(d, env) } if missing.is_none() { inner = true; d.sure.set(true); say(trace, "success", None) } }
                // Here a pipeline that's not there is a mistake also when it needn't be.
                Ok(None) if *skip && !env.outside(&name) => { let shown = d.shown(true); say(trace, "error_ignored", Some(("ignored_error", json!({"error": error(&gone(400, &name))})))); if let Some(e) = trace.as_mut().and_then(|t| t.last_mut()) { e["doc"] = shown } return Ok(true) }
                Ok(None) if !env.outside(&name) => { missing = Some(gone(400, &name).into()) }
                _ => {}
            }
        }
        let failure = match missing.map_or_else(|| self.does.run(d, env, trace), Err) {
            Ok(kept) => { if trace.is_some() && !inner { if kept { let shown = d.shown(true); say(trace, "success", Some(("doc", shown))) } else { say(trace, "dropped", None) } } return Ok(kept) }
            Err(f) => f.at(&self.kind, self.tag.as_ref(), d),
        };
        // Whatever else is said about failures, there's nothing left to go on with.
        if d.looped.get() {
            let failure = if self.ignore || !self.fails.is_empty() { looped() } else { failure };
            if trace.is_some() && !inner { say(trace, "error", Some(("error", error(&failure.error)))) }
            return Err(failure)
        }
        if self.ignore {
            if trace.is_some() && !inner { let shown = d.shown(true); say(trace, "error_ignored", Some(("ignored_error", json!({"error": error(&failure.error)})))); if let Some(e) = trace.as_mut().and_then(|t| t.last_mut()) { e["doc"] = shown } }
            return Ok(true)
        }
        if trace.is_some() && !inner { say(trace, "error", Some(("error", error(&failure.error)))) }
        if self.fails.is_empty() { Err(failure) } else { handle(&self.fails, failure, d, env, trace) }
    }
}
pub fn gone(status: u16, name: &str) -> EsError { EsError::new(status, if status == 400 { "illegal_argument_exception" } else { "illegal_state_exception" }, format!("Pipeline processor configured for non-existent pipeline [{name}]")) }
fn circle(name: &str) -> EsError { EsError::new(400, "graph_structure_exception", format!("Cycle detected for pipeline: {name}")) }
fn looped() -> Failure { EsError::bad(crate::ingest::processors::LOOPED).into() }
/// The processors in a list. Each of its objects can have more than one.
fn steps(all: Vec<Value>) -> Res<Vec<Step>> {
    let mut out = vec![];
    for one in all {
        let Value::Object(o) = one else { let c = class(&one); return Err(EsError::new(500, "class_cast_exception", format!("class {c} cannot be cast to class java.util.Map ({c} and java.util.Map are in module java.base of loader 'bootstrap')"))) };
        for (name, v) in o { out.push(Step::new(&name, v)?) }
    }
    Ok(out)
}
fn all(steps: &[Step], d: &Document, env: &Env, trace: &mut Trace) -> Result<bool, Failure> {
    for s in steps { if d.ended.get() { break } if !s.run(d, env, trace)? { return Ok(false) } }
    Ok(true)
}
/// What's done after a failure. Meanwhile the record says what went wrong.
fn handle(steps: &[Step], f: Failure, d: &Document, env: &Env, trace: &mut Trace) -> Result<bool, Failure> {
    let text = |t: Option<String>| t.map_or(V::Null, V::text);
    let (kind, tag, pipeline) = f.at.map_or((None, None, None), |(k, t, p)| (Some(k), t, p));
    for (k, v) in EXPLAINED.into_iter().zip([cause(&f.error), text(kind), text(tag), text(pipeline)]) { d.ingest.put(V::text(k), v); }
    let done = all(steps, d, env, trace);
    for k in EXPLAINED { d.ingest.remove(&V::text(k)); }
    done
}

// ---- a pipeline -----------------------------------------------------------------------------------------------------
pub struct Pipeline { pub id: String, steps: Vec<Step>, fails: Vec<Step> }
impl Pipeline {
    pub fn new(id: &str, v: &Value) -> Res<Pipeline> {
        let mut c = Config::new("", v.as_object().cloned().unwrap_or_default());
        c.maybe("description")?;
        match c.any("version") { None => {} Some(Value::Number(n)) if n.as_i64().is_some_and(|n| i32::try_from(n).is_ok()) => {} Some(Value::String(s)) if s.parse::<i32>().is_ok() => {} Some(v) => return Err(c.bad("version", format!("property cannot be converted to an int [{}]", crate::ingest::processors::said(&v)))) }
        c.map("_meta")?;
        c.flag("deprecated", false)?;
        match c.maybe("field_access_pattern")?.as_deref() { None | Some("classic") => {} Some("flexible") => return Err(EsError::unsupported("[field_access_pattern: flexible] in pipelines")), Some(p) => return Err(c.bad("field_access_pattern", format!("Invalid value [{p}]"))) }
        let own = c.list("processors")?.ok_or_else(|| c.bad("processors", "required property is missing"))?;
        let own = steps(own)?;
        let fails = c.list("on_failure")?.map(steps).transpose()?;
        if let Some(left) = c.left() { return Err(parse(format!("pipeline [{id}] doesn't support one or more provided configuration parameters [{left}]"))) }
        if fails.as_ref().is_some_and(Vec::is_empty) { return Err(parse(format!("pipeline [{id}] cannot have an empty on_failure option defined"))) }
        Ok(Pipeline { id: id.into(), steps: own, fails: fails.unwrap_or_default() })
    }
    pub fn run(&self, d: &Document, env: &Env, trace: &mut Trace) -> Result<bool, Failure> {
        if d.inside.borrow().contains(&self.id) { return Err(circle(&self.id).into()) }
        // Each needs some of the stack.
        if d.inside.borrow().len() >= 100 { return Err(EsError::unsupported("more than 100 pipelines inside each other").into()) }
        d.inside.borrow_mut().push(self.id.clone());
        let name = V::text("pipeline");
        let before = d.ingest.put(name.clone(), V::text(&self.id));
        let done = match all(&self.steps, d, env, trace) { Err(_) if !self.fails.is_empty() && d.looped.get() => Err(looped()), Err(f) if !self.fails.is_empty() => handle(&self.fails, f, d, env, trace), done => done };
        match before { Some(v) => { d.ingest.put(name, v); } None => { d.ingest.remove(&name); } }
        d.inside.borrow_mut().pop();
        d.ended.set(false);
        done
    }
    /// What's wrong when it ends up in itself with this record.
    fn circles(&self, d: &Document, env: &Env) -> Option<Failure> { self.run(&d.copied().ok()?, env, &mut None).err().filter(|f| f.error.kind == "graph_structure_exception") }
}

// ---- those that are kept --------------------------------------------------------------------------------------------
/// As it was sent, and ready to run. One from an older version of Speir may not be something this one can run.
struct Kept { said: Value, made: Res<Pipeline>, created: i64, modified: i64 }
type All = BTreeMap<String, Arc<Kept>>;
static ALL: RwLock<Option<Arc<All>>> = RwLock::new(None);
fn now() -> Arc<All> { ALL.read().unwrap().clone().unwrap_or_default() }

impl Kept {
    fn json(&self) -> Value { let mut v = self.said.clone(); (v["created_date_millis"], v["modified_date_millis"]) = (json!(self.created), json!(self.modified)); v }
    fn version(&self) -> Option<i32> { version(&self.said) }
}
fn version(said: &Value) -> Option<i32> { let v = &said["version"]; v.as_i64().and_then(|v| v.try_into().ok()).or_else(|| v.as_str()?.parse().ok()) }
fn file(root: &Path) -> PathBuf { root.join("_pipelines.json") }
pub fn load(root: &Path) -> Res<()> {
    let path = file(root);
    let saved: Value = if path.exists() { crate::json::own(&std::fs::read(&path)?).map_err(|e| EsError::internal(format!("[_pipelines.json] can't be read: {e}")))? } else { json!({}) };
    let all = saved["pipelines"].as_object().into_iter().flatten().map(|(id, v)| {
        let mut said = v.clone();
        let mut date = |k: &str| said.as_object_mut().and_then(|o| o.shift_remove(k)).and_then(|v| v.as_i64()).unwrap_or(0);
        let (created, modified) = (date("created_date_millis"), date("modified_date_millis"));
        let made = Pipeline::new(id, &said);
        if let Err(e) = &made { eprintln!("the pipeline [{id}] can't be used: {}", e.reason) }
        (id.clone(), Arc::new(Kept { made, said, created, modified }))
    }).collect();
    *ALL.write().unwrap() = Some(Arc::new(all));
    Ok(())
}
/// Change which there are. They're in the file before anyone can use them.
fn change(root: &Path, change: impl FnOnce(&mut All) -> Res<()>) -> Res<()> {
    let mut lock = ALL.write().unwrap();
    let mut after = (**lock.get_or_insert_default()).clone();
    change(&mut after)?;
    let saved: Map<String, Value> = after.iter().map(|(id, p)| (id.clone(), p.json())).collect();
    write_atomically(&file(root), &serde_json::to_vec(&json!({"format": 1, "pipelines": saved})).map_err(EsError::internal)?)?;
    *lock = Some(Arc::new(after));
    Ok(())
}
/// `needs` is the version that it has to replace. The new one has the next, unless it says which it is.
pub fn put(root: &Path, id: &str, mut said: Value, needs: Option<i32>) -> Res<()> {
    for k in ["created_date", "created_date_millis", "modified_date", "modified_date_millis"] { if said.get(k).is_some() { return Err(parse(format!("Provided a pipeline property which is managed by the system: {k}."))) } }
    let made = Pipeline::new(id, &said)?;
    change(root, |all| {
        if let Some(needs) = needs {
            let conflict = |why: String| Err(EsError::bad(format!("version conflict, required version [{needs}] for pipeline [{id}] but {why}")));
            let Some(before) = all.get(id) else { return conflict("no pipeline was found".into()) };
            let is = before.version();
            if is != Some(needs) { return conflict(format!("current version is [{}]", is.map_or("null".into(), |v| v.to_string()))) }
            match version(&said) { Some(v) if v == needs => return Err(EsError::bad(format!("cannot update pipeline [{id}] with the same version [{v}]"))), Some(_) => {} None => said["version"] = json!(needs.wrapping_add(1)) }
        }
        let now = chrono::Utc::now().timestamp_millis();
        all.insert(id.into(), Arc::new(Kept { created: all.get(id).map_or(now, |p| p.created), modified: now, said, made: Ok(made) }));
        Ok(())
    })
}
/// Which of them these names are about, where `*` stands for anything.
fn matching(all: &All, names: &str) -> Vec<String> {
    let mut out = vec![];
    for n in names.split(',') { for id in all.keys().filter(|id| if n.contains('*') { crate::keys::matches(n, id) } else { n == *id }) { if !out.contains(id) { out.push(id.clone()) } } }
    out
}
/// `uses` says of a pipeline what still needs it.
pub fn delete(root: &Path, name: &str, uses: impl Fn(&str) -> Res<()>) -> Res<()> {
    change(root, |all| {
        // (A comma is part of the name here.)
        let gone: Vec<String> = all.keys().filter(|id| if name.contains('*') { crate::keys::matches(name, id) } else { name == *id }).cloned().collect();
        if gone.is_empty() && name != "*" { return Err(EsError::new(404, "resource_not_found_exception", format!("pipeline [{name}] is missing"))) }
        for id in gone { uses(&id)?; all.remove(&id); }
        Ok(())
    })
}
/// Those that there are, as they were sent.
pub fn show(names: Option<&str>, summary: bool, human: bool) -> Map<String, Value> {
    let all = now();
    let which = names.map_or_else(|| all.keys().cloned().collect(), |n| matching(&all, n));
    which.into_iter().map(|id| { let p = &all[&id]; let mut v = if summary { json!({}) } else { p.json() }; if human && !summary { for (k, at) in [("created_date", p.created), ("modified_date", p.modified)] { v[k] = json!(crate::dates::show(at, 0, &crate::dates::default_formats())) } } (id, v) }).collect()
}

/// The pipelines there are while a request is handled, and the processors outside of Speir.
pub struct Env<'a> { all: Arc<All>, others: &'a Processors }
impl<'a> Env<'a> {
    pub fn new(others: &'a Processors) -> Env<'a> { Env { all: now(), others } }
    pub fn find(&self, id: &str) -> Res<Option<&Pipeline>> { self.all.get(id).map(|p| p.made.as_ref().map_err(EsError::clone)).transpose() }
    /// Whether it's a program outside of Speir.
    pub fn outside(&self, id: &str) -> bool { !self.all.contains_key(id) && self.others.check(id).is_ok() }
    /// Have one of those do its work.
    pub fn send(&self, id: &str, d: &Document) -> Res<()> {
        let (name, source) = (|k: &str| d.about(k).map_or_else(String::new, |v| v.to_string()), d.source()?);
        let made = self.others.run(id, &[Incoming { index: &name("_index"), id: &name("_id"), source: &source }]).remove(0)?;
        for (k, _) in d.fields() { d.ctx.remove(&k); }
        for (k, v) in made.as_object().into_iter().flatten().filter(|(k, _)| !METADATA.contains(&k.as_str())) { d.ctx.put(V::text(k), V::of(v, crate::painless::Order::Hash)); }
        Ok(())
    }
    /// Take a record through a pipeline.
    pub fn run(&self, id: &str, d: &Document) -> Res<bool> {
        match self.find(id)? {
            Some(p) => p.run(d, self, &mut None).map_err(|f| f.error),
            None if self.outside(id) => self.send(id, d).map(|()| true),
            None => Err(EsError::bad(format!("pipeline with id [{id}] does not exist"))),
        }
    }
}

// ---- trying one out -------------------------------------------------------------------------------------------------
impl Document {
    /// As a simulation shows it. When it can't be written, that's kept to say so afterwards.
    fn shown(&self, inside: bool) -> Value {
        let mut out = Map::new();
        for k in ["_index", "_version", "_id", "_routing", "_version_type", "_if_seq_no", "_if_primary_term", "_dynamic_templates"] { if let Some(v) = self.about(k) { out.insert(k.into(), json!(v.to_string())); } }
        let kept = || -> Res<(Value, Value)> { let mut i = Map::new(); for (k, v) in self.ingest.pairs() { if inside || !matches!(&k, V::Str(s) if &**s == "pipeline") { i.insert(k.to_string(), crate::scripts::updates::stored(&v, 1)?); } } Ok((self.source()?, Value::Object(i))) };
        match kept() { Ok((s, i)) => { out.insert("_source".into(), s); out.insert("_ingest".into(), i); } Err(e) => { self.broke.borrow_mut().get_or_insert(e); } }
        Value::Object(out)
    }
}
/// `_simulate`: run a pipeline, which can be one in the request, over the records in it.
pub fn simulate(others: &Processors, id: Option<&str>, body: &Value, verbose: bool) -> Res<Value> {
    let env = Env::new(others);
    let mut c = Config::new("", body.as_object().cloned().unwrap_or_default());
    let made;
    let pipeline = match id {
        Some(id) => match env.find(id)? { Some(p) => Some(p), None if env.outside(id) => None, None => return Err(EsError::bad(format!("pipeline [{id}] does not exist"))) },
        None => { let p = c.map("pipeline")?.ok_or_else(|| c.bad("pipeline", "required property is missing"))?; made = Pipeline::new("_simulate_pipeline", &Value::Object(p))?; Some(&made) }
    };
    let docs = c.list("docs")?.ok_or_else(|| c.bad("docs", "required property is missing"))?;
    if docs.is_empty() { return Err(EsError::bad("must specify at least one document in [docs]")) }
    let docs = docs.into_iter().map(|d| {
        let cast = |v: &Value| { let c = class(v); EsError::new(500, "class_cast_exception", format!("class {c} cannot be cast to class java.util.Map ({c} and java.util.Map are in module java.base of loader 'bootstrap')")) };
        let mut c = Config::new("", match d { Value::Object(o) => o, v => return Err(cast(&v)) });
        let source = c.map("_source")?.ok_or_else(|| c.bad("_source", "required property is missing"))?;
        let mut text = |k: &str, or: Option<&str>| match c.any(k) { None => Ok(or.map_or(V::Null, V::text)), Some(Value::String(s)) => Ok(V::text(s)), Some(Value::Number(n)) if n.as_i64().is_some_and(|n| i32::try_from(n).is_ok()) => Ok(V::text(n.to_string())), Some(v) => Err(c.bad(k, format!("property isn't a string or int, but of type [{}]", class(&v)))) };
        let (index, id, routing) = (text("_index", Some("_index"))?, text("_id", Some("_id"))?, text("_routing", None)?);
        let number = |v: V| -> Res<V> { match &v { V::Str(s) => crate::painless::java_long(s).map(V::Long).map_err(super::document::failed), v => Ok(v.clone()) } };
        let version = number(text("_version", None)?)?;
        let kind = text("_version_type", None)?;
        if let V::Str(k) = &kind && !["internal", "external", "external_gte"].contains(&&**k) { return Err(EsError::bad(format!("No version type match [{k}]"))) }
        let mut about = vec![("_index", index), ("_id", id), ("_version", if version.is_null() { V::Long(-3) } else { version })];
        if !routing.is_null() { about.push(("_routing", routing)) }
        if !kind.is_null() { about.push(("_version_type", kind)) }
        for k in ["_if_seq_no", "_if_primary_term"] { let v = number(text(k, None)?)?; if !v.is_null() { about.push((k, v)) } }
        Ok(Document::new(&Value::Object(source), about))
    }).collect::<Res<Vec<_>>>()?;
    let mut out = vec![];
    for d in &docs {
        let mut trace = verbose.then(Vec::new);
        let done = match pipeline { Some(p) => p.run(d, &env, &mut trace), None => env.send(id.unwrap_or_default(), d).map(|()| true).map_err(Failure::from) };
        out.push(match (trace, done) {
            (Some(t), _) => json!({"processor_results": t}),
            (None, Ok(true)) => json!({"doc": d.shown(true)}),
            (None, Ok(false)) => Value::Null,
            (None, Err(f)) => json!({"error": f.error.response()["error"].take()}),
        });
        if let Some(e) = d.broke.take() { return Err(e) }
    }
    Ok(json!({"docs": out}))
}
