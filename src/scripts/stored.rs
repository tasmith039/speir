//! Scripts that are kept by a name, for requests to use: `/_scripts/{id}`.
use crate::error::{EsError, Res};
use crate::index::write_atomically;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

/// As long as one can be in Elasticsearch.
const LONGEST: usize = 65_535;
#[derive(Debug)]
pub struct Stored { pub lang: String, pub source: String, options: Value }
type All = BTreeMap<String, Arc<Stored>>;
static ALL: RwLock<All> = RwLock::new(BTreeMap::new());

fn file(root: &Path) -> PathBuf { root.join("_scripts.json") }
pub fn load(root: &Path) -> Res<()> {
    let path = file(root);
    let saved: Value = if path.exists() { serde_json::from_slice(&std::fs::read(&path)?).map_err(|e| EsError::internal(format!("[_scripts.json] can't be read: {e}")))? } else { json!({}) };
    let one = |v: &Value| Some(Arc::new(Stored { lang: v["lang"].as_str()?.into(), source: v["source"].as_str()?.into(), options: v["options"].clone() }));
    *ALL.write().unwrap() = saved["scripts"].as_object().into_iter().flatten().filter_map(|(id, v)| Some((id.clone(), one(v)?))).collect();
    Ok(())
}
impl Stored {
    fn json(&self) -> Value { let mut v = json!({"lang": self.lang, "source": self.source}); if self.options.as_object().is_some_and(|o| !o.is_empty()) { v["options"] = self.options.clone() } v }
    fn parse(body: &Value) -> Res<Stored> {
        let wrong = |why: &str| EsError::bad(why);
        let o = body.as_object().ok_or_else(|| wrong("must specify <script>"))?;
        if let Some(k) = o.keys().find(|k| *k != "script") { return Err(EsError::parse(format!("unexpected field [{k}], expected [script]"))) }
        let s = o.get("script").and_then(Value::as_object).ok_or_else(|| EsError::parse("unexpected token [VALUE_STRING], expected [{, <source>]"))?;
        if let Some(k) = s.keys().find(|k| !["lang", "source", "options", "params"].contains(&k.as_str())) { return Err(EsError::new(400, "x_content_parse_exception", format!("[stored script source] unknown field [{k}]"))) }
        let lang = s.get("lang").and_then(Value::as_str).ok_or_else(|| wrong("must specify lang for stored script"))?;
        let source = match s.get("source") { Some(Value::String(t)) => t.clone(), Some(v @ Value::Object(_)) => v.to_string(), _ => return Err(wrong("must specify source for stored script")) };
        if source.is_empty() { return Err(wrong("source cannot be empty")) }
        match lang { "painless" | "mustache" => {} "expression" => return Err(EsError::unsupported("scripts in the language [expression]; use [painless]")), other => return Err(wrong(&format!("unable to put stored script with unsupported lang [{other}]"))) }
        Ok(Stored { lang: lang.into(), source, options: s.get("options").cloned().unwrap_or(if s["source"].is_object() { json!({"content_type": "application/json;charset=utf-8"}) } else { json!({}) }) })
    }
}
pub fn find(id: &str) -> Res<Arc<Stored>> { ALL.read().unwrap().get(id).cloned().ok_or_else(|| EsError::new(404, "resource_not_found_exception", format!("unable to find script [{id}] in cluster state"))) }
pub fn show(id: &str) -> Option<Value> { ALL.read().unwrap().get(id).map(|s| json!({"_id": id, "found": true, "script": s.json()})) }

/// Keep a script, or with `None` forget it. It's in the file before anyone can use it.
fn change(root: &Path, id: &str, new: Option<Stored>) -> Res<()> {
    let mut all = ALL.write().unwrap();
    let mut after = all.clone();
    match new { Some(s) => { after.insert(id.into(), Arc::new(s)); } None => { after.remove(id); } }
    let saved: Map<String, Value> = after.iter().map(|(id, s)| (id.clone(), s.json())).collect();
    write_atomically(&file(root), &serde_json::to_vec(&json!({"format": 1, "scripts": saved})).map_err(EsError::internal)?)?;
    *all = after;
    Ok(())
}
pub fn put(root: &Path, id: &str, body: &Value, context: Option<&str>) -> Res<()> {
    if id.contains('#') { return Err(EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: id cannot contain '#' for stored script;")) }
    let s = Stored::parse(body)?;
    if s.source.len() > LONGEST { return Err(EsError::bad(format!("exceeded max allowed stored script size in bytes [{LONGEST}] with size [{}] for script [{id}]", s.source.len()))) }
    if s.lang == "painless" {
        if let Some(name) = context {
            let Some(c) = super::Context::named(name) else { return Err(EsError::bad(format!("failed to parse/compile stored script [{id}]")).with(json!({"caused_by": {"type": "illegal_argument_exception", "reason": format!("Unknown context [{name}]")}}))) };
            super::Script::of(&s.source, json!({}), c)?;
        }
    }
    change(root, id, Some(s))
}
pub fn delete(root: &Path, id: &str) -> Res<()> { if show(id).is_none() { return Err(EsError::new(404, "resource_not_found_exception", format!("stored script [{id}] does not exist and cannot be deleted"))) } change(root, id, None) }
