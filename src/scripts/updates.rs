//! Scripts that change records, in `_update`, `_update_by_query` and `_reindex`: they get a record as `ctx`, and what's in
//! there afterwards is what to do.
use super::{Context, Runner, Script};
use crate::error::{EsError, Res, token};
use crate::painless::{Dict, Order, Rules, V};
use serde_json::{Map, Value, json};
use std::rc::Rc;

/// A record, as a script gets it and as it leaves it.
#[derive(Clone, Debug, PartialEq)]
pub struct Record { pub index: String, pub id: Option<String>, pub version: Option<i64>, pub routing: Option<String>, pub op: Option<String>, pub source: Value }

pub struct Changer { runner: Runner, rules: Rules }
impl Changer {
    pub fn new(script: &Script, rules: Rules) -> Changer { Changer { runner: Runner::new(script, None), rules } }
    pub fn change(&self, r: &Record) -> Res<Record> {
        let text = |t: &Option<String>| t.as_ref().map_or(V::Null, V::text);
        let mut ctx = Dict::of(Order::Linked);
        let new = self.rules == Rules::One && r.version.is_none();
        ctx.put(V::text("_index"), V::text(&r.index));
        ctx.put(V::text("_id"), text(&r.id));
        // (A record that isn't there yet has none of these.)
        if !new { ctx.put(V::text("_version"), r.version.map_or(V::Null, V::Long)); ctx.put(V::text("_routing"), text(&r.routing)); }
        if self.rules == Rules::One && !new { ctx.put(V::text("_type"), V::text("_doc")); }
        ctx.put(V::text("_now"), V::Long(chrono::Utc::now().timestamp_millis()));
        ctx.put(V::text("op"), text(&r.op));
        ctx.put(V::text("_source"), V::of(&r.source, if self.rules == Rules::One { Order::Linked } else { Order::Hash }));
        ctx.rules = Some(self.rules);
        let ctx = Rc::new(ctx);
        self.runner.run(0.0, &[V::Map(ctx.clone())])?;
        let left = |k: &str| ctx.named(k).filter(|v| !v.is_null());
        let source = left("_source").unwrap_or(V::Null);
        Ok(Record {
            index: left("_index").map_or_else(String::new, |v| v.to_string()), id: left("_id").map(|v| v.to_string()), version: left("_version").and_then(|v| v.long().ok()),
            routing: left("_routing").map(|v| v.to_string()), op: left("op").map(|v| v.to_string()), source: stored(&source, 0)?,
        })
    }
}

/// How many lists and objects can be inside each other in JSON for it to be read again.
const DEEPEST: usize = 127;
/// What a script put in a record, as JSON, inside this many others. Not everything can be written.
pub fn stored(v: &V, inside: usize) -> Res<Value> {
    if inside == DEEPEST && matches!(v, V::Map(_) | V::List(_) | V::Set(_)) { return Err(EsError::unsupported("records with more than 127 lists and objects inside each other")) }
    let unknown = |class: &str| EsError::bad(format!("cannot write xcontent for unknown value of type class {class}"));
    Ok(match v {
        V::Char(_) => return Err(unknown("java.lang.Character")),
        V::Map(m) => {
            let mut out = Map::new();
            for (k, v) in m.pairs() {
                match k {
                    V::Str(s) => { out.insert(s.to_string(), stored(&v, inside + 1)?); }
                    V::Null => return Err(EsError::bad("Field name cannot be null")),
                    k => return Err(EsError::new(500, "class_cast_exception", format!("class {} cannot be cast to class java.lang.String", k.class()))),
                }
            }
            Value::Object(out)
        }
        V::List(_) | V::Set(_) => Value::Array(v.items().map_err(|t| EsError::bad(t.why))?.iter().map(|v| stored(v, inside + 1)).collect::<Res<_>>()?),
        v => v.json().map_err(|t| EsError::bad(t.why))?,
    })
}

/// The script of an `_update`, which is only read when there's something to do for it.
pub fn of_update(v: &Value) -> Res<Script> { Script::parse(v, Context::Update).map(Script::counted).map_err(executed) }
/// What went wrong with the script of an `_update`, as that says it.
pub fn executed(e: EsError) -> EsError {
    if !["script_exception", "resource_not_found_exception", "general_script_exception"].contains(&e.kind) && !e.reason.starts_with("script_lang") { return e }
    EsError::bad("failed to execute script").with(json!({"caused_by": e.body()}))
}
/// The `script` of a request for many records, as far as one can tell before there's a record for it.
pub fn of_many(v: Option<&Value>, reindex: bool) -> Res<Option<Value>> {
    let wrong = |why: String| EsError::new(400, "x_content_parse_exception", why);
    let o = match v {
        None => return Ok(None),
        Some(Value::Object(o)) => o,
        Some(v) if reindex => return Err(wrong(format!("[reindex] script doesn't support values of type: {}", token(v)))),
        Some(Value::Null) => return Ok(None),
        Some(Value::String(s)) => return Ok(Some(json!({"source": s}))),
        Some(_) => return Err(EsError::bad("Script value should be a String or a Map")),
    };
    if !reindex {
        let bad = |why: String| Err(EsError::new(400, "parse_exception", why));
        if let Some(k) = o.keys().find(|k| !["source", "id", "lang", "params", "options"].contains(&k.as_str())) { return bad(format!("Unsupported field [{k}]")) }
        if !o.contains_key("source") && !o.contains_key("id") { return bad("Expected one of [source] or [id] fields, but found none".into()) }
    }
    // Whether it's one at all. A stored script that isn't there is found out about when there's a record for it.
    if !o.contains_key("id") { super::Said::parse(&Value::Object(o.clone()))?; }
    Ok(Some(Value::Object(o.clone())))
}
