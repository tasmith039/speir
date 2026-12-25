//! Synonym sets over the API: `/_synonyms`, and making the analyzers of an index read them again.
use super::*;
use crate::analysis::sets::{self, Set, Sets};
use crate::index::write_atomically;
use std::path::Path;

/// As many as Elasticsearch allows, in a set and in an answer.
const MOST_RULES: usize = 100_000;
const MOST_SHOWN: i64 = 10_000;

fn file(root: &Path) -> PathBuf { root.join("_synonyms.json") }
/// Reads the sets, which has to happen before opening the indexes that use them.
pub fn load(root: &Path) -> Res<()> {
    let path = file(root);
    let saved: Value = if path.exists() { serde_json::from_slice(&std::fs::read(&path)?).map_err(|e| EsError::internal(format!("[_synonyms.json] can't be read: {e}")))? } else { json!({}) };
    let set = |s: &Value| s.as_object().into_iter().flatten().filter_map(|(id, rule)| Some((id.clone(), rule.as_str()?.to_string()))).collect::<Set>();
    sets::replace(saved["sets"].as_object().into_iter().flatten().map(|(name, s)| (name.clone(), Arc::new(set(s)))).collect());
    Ok(())
}
fn save(root: &Path, sets: &Sets) -> Res<()> {
    let sets: BTreeMap<&String, &Set> = sets.iter().map(|(name, s)| (name, &**s)).collect();
    Ok(write_atomically(&file(root), &serde_json::to_vec(&json!({"format": 1, "sets": sets})).map_err(EsError::internal)?)?)
}

fn missing(what: String) -> EsError { EsError::new(404, "resource_not_found_exception", what) }
fn find(name: &str) -> Res<Arc<Set>> { sets::all().get(name).cloned().ok_or_else(|| missing(format!("synonyms set [{name}] not found"))) }

/// The text under a key of a rule, and nothing else but the keys that may be there.
fn fields<'a>(v: &'a Value, what: &str, allowed: &[&str]) -> Res<&'a Map<String, Value>> {
    let bad = |why: String| Err(EsError::bad(format!("Failed to parse: [{what}] {why}")));
    let Some(o) = v.as_object() else { return bad("Expected START_OBJECT".into()) };
    if let Some(k) = o.keys().find(|k| !allowed.contains(&k.as_str())) { return bad(format!("unknown field [{k}]")) }
    Ok(o)
}
fn rule(v: &Value) -> Res<&str> {
    match v.get("synonyms") { Some(Value::String(s)) => Ok(s), None => Err(EsError::bad("Failed to parse: Required [synonyms]")), _ => Err(EsError::bad("Failed to parse: [synonyms] must be a string")) }
}
fn part<T>(all: impl Iterator<Item = T>, p: &Params) -> Res<Vec<T>> {
    let number = |k: &str, usual: i64| p.get(k).map_or(Ok(usual), |v| v.parse::<i32>().map(i64::from).map_err(|_| EsError::bad(format!("Failed to parse int parameter [{k}] with value [{v}]"))));
    let (from, size) = (number("from", 0)?, number("size", 10)?);
    let checks = [
        (from < 0, "[from] must be a positive integer".to_string()), (size < 0, "[size] must be a positive integer".into()), (size > MOST_SHOWN, format!("[size] must be less than or equal to {MOST_SHOWN}")),
        (from + size > MOST_SHOWN, format!("Too many results to retrieve. [from] + [size] must be less than or equal to {MOST_SHOWN}")),
    ];
    invalid(&checks.into_iter().filter(|c| c.0).map(|c| c.1).collect::<Vec<_>>())?;
    Ok(all.skip(from as usize).take(size as usize).collect())
}

impl Engine {
    pub(super) fn synonyms(&self, m: &str, rest: &[&str], r: &Request, p: &Params, path: &str) -> Res<Response> {
        r.who.everything("use _synonyms")?;
        let show = |(id, rule): (&String, &String)| json!({"id": id, "synonyms": rule});
        match (m, rest) {
            ("GET", []) => {
                p.check(path, &["from", "size"])?;
                let all = sets::all();
                Response::ok(json!({"count": all.len(), "results": part(all.iter().map(|(name, s)| json!({"synonyms_set": name, "count": s.len()})), p)?}))
            }
            ("GET", [name]) => { p.check(path, &["from", "size"])?; let set = find(name)?; Response::ok(json!({"count": set.len(), "synonyms_set": part(set.iter().map(show), p)?})) }
            ("GET", [name, id]) => { p.check(path, &[])?; find(name)?.get_key_value(*id).map_or_else(|| Err(missing(format!("synonym rule [{id}] not found"))), |r| Response::ok(show(r))) }
            ("PUT", [name]) => {
                p.check(path, &["refresh", "append"])?;
                let append = p.flag("append")?;
                let body = json_body(&r.body)?;
                let listed = match fields(&body, "synonyms_set", &["synonyms_set"])?.get("synonyms_set") { Some(Value::Array(a)) => a.as_slice(), Some(one @ Value::Object(_)) => std::slice::from_ref(one), None => return Err(EsError::bad("Failed to parse: Required [synonyms_set]")), _ => return Err(EsError::bad("Failed to parse: [synonyms_set] must be a list of rules")) };
                let mut set = Set::new();
                let mut wrong = vec![];
                for v in listed {
                    fields(v, "synonym_rule", &["id", "synonyms"])?;
                    let id = match &v["id"] { Value::Null => self.new_id(), Value::String(s) => s.clone(), _ => return Err(EsError::bad("Failed to parse: [id] must be a string")) };
                    let rule = rule(v)?;
                    wrong.extend(sets::wrong(rule));
                    set.insert(id, rule.into());
                }
                invalid(&wrong)?;
                if listed.len() > MOST_RULES { return Err(too_many()) }
                let _one_at_a_time = self.creating.lock().unwrap();
                let before = find(name).ok();
                if append && let Some(before) = &before {
                    if before.len() + listed.len() > MOST_RULES { return Err(too_many()) }
                    set = before.iter().map(|(id, rule)| (id.clone(), rule.clone())).chain(set).collect();
                }
                self.change(name, Some(set), if before.is_some() { "updated" } else { "created" }, p)
            }
            ("PUT", [name, id]) => {
                p.check(path, &["refresh"])?;
                let body = json_body(&r.body)?;
                fields(&body, "synonyms", &["synonyms"])?;
                let rule = rule(&body)?;
                invalid(&sets::wrong(rule).into_iter().collect::<Vec<_>>())?;
                let _one_at_a_time = self.creating.lock().unwrap();
                let mut set = (*find(name)?).clone();
                let new = set.insert(id.to_string(), rule.into()).is_none();
                if set.len() > MOST_RULES { return Err(too_many()) }
                self.change(name, Some(set), if new { "created" } else { "updated" }, p)
            }
            ("DELETE", [name, id]) => {
                p.check(path, &["refresh"])?;
                let _one_at_a_time = self.creating.lock().unwrap();
                let mut set = (*find(name)?).clone();
                if set.remove(*id).is_none() { return Err(missing(format!("synonym rule [{id}] not found on synonyms set [{name}]"))) }
                self.change(name, Some(set), "deleted", p)
            }
            ("DELETE", [name]) => {
                p.check(path, &[])?;
                let _one_at_a_time = self.creating.lock().unwrap();
                let users: Vec<String> = self.each().iter().filter(|i| !i.is_closed() && !i.mapping().analyzers.changing(Some(name)).is_empty()).map(|i| i.name.clone()).collect();
                if !users.is_empty() { return Err(EsError::bad(format!("synonyms set [{name}] cannot be deleted as it is used in the following indices: {}", users.join(", ")))) }
                find(name)?;
                self.store(name, None)?;
                Response::ok(json!({"acknowledged": true}))
            }
            _ => Err(EsError::unsupported(format!("{m} {path}"))),
        }
    }

    /// Changes a set, and has the indexes use it. `creating` must be locked, so that no index appears meanwhile.
    fn change(&self, name: &str, set: Option<Set>, result: &str, p: &Params) -> Res<Response> {
        let refresh = p.get("refresh").is_none() || p.flag("refresh")?;
        self.store(name, set)?;
        let mut out = json!({"result": result});
        if refresh { out["reload_analyzers_details"] = self.reloaded(&self.each().into_iter().filter(|i| !i.is_closed()).collect::<Vec<_>>(), Some(name))? }
        Response::with(if result == "created" { 201 } else { 200 }, out)
    }
    /// A set that an index can't use is refused: it would leave that index without its analyzers, for good after a restart.
    fn store(&self, name: &str, set: Option<Set>) -> Res<()> {
        let before = sets::all();
        let mut after = before.clone();
        match set { Some(s) => { after.insert(name.into(), Arc::new(s)); } None => { after.remove(name); } }
        sets::replace(after.clone());
        let usable = || self.each().iter().filter(|i| !i.mapping().analyzers.changing(Some(name)).is_empty()).try_for_each(|i| i.new_analyzers().map(|_| ()).map_err(|e| EsError::bad(format!("the index [{}] can't use these synonyms: {}", i.name, e.reason))));
        usable().and_then(|()| save(&self.root, &after)).inspect_err(|_| sets::replace(before))
    }
    /// Has indexes read their synonym sets again.
    fn reloaded(&self, indexes: &[Arc<Index>], set: Option<&str>) -> Res<Value> {
        let mut details = vec![];
        for i in indexes {
            let names: Vec<String> = i.mapping().analyzers.changing(set).into_iter().map(str::to_string).collect();
            if !names.is_empty() { i.reload_analyzers()? }
            if set.is_none() || !names.is_empty() { details.push(json!({"index": i.name, "reloaded_analyzers": names, "reloaded_node_ids": [jobs::NODE]})) }
        }
        Ok(json!({"_shards": {"total": indexes.len(), "successful": indexes.len(), "failed": 0}, "reload_details": details}))
    }

    pub(super) fn reload(&self, who: &Access, name: &str, r: &Request, p: &Params, path: &str) -> Res<Response> {
        p.check(path, &["resource"])?;
        if !r.body.is_empty() { return Err(EsError::bad(format!("request [{} {path}] does not support having a body", r.method))) }
        let of = match self.index(who, name, Need::Manage) { Err(e) if p.ignores(&e)? => vec![], ix => vec![ix?] };
        for i in &of { i.check_open()? }
        let _one_at_a_time = self.creating.lock().unwrap();
        Response::ok(self.reloaded(&of, p.get("resource"))?)
    }
    /// A closed index doesn't hear about changes to its synonym sets.
    pub(super) fn open_again(&self, ix: &Index) -> Res<()> {
        let _one_at_a_time = self.creating.lock().unwrap();
        ix.reload_analyzers()?;
        ix.set_closed(false)
    }
}

fn too_many() -> EsError { EsError::bad(format!("The number of synonym rules in a synonym set cannot exceed {MOST_RULES}")) }
