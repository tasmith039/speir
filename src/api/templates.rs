//! Index templates and the component templates they're made of: what a new index gets when its name fits.
use super::names::{Alias, aliases};
use super::*;
use crate::index::write_atomically;
use crate::search::glob;

/// As they were sent, with the settings by their full names.
#[derive(Clone, Default)]
pub struct Templates { indexes: BTreeMap<String, Value>, components: BTreeMap<String, Value>, /** Those of `_template`, which count when none of the others fits. */ old: BTreeMap<String, Value> }
/// What an index is created with.
pub struct Made { pub mappings: Value, pub settings: Value, pub aliases: BTreeMap<String, Alias> }

fn priority(t: &Value) -> i64 { t["priority"].as_i64().unwrap_or(0) }
fn texts_of(v: &Value) -> impl Iterator<Item = &str> { v.as_array().into_iter().flatten().filter_map(Value::as_str) }
/// Whether there's a name that both patterns fit.
fn overlap(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    // For each rest of `b`, whether it can go with the rest of `a` that's being looked at.
    let mut fits = vec![vec![false; b.len() + 1]; a.len() + 1];
    for i in (0..=a.len()).rev() { for j in (0..=b.len()).rev() {
        let (x, y) = (a.get(i), b.get(j));
        fits[i][j] = match (x, y) {
            (None, None) => true,
            (Some('*'), _) if fits[i + 1][j] => true,
            (_, Some('*')) if fits[i][j + 1] => true,
            (Some('*'), Some(_)) => fits[i][j + 1],
            (Some(_), Some('*')) => fits[i + 1][j],
            (Some(x), Some(y)) => x == y && fits[i + 1][j + 1],
            _ => false,
        };
    } }
    fits[0][0]
}

impl Templates {
    pub fn load(root: &std::path::Path) -> Res<Self> {
        let path = root.join("_templates.json");
        let saved: Value = if path.exists() { crate::json::own(&std::fs::read(&path)?).map_err(|e| EsError::internal(format!("[_templates.json] can't be read: {e}")))? } else { json!({}) };
        if saved["format"].as_u64().is_some_and(|f| f > 1) { return Err(EsError::internal("[_templates.json] was written by a newer version of Speir")) }
        let map = |k: &str| saved[k].as_object().into_iter().flatten().map(|(k, v)| (k.clone(), v.clone())).collect();
        Ok(Templates { indexes: map("index_templates"), components: map("component_templates"), old: map("templates") })
    }
    fn save(&self, root: &std::path::Path) -> Res<()> { Ok(write_atomically(&root.join("_templates.json"), &serde_json::to_vec(&json!({"format": 1, "index_templates": self.indexes, "component_templates": self.components, "templates": self.old})).map_err(EsError::internal)?)?) }

    /// The templates for an index with this name, and the one that counts first.
    fn matching(&self, name: &str) -> Vec<(&String, &Value)> {
        let mut found: Vec<_> = self.indexes.iter().filter(|(_, t)| texts_of(&t["index_patterns"]).any(|p| glob(p, name))).collect();
        found.sort_by_key(|(_, t)| -priority(t));
        found
    }
    /// What a template and its components come to, and what was asked for on top of that.
    fn composed(&self, t: &Value, asked: &Value) -> Res<Made> {
        let parts: Vec<&Value> = texts_of(&t["composed_of"]).filter_map(|c| Some(&self.components.get(c)?["template"])).chain([&t["template"]]).collect();
        let mut made = Made { mappings: json!({}), settings: json!({}), aliases: BTreeMap::new() };
        for p in parts.into_iter().chain([asked]) {
            crate::mapping::put_over(&mut made.mappings, &p["mappings"])?;
            crate::mapping::settings_over(&mut made.settings, p.get("settings"))?;
            made.aliases.extend(aliases(p.get("aliases"))?);
        }
        Ok(made)
    }
    /// All of the old templates that fit count, those with the highest [order] first.
    fn made_the_old_way(&self, name: &str, asked: &Value) -> Res<Made> {
        let mut found: Vec<&Value> = self.old.values().filter(|t| texts_of(&t["index_patterns"]).any(|p| glob(p, name))).collect();
        found.sort_by_key(|t| -t["order"].as_i64().unwrap_or(0));
        let mut made = Made { mappings: asked.get("mappings").filter(|m| !m.is_null()).cloned().unwrap_or(json!({})), settings: json!({}), aliases: aliases(asked.get("aliases"))? };
        for t in &found {
            under(&mut made.mappings, &t["mappings"]);
            for (n, a) in aliases(t.get("aliases"))? { made.aliases.entry(n).or_insert(a); }
        }
        for s in found.iter().rev().map(|t| t.get("settings")).chain([asked.get("settings")]) { crate::mapping::settings_over(&mut made.settings, s)? }
        Ok(made)
    }
    pub fn made(&self, name: &str, asked: &Value, auto: bool) -> Res<Made> {
        let Some((_, t)) = self.matching(name).into_iter().next() else { return if self.old.is_empty() { Ok(Made { mappings: asked.get("mappings").cloned().unwrap_or(json!({})), settings: asked.get("settings").cloned().unwrap_or(json!({})), aliases: aliases(asked.get("aliases"))? }) } else { self.made_the_old_way(name, asked) } };
        if auto && t["allow_auto_create"] == false { return Err(EsError::no_index(&format!("composable template [{}] forbids index auto creation", texts_of(&t["index_patterns"]).collect::<Vec<_>>().join(", ")))) }
        self.composed(t, asked)
    }
}

/// Add what isn't there yet, also in the objects that are there.
fn under(into: &mut Value, add: &Value) {
    fn named(l: &[Value]) -> bool { l.iter().all(|v| v.as_object().is_some_and(|o| o.len() == 1)) }
    match (into, add) {
        (Value::Object(a), Value::Object(b)) => for (k, v) in b { match a.get_mut(k) { Some(have) => under(have, v), None => { a.insert(k.clone(), v.clone()); } } },
        (Value::Array(a), Value::Array(b)) if named(a) && named(b) => for v in b {
            let key = v.as_object().and_then(|o| o.keys().next()).expect("it has one");
            match a.iter_mut().find(|x| x.get(key).is_some()) { Some(have) => under(have, v), None => a.push(v.clone()) }
        },
        (Value::Array(a), Value::Array(b)) => { let mut all = b.clone(); for v in std::mem::take(a) { if !all.contains(&v) { all.push(v) } } *a = all }
        _ => {}
    }
}

/// Settings as they're shown: in objects, and every one of them a text.
pub fn nested(flat: &Value) -> Value {
    let mut s = json!({});
    for (k, v) in flat.as_object().into_iter().flatten().filter(|(_, v)| !v.is_null()) {
        let (mut at, mut names) = (&mut s, k.split('.').peekable());
        while let Some(n) = names.next() { if names.peek().is_some() { if !at[n].is_object() { at[n] = json!({}) } at = &mut at[n] } else { at[n] = texts(v) } }
    }
    json!({"index": s})
}
/// The same with `flat_settings`.
pub fn flat(flat: &Value) -> Value {
    fn put(name: String, v: &Value, out: &mut BTreeMap<String, Value>) { match v { Value::Object(o) => for (k, v) in o { put(format!("{name}.{k}"), v, out) }, Value::Null => {} v => { out.insert(name, texts(v)); } } }
    let mut out = BTreeMap::new();
    put("index".into(), flat, &mut out);
    json!(out)
}

struct Kind { url: &'static str, one: &'static str, all: &'static str, says: &'static str }
const INDEX: Kind = Kind { url: "_index_template", one: "index_template", all: "index_templates", says: "index template" };
const COMPONENT: Kind = Kind { url: "_component_template", one: "component_template", all: "component_templates", says: "component template" };

impl Engine {
    pub(super) fn template(&self, m: &str, parts: &[&str], r: &Request, p: &Params, path: &str) -> Res<Response> {
        r.who.everything("use templates")?;
        let kind = if parts[0] == INDEX.url { INDEX } else { COMPONENT };
        let index = kind.url == INDEX.url;
        let missing = |what: String| EsError::new(404, "resource_not_found_exception", what);
        match (m, &parts[1..]) {
            ("GET" | "HEAD", rest) if rest.len() < 2 => {
                p.check(path, &["flat_settings", "local", "include_defaults"])?;
                if p.flag("include_defaults")? { return Err(EsError::unsupported("[include_defaults]")) }
                let all = self.templates.read().unwrap();
                let name = rest.first().copied().unwrap_or("*");
                if index && name.contains(',') { return Err(EsError::bad("template name may not contain ','")) }
                let shape = if p.flag("flat_settings")? { flat } else { nested };
                let found: Vec<Value> = if index { &all.indexes } else { &all.components }.iter().filter(|(n, _)| glob(name, n)).map(|(n, t)| {
                    let mut t = t.clone();
                    if let Some(s) = t["template"].get("settings") { let s = shape(s); t["template"]["settings"] = s }
                    json!({"name": n, kind.one: t})
                }).collect();
                if found.is_empty() && !name.contains('*') { return Err(missing(format!("{} matching [{name}] not found", kind.says))) }
                Response::with(if found.is_empty() && !rest.is_empty() { 404 } else { 200 }, json!({kind.all: found}))
            }
            ("PUT" | "POST", ["_simulate_index", name]) if index => {
                p.check(path, &["include_defaults", "cause"])?;
                if !r.body.is_empty() { return Err(EsError::unsupported("a body in [_simulate_index]")) }
                check_index_name(name)?;
                let all = self.templates.read().unwrap();
                let found = all.matching(name);
                let Some((_, t)) = found.first() else { return Response::ok(json!({})) };
                Response::ok(simulated(all.composed(t, &json!({}))?, &found[1..])?)
            }
            ("PUT" | "POST", ["_simulate", rest @ ..]) if index && rest.len() < 2 => {
                p.check(path, &["include_defaults", "cause", "create"])?;
                let all = self.templates.read().unwrap();
                let given = if r.body.is_empty() { None } else { Some(self.checked(&INDEX, &all, rest.first().copied().unwrap_or(""), &json_body(&r.body)?)?) };
                let t = match (&given, rest) {
                    (Some(t), _) => t,
                    (None, [name]) => all.indexes.get(*name).ok_or_else(|| EsError::bad(format!("unable to simulate template [{name}] that does not exist")))?,
                    _ => return Err(EsError::parse("request body is required")),
                };
                let others: Vec<_> = all.indexes.iter().filter(|(n, o)| rest.first() != Some(&n.as_str()) && texts_of(&t["index_patterns"]).any(|a| texts_of(&o["index_patterns"]).any(|b| overlap(a, b)))).collect();
                Response::ok(simulated(all.composed(t, &json!({}))?, &others)?)
            }
            ("PUT" | "POST", [name]) => {
                p.check(path, &["create", "cause"])?;
                let body = need_body(&r.body)?;
                check_template_name(name)?;
                let _one_at_a_time = self.creating.lock().unwrap();
                let now = chrono::Utc::now().timestamp_millis();
                let mut all = self.templates.read().unwrap().clone();
                let before = if index { all.indexes.get(*name) } else { all.components.get(*name) }.cloned();
                if before.is_some() && p.flag("create")? { return Err(EsError::bad(format!("{} [{name}] already exists", kind.says))) }
                let mut t = self.checked(&kind, &all, name, &body)?;
                (t["created_date_millis"], t["modified_date_millis"]) = (before.as_ref().map_or(json!(now), |b| b["created_date_millis"].clone()), json!(now));
                if index { all.indexes.insert(name.to_string(), t); } else {
                    all.components.insert(name.to_string(), t);
                    for (user, t) in all.indexes.iter().filter(|(_, t)| texts_of(&t["composed_of"]).any(|c| c == *name)) {
                        self.usable(&all, t).map_err(|e| if ours(&e) { e } else { EsError::bad(format!("updating component template [{name}] results in invalid composable template [{user}] after templates are merged: {}", e.reason)) })?;
                    }
                }
                all.save(&self.root)?;
                *self.templates.write().unwrap() = all;
                Response::ok(json!({"acknowledged": true}))
            }
            ("DELETE", [names]) => {
                p.check(path, &[])?;
                let _one_at_a_time = self.creating.lock().unwrap();
                let mut all = self.templates.read().unwrap().clone();
                let mut gone: Vec<String> = vec![];
                let mut lost: Vec<&str> = vec![];
                for n in names.split(',') {
                    let found: Vec<String> = if index { &all.indexes } else { &all.components }.keys().filter(|t| glob(n, t)).cloned().collect();
                    if found.is_empty() && n != "*" { lost.push(n) }
                    gone.extend(found);
                }
                if !lost.is_empty() { return Err(if index { EsError::new(404, "index_template_missing_exception", format!("index_template{} [{}] missing", if lost.len() == 1 { "" } else { "s" }, lost.join(","))) } else { missing(lost.join(",")) }) }
                if !index {
                    let used = |c: &str| all.indexes.iter().filter(|(_, t)| texts_of(&t["composed_of"]).any(|x| x == c) && !texts_of(&t["ignore_missing_component_templates"]).any(|x| x == c)).map(|(n, _)| n.clone()).collect::<Vec<_>>();
                    let (mut kept, mut users): (Vec<&str>, Vec<String>) = gone.iter().map(|c| (c.as_str(), used(c))).filter(|(_, u)| !u.is_empty()).fold((vec![], vec![]), |(mut k, mut all), (c, u)| { k.push(c); all.extend(u); (k, all) });
                    if !kept.is_empty() { (kept.sort(), users.sort()); users.dedup(); return Err(EsError::bad(format!("component templates [{}] cannot be removed as they are still in use by index templates [{}]", kept.join(", "), users.join(", ")))) }
                }
                for n in gone { if index { all.indexes.remove(&n); } else { all.components.remove(&n); } }
                all.save(&self.root)?;
                *self.templates.write().unwrap() = all;
                Response::ok(json!({"acknowledged": true}))
            }
            _ => Err(EsError::unsupported(format!("{m} {path}"))),
        }
    }

    /// `_template`: the templates that Elasticsearch had before.
    pub(super) fn old_template(&self, m: &str, name: Option<&str>, r: &Request, p: &Params, path: &str) -> Res<Response> {
        r.who.everything("use templates")?;
        match (m, name) {
            ("GET" | "HEAD", _) => {
                p.check(path, &["flat_settings", "local"])?;
                let shape = if p.flag("flat_settings")? { flat } else { nested };
                let all = self.templates.read().unwrap();
                let found: Map<String, Value> = all.old.iter().filter(|(n, _)| name.is_none_or(|l| l.split(',').any(|p| glob(p, n)))).map(|(n, t)| { let mut t = t.clone(); t["settings"] = shape(&t["settings"]); (n.clone(), t) }).collect();
                Response::with(if found.is_empty() && name.is_some() { 404 } else { 200 }, json!(found))
            }
            ("PUT" | "POST", Some(name)) => {
                p.check(path, &["create", "order", "cause"])?;
                let body = need_body(&r.body)?;
                let o = body.as_object().ok_or_else(|| EsError::parse("the template must be a JSON object"))?;
                if let Some(k) = o.keys().find(|k| !["index_patterns", "order", "version", "settings", "mappings", "aliases"].contains(&k.as_str())) { return Err(EsError::parse(format!("unknown key [{k}] in the template "))) }
                let patterns = match o.get("index_patterns") { Some(Value::String(s)) => vec![json!(s)], Some(Value::Array(a)) if a.iter().all(Value::is_string) => a.clone(), None | Some(Value::Null) => vec![], Some(_) => return Err(EsError::bad("Malformed [index_patterns] value, should be a string or a list of strings")) };
                if patterns.is_empty() { return Err(EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: index patterns are missing;")) }
                check_template_name(name)?;
                for p in patterns.iter().filter_map(Value::as_str) {
                    let wrong = if p.contains(' ') { "must not contain a space" } else if p.contains(',') { "must not contain a ','" } else if p.contains('#') { "must not contain a '#'" } else if p.starts_with('_') { "must not start with '_'" } else if p.chars().any(|c| "\"\\<|>/?".contains(c)) { "must not contain the following characters ['\\','/','\"','<','>','|',' ',',','?']" } else { continue };
                    return Err(EsError::new(400, "invalid_index_template_exception", format!("index_template [{name}] invalid, cause [index_patterns [{p}] {wrong}]")))
                }
                let number = |k: &str| o.get(k).filter(|v| !v.is_null()).map(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()).ok_or_else(|| EsError::bad(format!("Malformed [{k}] value, should be an integer")))).transpose();
                let mut t = json!({"order": p.get("order").and_then(|o| o.parse().ok()).map_or_else(|| number("order"), |n| Ok(Some(n)))?.unwrap_or(0)});
                if let Some(v) = number("version")? { t["version"] = json!(v) }
                let all_aliases = aliases(o.get("aliases"))?;
                if let Some(a) = all_aliases.keys().find(|a| a.contains(['{', '}'])) { return Err(EsError::unsupported(format!("[{{index}}] in the name of an alias in a template ([{a}])"))) }
                t["index_patterns"] = json!(patterns);
                t["settings"] = crate::mapping::normalise_settings(o.get("settings"))?;
                t["mappings"] = o.get("mappings").filter(|m| !m.is_null()).cloned().unwrap_or(json!({}));
                if !t["mappings"].is_object() { return Err(EsError::parse("[mappings] must be an object")) }
                t["aliases"] = all_aliases.iter().map(|(n, a)| (n.clone(), a.show())).collect::<Map<_, _>>().into();
                Mapping::create(Some(&t["mappings"]), Some(&t["settings"]))?;
                let _one_at_a_time = self.creating.lock().unwrap();
                let mut all = self.templates.read().unwrap().clone();
                if all.old.contains_key(name) && p.flag("create")? { return Err(EsError::bad(format!("index_template [{name}] already exists"))) }
                all.old.insert(name.into(), t);
                all.save(&self.root)?;
                *self.templates.write().unwrap() = all;
                Response::ok(json!({"acknowledged": true}))
            }
            ("DELETE", Some(name)) => {
                p.check(path, &[])?;
                let _one_at_a_time = self.creating.lock().unwrap();
                let mut all = self.templates.read().unwrap().clone();
                let before = all.old.len();
                all.old.retain(|n, _| !glob(name, n));
                if all.old.len() == before && name != "*" { return Err(EsError::new(404, "index_template_missing_exception", format!("index_template [{name}] missing"))) }
                all.save(&self.root)?;
                *self.templates.write().unwrap() = all;
                Response::ok(json!({"acknowledged": true}))
            }
            _ => Err(EsError::unsupported(format!("{m} {path}"))),
        }
    }
    pub(super) fn cat_templates(&self, who: &Access, name: Option<&str>, p: &Params, path: &str) -> Res<Response> {
        use super::cluster::{Cell, Column, Table};
        const COLUMNS: [Column; 5] = [Column("name", "n", "template name", false, false), Column("index_patterns", "t", "template index patterns", false, false), Column("order", "o,p", "template application order/priority number", false, false), Column("version", "v", "version", false, false), Column("composed_of", "c", "component templates comprising index template", false, false)];
        who.everything("use templates")?;
        if name.is_some_and(|n| n.contains(',')) { return Err(EsError::bad("template name may not contain ','")) }
        let all = self.templates.read().unwrap();
        let list = |v: &Value| Cell::Text(format!("[{}]", texts_of(v).collect::<Vec<_>>().join(", ")));
        let number = |v: &Value| v.as_i64().map_or(Cell::None, Cell::Number);
        let row = |n: &String, t: &Value, order: &str, parts: Cell| vec![n.clone().into(), list(&t["index_patterns"]), Cell::Number(t[order].as_i64().unwrap_or(0)), number(&t["version"]), parts];
        let wanted = |n: &str| name.is_none_or(|p| glob(p, n));
        let rows = all.old.iter().filter(|(n, _)| wanted(n)).map(|(n, t)| row(n, t, "order", "".into())).chain(all.indexes.iter().filter(|(n, _)| wanted(n)).map(|(n, t)| row(n, t, "priority", list(&t["composed_of"])))).collect();
        Table { columns: &COLUMNS, rows }.answer(p, path, &[])
    }

    /// A template as it's kept, if indexes could be created with it.
    fn checked(&self, kind: &Kind, all: &Templates, name: &str, body: &Value) -> Res<Value> {
        let index = kind.url == INDEX.url;
        let unknown = |k: &str, what: &str| Err(EsError::parse(format!("[{what}] unknown field [{k}]")));
        let o = body.as_object().ok_or_else(|| EsError::parse("the template must be a JSON object"))?;
        let known: &[&str] = if index { &["index_patterns", "template", "composed_of", "priority", "version", "_meta", "allow_auto_create", "ignore_missing_component_templates", "deprecated"] } else { &["template", "version", "_meta", "deprecated"] };
        for k in o.keys() { if k == "data_stream" { return Err(EsError::unsupported("[data_stream] in an index template")) } if !known.contains(&k.as_str()) { return unknown(k, kind.one) } }
        let mut t = Map::new();
        let list = |k: &str| match o.get(k) { None | Some(Value::Null) => Ok(None), Some(Value::String(s)) => Ok(Some(vec![json!(s)])), Some(Value::Array(a)) if a.iter().all(Value::is_string) => Ok(Some(a.clone())), _ => Err(EsError::parse(format!("[{}] failed to parse field [{k}]: it must be a list of names", kind.one))) };
        if index {
            let patterns = list("index_patterns")?.ok_or_else(|| EsError::bad("Required [index_patterns]"))?;
            if patterns.is_empty() { return Err(EsError::bad("There must be at least one pattern, zero given")) }
            for p in patterns.iter().filter_map(Value::as_str) {
                let wrong = if p.is_empty() { "must not be empty" } else if p.starts_with('_') { "must not start with '_'" } else if p.chars().any(|c| " \"\\<|,>/?#:".contains(c)) { "must not contain a space or any of \"\\<|,>/?#:" } else { continue };
                return Err(EsError::new(400, "invalid_index_template_exception", format!("index_template [{name}] invalid, cause [index_pattern [{p}] {wrong}]")))
            }
            t.insert("index_patterns".into(), json!(patterns));
        }
        let template = match o.get("template") { None | Some(Value::Null) => None, Some(v) => Some(v.as_object().ok_or_else(|| EsError::parse("[template] must be an object"))?) };
        if !index && template.is_none() { return Err(EsError::bad("Required [template]")) }
        if let Some(template) = template {
            let mut kept = Map::new();
            for (k, v) in template {
                match k.as_str() {
                    "settings" => { let s = crate::mapping::normalise_settings(Some(v))?; if s.as_object().is_some_and(|s| !s.is_empty()) { kept.insert(k.clone(), s); } }
                    "mappings" if v.is_null() => {}
                    "mappings" => { if !v.is_object() { return Err(EsError::parse("[mappings] must be an object")) } kept.insert(k.clone(), v.clone()); }
                    "aliases" => {
                        let all = aliases(Some(v))?;
                        if let Some(a) = all.keys().find(|a| a.contains(['{', '}'])) { return Err(EsError::unsupported(format!("[{{index}}] in the name of an alias in a template ([{a}])"))) }
                        kept.insert(k.clone(), all.iter().map(|(n, a)| (n.clone(), a.show())).collect::<Map<_, _>>().into());
                    }
                    "lifecycle" | "data_stream_options" => return Err(EsError::unsupported(format!("[{k}] in a template"))),
                    _ => return unknown(k, "template"),
                }
            }
            t.insert("template".into(), Value::Object(kept));
        }
        if index {
            let (parts, optional) = (list("composed_of")?.unwrap_or_default(), list("ignore_missing_component_templates")?);
            let lost: Vec<&str> = parts.iter().filter(|c| !optional.iter().flatten().any(|o| o == *c)).filter_map(Value::as_str).filter(|c| !all.components.contains_key(*c)).collect();
            if !lost.is_empty() { return Err(EsError::new(400, "invalid_index_template_exception", format!("index_template [{name}] invalid, cause [index template [{name}] specifies component templates [{}] that do not exist]", lost.join(", ")))) }
            t.insert("composed_of".into(), json!(parts));
            if let Some(l) = optional { t.insert("ignore_missing_component_templates".into(), json!(l)); }
        }
        for k in ["priority", "version"] { if let Some(v) = o.get(k).filter(|v| !v.is_null()) { let n = v.as_i64().or_else(|| v.as_str()?.parse().ok()).ok_or_else(|| EsError::parse(format!("[{}] failed to parse field [{k}]: it must be a whole number", kind.one)))?; if k == "priority" && n < 0 { return invalid(&["index template priority must be >= 0".into()]).map(|()| Value::Null) } t.insert(k.into(), json!(n)); } }
        if let Some(v) = o.get("_meta").filter(|v| !v.is_null()) { if !v.is_object() { return Err(EsError::parse("[_meta] must be an object")) } t.insert("_meta".into(), v.clone()); }
        for k in ["allow_auto_create", "deprecated"] { if let Some(v) = o.get(k).filter(|v| !v.is_null()) { if !v.is_boolean() { return Err(EsError::parse(format!("[{k}] must be true or false"))) } t.insert(k.into(), v.clone()); } }
        let t = Value::Object(t);
        if index {
            // Two with the same priority must never both fit an index.
            let clash: Vec<(&String, String)> = all.indexes.iter().filter(|(n, o)| *n != name && priority(o) == priority(&t) && texts_of(&t["index_patterns"]).any(|a| texts_of(&o["index_patterns"]).any(|b| overlap(a, b)))).map(|(n, o)| (n, texts_of(&o["index_patterns"]).collect::<Vec<_>>().join(", "))).collect();
            if !clash.is_empty() {
                let (names, all) = (clash.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(","), clash.iter().map(|(n, p)| format!("{n} => [{p}]")).collect::<Vec<_>>().join(","));
                return Err(EsError::bad(format!("index template [{name}] has index patterns [{}] matching patterns from existing templates [{names}] with patterns ({all}) that have the same priority [{}], multiple index templates may not match during index creation, please use a different priority", texts_of(&t["index_patterns"]).collect::<Vec<_>>().join(", "), priority(&t))))
            }
            self.usable(all, &t).map_err(|e| if ours(&e) { e } else { EsError::bad(format!("composable template [{name}] template after composition is invalid: {}", e.reason)) })?;
        } else {
            // By itself, but a component can count on what others have.
            crate::mapping::put_over(&mut json!({}), &t["template"]["mappings"])?;
        }
        Ok(t)
    }
    fn usable(&self, all: &Templates, t: &Value) -> Res<()> {
        let made = all.composed(t, &json!({}))?;
        let mapping = Mapping::create(Some(&made.mappings), Some(&made.settings))?;
        if made.aliases.values().all(|a| !a.filters()) { return Ok(()) }
        Index::try_out(&self.root, "template", &mapping, &|ix| made.aliases.iter().try_for_each(|(n, a)| a.check(n, ix)))
    }
}

/// Something that Speir doesn't have, which should be said as it is.
fn ours(e: &EsError) -> bool { e.kind == "unsupported_operation_exception" || e.reason.contains("Speir") }
fn check_template_name(n: &str) -> Res<()> {
    let why = if n.contains([' ', ',', '#', '*']) { "must not contain a space, ',', '#' or '*'" } else if n.starts_with('_') { "must not start with '_'" } else { return Ok(()) };
    Err(EsError::new(400, "invalid_index_template_exception", format!("index_template [{n}] invalid, cause [name {why}]")))
}
fn simulated(made: Made, others: &[(&String, &Value)]) -> Res<Value> {
    let mapping = Mapping::create(Some(&made.mappings), Some(&made.settings))?;
    let mut t = json!({"settings": nested(&mapping.settings)});
    if mapping.json.as_object().is_some_and(|o| !o.is_empty()) { t["mappings"] = mapping.json.clone() }
    t["aliases"] = made.aliases.iter().map(|(n, a)| (n.clone(), a.show())).collect::<Map<_, _>>().into();
    Ok(json!({"template": t, "overlapping": others.iter().map(|(n, t)| json!({"name": n, "index_patterns": t["index_patterns"]})).collect::<Vec<_>>()}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn patterns() {
        for (a, b, yes) in [("a", "a", true), ("a", "b", false), ("a*", "ab", true), ("a*", "b*", false), ("*a", "b*", true), ("a*c", "ab*", true), ("a*c", "a*d", false), ("*", "", true), ("logs-*", "logs-a-*", true), ("logs-a-*", "logs-b-*", false), ("*-x-*", "a-*-b", true), ("**", "a", true)] {
            assert_eq!((overlap(a, b), overlap(b, a)), (yes, yes), "{a} {b}");
        }
    }
}
