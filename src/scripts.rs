//! Scripts in requests: where they come from, what each kind is given, and running them over the records of a segment.
pub mod hits;
pub mod queries;
pub mod records;
pub mod scoring;
pub mod stored;
pub mod templates;
pub mod updates;
use crate::error::{EsError, Res, token};
use crate::painless::{self, limits, Dict, Given, Machine, Order, Program, Run, Thrown, Ty, V, argument};
use records::Records;
use serde_json::{Map, Value, json};
use std::rc::Rc;
use std::sync::Arc;
use tantivy::DocId;

/// What a script is for, which decides what it's given and what it has to answer with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Context {
    Test, Score, Filter, Field, Aggs, Init, Map, Combine, Reduce, Bucket, Select, Moving, SortNumber, SortText, Least, Update, Ingest, /** Whether a processor of a pipeline does something. */ Check, Interval, Heuristic, Token,
    /// The values of a field that a script works out, of this type.
    Emit(&'static str),
}
type Names = &'static [(&'static str, Ty)];
const MAP: Ty = Ty::Class("Map");
const RECORD: Names = &[("params", MAP), ("doc", MAP)];
const TEXT: Ty = Ty::Class("String");
type Calls = &'static [(&'static str, &'static [Ty])];
const FIELD: Calls = &[("field", &[TEXT]), ("$", &[TEXT, Ty::Def])];
impl Context {
    /// Whether [params] has the record in it too: [_source], [doc] and [_fields].
    fn shows(self) -> bool { matches!(self, Context::Score | Context::Field | Context::Aggs | Context::Map | Context::Emit(_) | Context::SortNumber | Context::SortText) }
    fn names(self) -> Names {
        match self {
            Context::Test | Context::Bucket | Context::Select | Context::Heuristic => &[("params", MAP)],
            Context::Score => &[("params", MAP), ("doc", MAP), ("_score", Ty::Double)],
            Context::Filter | Context::Field | Context::Least | Context::Emit(_) => RECORD,
            Context::Aggs => &[("params", MAP), ("doc", MAP), ("_score", Ty::Def), ("_value", Ty::Def)],
            Context::SortNumber | Context::SortText => &[("params", MAP), ("doc", MAP), ("_score", Ty::Def)],
            Context::Init | Context::Combine => &[("params", MAP), ("state", MAP)],
            Context::Map => &[("params", MAP), ("doc", MAP), ("_score", Ty::Def), ("state", MAP)],
            Context::Reduce => &[("params", MAP), ("states", Ty::Class("List"))],
            Context::Moving => &[("params", MAP), ("values", Ty::Def)],
            Context::Update | Context::Ingest | Context::Check => &[("params", MAP), ("ctx", MAP)],
            Context::Interval => &[("interval", Ty::Class("IntervalFilterScript.Interval"))],
            Context::Token => &[("token", Ty::Class("AnalysisPredicateScript.Token"))],
        }
    }
    /// By the name that requests have for it.
    pub fn named(name: &str) -> Option<Context> {
        Some(match name {
            "painless_test" => Context::Test, "score" => Context::Score, "filter" => Context::Filter, "field" => Context::Field, "aggs" => Context::Aggs, "aggs_init" => Context::Init, "aggs_map" => Context::Map, "aggs_combine" => Context::Combine, "aggs_reduce" => Context::Reduce,
            "bucket_aggregation" => Context::Bucket, "aggregation_selector" => Context::Select, "moving-function" => Context::Moving, "number_sort" => Context::SortNumber, "string_sort" => Context::SortText, "terms_set" => Context::Least, "update" | "reindex" | "update_by_query" => Context::Update, "ingest" => Context::Ingest,
            "interval" => Context::Interval, "script_heuristic" => Context::Heuristic, "analysis" => Context::Token,
            "boolean_field" => Context::Emit("boolean"), "composite_field" => Context::Emit("composite"), "date_field" => Context::Emit("date"), "double_field" => Context::Emit("double"), "geo_point_field" => Context::Emit("geo_point"), "ip_field" => Context::Emit("ip"), "keyword_field" => Context::Emit("keyword"), "long_field" => Context::Emit("long"),
            _ => return None,
        })
    }
    fn gives(self) -> Ty {
        match self {
            Context::Test | Context::Field | Context::Aggs | Context::Combine | Context::Reduce => Ty::Def,
            Context::Score | Context::Moving | Context::SortNumber | Context::Heuristic => Ty::Double,
            Context::Filter | Context::Select | Context::Interval | Context::Token | Context::Check => Ty::Bool,
            Context::Init | Context::Map | Context::Update | Context::Ingest | Context::Emit(_) => Ty::Void,
            Context::Bucket | Context::Least => Ty::Class("Number"),
            Context::SortText => Ty::Class("String"),
        }
    }
    fn calls(self) -> Vec<(&'static str, &'static [Ty])> {
        let mut all = if self.names().iter().any(|n| n.0 == "doc") { FIELD.to_vec() } else { vec![] };
        if self == Context::Score { all.extend(scoring::CALLS) }
        if [Context::Update, Context::Ingest, Context::Check].contains(&self) { all.extend(FIELD) }
        if [Context::Update, Context::Ingest].contains(&self) { all.push(("metadata", &[])) }
        if let Context::Emit(ty) = self {
            all.push(("emit", match ty { "geo_point" => &[Ty::Double, Ty::Double], "boolean" => &[Ty::Bool], "long" | "date" => &[Ty::Long], "double" => &[Ty::Double], "composite" => &[MAP], _ => &[TEXT] }));
            if ty == "date" { all.push(("parse", &[Ty::Def])) }
            if ty == "composite" { all.push(("emit", &[TEXT, Ty::Def])) }
        }
        all
    }
}

/// A script that's ready to run, with what the request gives it.
#[derive(Clone, Debug)]
pub struct Script { program: Arc<Program>, params: Arc<Value>, context: Context, /** Whether it can only go around its loops so many times. */ counted: bool }

/// What a request says a script is.
pub struct Said { pub lang: String, pub source: String, pub params: Value }

fn wrong(why: impl Into<String>) -> EsError { EsError::new(400, "x_content_parse_exception", why) }
impl Said {
    pub fn parse(v: &Value) -> Res<Said> {
        let o = match v {
            Value::String(s) => return Ok(Said { lang: "painless".into(), source: s.clone(), params: json!({}) }),
            Value::Object(o) => o,
            v => return Err(wrong(format!("[script] Expected START_OBJECT but was: {}", token(v)))),
        };
        if let Some(k) = o.keys().find(|k| !["source", "id", "lang", "params", "options"].contains(&k.as_str())) { return Err(wrong(format!("[script] unknown field [{k}]"))) }
        let text = |k: &str| match o.get(k) { None => Ok(None), Some(Value::String(s)) => Ok(Some(s.clone())), Some(v) => Err(wrong(format!("[script] {k} doesn't support values of type: {}", token(v)))) };
        let params = match o.get("params") { None | Some(Value::Null) => json!({}), Some(p) if p.is_object() => p.clone(), Some(p) => return Err(wrong(format!("[script] params doesn't support values of type: {}", token(p)))) };
        let lang = text("lang")?;
        let source = match o.get("source") { Some(s @ Value::Object(_)) => Some(s.to_string()), _ => text("source")? };
        let (lang, source) = match (source, text("id")?) {
            (Some(_), Some(_)) => return Err(EsError::bad("must only use one of [source, id] when specifying a script")),
            (None, None) => return Err(EsError::bad("must specify either [source] for an inline script or [id] for a stored script")),
            (Some(s), None) => (lang.unwrap_or_else(|| "painless".into()), s),
            (None, Some(id)) => {
                if lang.is_some() { return Err(EsError::bad("illegally specified <lang> for a stored script")) }
                let s = stored::find(&id)?;
                (s.lang.clone(), s.source.clone())
            }
        };
        if o.get("options").and_then(Value::as_object).is_some_and(|o| !o.is_empty()) && lang != "mustache" { return Err(EsError::unsupported("[options] of a script")) }
        Ok(Said { lang, source, params })
    }
}

impl Script {
    pub fn parse(v: &Value, context: Context) -> Res<Script> {
        let said = Said::parse(v)?;
        match said.lang.as_str() {
            "painless" => {}
            "expression" => return Err(EsError::unsupported("scripts in the language [expression]; use [painless]")),
            "mustache" => return Err(EsError::new(400, "general_script_exception", format!("Failed to compile inline script [{}] using lang [mustache]", said.source))),
            other => return Err(EsError::bad(format!("script_lang not supported [{other}]"))),
        }
        Script::of(&said.source, said.params, context)
    }
    pub fn of(text: &str, params: Value, context: Context) -> Res<Script> {
        if !context.shows() && text.contains("_fields") && ["['_fields']", "[\"_fields\"]", "params._fields"].iter().any(|f| text.contains(f)) { return Err(EsError::unsupported("[_fields] in scripts; use [doc] or [params._source]")) }
        // Elasticsearch puts more in there than what the request gives.
        if context.names().iter().any(|n| n.0 == "doc") && ["size(", "isEmpty(", "keySet(", "entrySet(", "values(", "forEach(", "containsValue("].iter().any(|m| text.contains(&format!("params.{m}"))) { return Err(EsError::unsupported("going through all of [params] in scripts")) }
        if context == Context::Score && ["_termStats", "explanation."].iter().any(|n| text.contains(n)) { return Err(EsError::unsupported("[_termStats] and [explanation] in scripts")) }
        if ![Context::Moving, Context::Test].contains(&context) && text.contains("MovingFunctions") { return Err(failed(&Thrown { class: "java.lang.IllegalArgumentException", why: "cannot resolve symbol [MovingFunctions]".into() }, "compile error", text)) }
        if context != Context::Ingest && text.contains("Processors.") { return Err(failed(&Thrown { class: "java.lang.IllegalArgumentException", why: "cannot resolve symbol [Processors]".into() }, "compile error", text)) }
        let calls = context.calls();
        let program = painless::program(text, &Given { names: context.names(), calls: &calls, gives: context.gives() }).map_err(|(t, at)| { let e = failed(&t, "compile error", text); match at { Some(at) if e.kind == "script_exception" => pointed(e, text, at), _ => e } })?;
        let counted = matches!(context, Context::Test | Context::Emit(_) | Context::Ingest | Context::Check | Context::Heuristic | Context::Token);
        Ok(Script { program: Arc::new(program), params: Arc::new(params), context, counted })
    }
    /// The same script with these [params].
    pub fn with(&self, params: Map<String, Value>) -> Res<Script> { Ok(Script { params: Arc::new(Value::Object(params)), ..self.clone() }) }
    /// The same script, where Elasticsearch counts how often it goes around its loops. That depends on more than the context:
    /// a search can be stopped, so most of its scripts can take as long as they want.
    pub fn counted(self) -> Script { Script { counted: true, ..self } }
    pub fn text(&self) -> &str { &self.program.text }
    pub fn uses(&self, name: &str) -> bool { self.program.uses.contains(name) }
    /// Whether it says the same as another.
    pub fn same(&self, o: &Script) -> bool { self.context == o.context && self.text() == o.text() && self.params == o.params }
    /// Whether what it says has to do with the score of a record.
    pub fn scored(&self) -> bool { self.uses("_score") }
    pub fn error(&self, t: &Thrown) -> EsError { failed(t, "runtime error", self.text()) }
}

/// Java's name for something thrown as Elasticsearch has it in answers: `illegal_argument_exception`.
fn snake(class: &str) -> String {
    let name = class.rsplit('.').next().unwrap_or(class);
    let mut out = String::new();
    for c in name.chars() { if c.is_ascii_uppercase() && !out.is_empty() { out.push('_') } out.push(c.to_ascii_lowercase()) }
    out
}
fn failed(t: &Thrown, when: &str, text: &str) -> EsError {
    if ["UnsupportedError", limits::LOOPED].contains(&t.class) { return EsError::bad(t.why.clone()) }
    if t.class == limits::LATE { return EsError::new(429, "search_timeout_exception", "Time exceeded: a script took longer than the [timeout] of the search. Speir doesn't answer with a part of what there is") }
    let first = text.lines().next().unwrap_or_default();
    let shown = if text.lines().count() > 1 { format!("{first} ...") } else { first.to_string() };
    EsError::new(400, "script_exception", when).with(json!({"script_stack": [], "script": shown, "lang": "painless", "caused_by": {"type": snake(t.class), "reason": t.why}}))
}
/// Whether a field can be left out when its script ends with this. What Speir can't do, or stops, isn't the script's mistake.
pub fn forgivable(e: &EsError) -> bool { e.kind == "script_exception" && !e.more.as_ref().and_then(|m| m["caused_by"]["type"].as_str()).is_some_and(|t| t.ends_with("_error")) }
/// Show where in the script something is wrong.
fn pointed(e: EsError, text: &str, at: usize) -> EsError {
    const AROUND: usize = 25;
    let all: Vec<char> = text.chars().collect();
    let at = text.char_indices().take_while(|(i, _)| *i < at).count();
    let (from, to) = (at.saturating_sub(AROUND), (at + AROUND).min(all.len()));
    let (before, after) = (if from > 0 { "... " } else { "" }, if to < all.len() { " ..." } else { "" });
    let shown: String = all[from..to].iter().map(|c| if c.is_whitespace() { ' ' } else { *c }).collect();
    let mut more = e.more.as_deref().cloned().unwrap_or_default();
    more["script_stack"] = json!([format!("{before}{shown}{after}"), format!("{}^---- HERE", " ".repeat(at - from + before.len()))]);
    more["position"] = json!({"offset": at, "start": from, "end": to});
    e.with(more)
}
/// Something wrong with a script that's part of a query.
pub fn in_query(e: EsError) -> EsError {
    if !["script_exception", "resource_not_found_exception"].contains(&e.kind) { return e }
    crate::query::cant(e.reason.clone()).with(json!({"caused_by": e.body()}))
}

/// A script with what it's given, for the records of one segment. It isn't for more than one thread.
pub struct Runner { script: Script, host: scoring::Here, names: Vec<Slot>, params: Rc<Dict>, source: bool }
enum Slot { Kept(V), Score, Given }

impl Runner {
    pub fn new(script: &Script, records: Option<Rc<Records>>) -> Runner { let emits = if let Context::Emit(ty) = script.context { Some((ty, format!("{ty}_field"))) } else { None }; Runner::with(script, records, emits) }
    /// One that gives the values of a runtime field.
    pub fn emitting(script: &Script, records: Rc<Records>, field: &str) -> Runner { let Context::Emit(ty) = script.context else { unreachable!("it's for a runtime field") }; Runner::with(script, Some(records), Some((ty, field.into()))) }
    fn with(script: &Script, records: Option<Rc<Records>>, emits: Option<(&'static str, String)>) -> Runner {
        let params = match V::of(&script.params, Order::Hash) { V::Map(m) => m, _ => Rc::new(Dict::of(Order::Hash)) };
        let text = script.text();
        let shown = script.context.shows();
        // A script that changes records can't change what it's given with them.
        let params = if script.context == Context::Update { Dict::fixed(Order::Hash, params.pairs()) } else { params };
        if let Some(r) = records.as_ref().filter(|_| shown) { for k in ["doc", "_doc"] { if text.contains(&format!("params.{k}")) || text.contains(&format!("params['{k}']")) { params.put(V::text(k), r.doc()); } } }
        if let Some(r) = records.as_ref().filter(|_| shown && text.contains("_fields")) { params.put(V::text("_fields"), r.stored()); }
        let names = script.context.names().iter().map(|(n, _)| match *n {
            "params" => Slot::Kept(V::Map(params.clone())),
            "doc" => Slot::Kept(records.as_ref().map_or(V::Null, |r| r.doc())),
            "_score" => Slot::Score,
            _ => Slot::Given,
        }).collect();
        Runner { source: shown && records.is_some() && text.contains("_source"), host: scoring::Here::new(records, emits), script: script.clone(), names, params }
    }
    /// Run it for a record, which scored this much.
    pub fn at(&self, doc: DocId, score: f64, given: &[V]) -> Res<V> { self.on(doc, 0, score, given) }
    /// The same for one of the objects in a record.
    pub fn on(&self, doc: DocId, object: i64, score: f64, given: &[V]) -> Res<V> { if let Some(r) = &self.host.records { r.go(doc, object) } self.run(score, given) }
    /// The other things it gets, in the order of its context's names.
    pub fn run(&self, score: f64, given: &[V]) -> Res<V> {
        self.try_run(score, given).map_err(|t| {
            let e = self.script.error(&t);
            if t.class == limits::LOOPED { return EsError::bad(format!("{}{}", t.why, match self.script.context { Context::Init => " (Scripted metric aggs init script)", Context::Map => " (Scripted metric aggs map script)", Context::Combine => " (Scripted metric aggs combine script)", Context::Reduce => " (reduce script)", _ => "" })) }
            // When it was the script of a runtime field that failed, that one says why.
            let inner = if t.class == records::INNER { self.host.records.as_ref().and_then(|r| r.wrong.take()) } else { None };
            match inner { Some(inner) => { let mut more = e.more.as_deref().cloned().unwrap_or_default(); more["caused_by"] = inner.body(); e.with(more) } None => e }
        })
    }
    fn try_run(&self, score: f64, given: &[V]) -> Run<V> {
        if self.source && let Some(r) = &self.host.records { self.params.put(V::text("_source"), r.source.map()?); }
        if [Context::Update, Context::Ingest, Context::Check].contains(&self.script.context) { self.host.ctx.replace(given.first().cloned()); }
        let mut given = given.iter();
        let names: Vec<V> = self.names.iter().map(|s| match s { Slot::Kept(v) => v.clone(), Slot::Score => V::Double(score), Slot::Given => given.next().cloned().unwrap_or(V::Null) }).collect();
        Machine::new(&self.script.program, &self.host, self.script.counted).run(&names)
    }
    /// Something more in [params], for the next time it runs.
    pub fn give(&self, name: &str, v: V) { self.params.put(V::text(name), v); }
    /// The values it called `emit` with.
    pub fn emitted(&self) -> Vec<V> { std::mem::take(&mut *self.host.emitted.borrow_mut()) }
}

/// Something that stays with the thread it was made on. What Tantivy goes through records with has to be able to move to
/// another thread, though it never does here, and the values of a script can't.
pub struct Mine<T> { on: std::thread::ThreadId, it: std::mem::ManuallyDrop<T> }
// Any use from another thread stops the program, and there it isn't cleaned up either.
unsafe impl<T> Send for Mine<T> {}
unsafe impl<T> Sync for Mine<T> {}
impl<T> Mine<T> { pub fn new(it: T) -> Self { Mine { on: std::thread::current().id(), it: std::mem::ManuallyDrop::new(it) } } }
impl<T> std::ops::Deref for Mine<T> { type Target = T; fn deref(&self) -> &T { assert_eq!(self.on, std::thread::current().id(), "a script is run on another thread"); &self.it } }
impl<T> Drop for Mine<T> { fn drop(&mut self) { if self.on == std::thread::current().id() { unsafe { std::mem::ManuallyDrop::drop(&mut self.it) } } } }

/// What a script field shows: a list as its values, and anything else as the only one.
pub fn shown(v: &V) -> Res<Vec<Value>> {
    let list = match v { V::List(l) => l.of.is_none(), V::Set(_) => true, V::Obj(o) => matches!(&**o, painless::Obj::Thing(t) if t.items().is_some()), _ => false };
    let one = |v: &V| written(v);
    if list { v.items().map_err(|t| EsError::bad(t.why))?.iter().map(one).collect() } else { Ok(vec![one(v)?]) }
}
/// A value in an answer. Those that have no form there are still shown as something, as Elasticsearch does.
pub fn written(v: &V) -> Res<Value> {
    Ok(match v {
        V::Char(_) => json!("<unserializable>"),
        V::List(_) | V::Set(_) => Value::Array(v.items().map_err(|t| EsError::bad(t.why))?.iter().map(written).collect::<Res<_>>()?),
        V::Map(m) => { let mut out = Map::new(); for (k, v) in m.pairs() { out.insert(k.to_string(), written(&v)?); } Value::Object(out) }
        V::Obj(o) if let painless::Obj::Thing(t) = &**o && let Some(all) = t.loops() => Value::Array(all.map_err(|t| EsError::bad(t.why))?.iter().map(written).collect::<Res<_>>()?),
        v => v.json().unwrap_or_else(|_| json!("<unserializable>")),
    })
}
/// The number a script gave, when it has to be one.
pub fn number(v: &V) -> Run<Option<f64>> { match v { V::Null => Ok(None), v if v.is_number() => v.double().map(Some), v => argument(format!("a script gave [{}], which isn't a number", v.class())) } }

