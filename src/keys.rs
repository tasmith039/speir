//! API keys: who may do what, and which records they may see. The same requests as Elasticsearch's `_security/api_key`.
//!
//! A key's `query` is added to every search, count and read it makes, so a record it doesn't match might as well not
//! exist. A key like that can't write: it would find out about hidden records by overwriting them.
use crate::error::{EsError, Res};
use crate::index::write_atomically;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Need { Read = 1, Write = 2, Create = 4, Metadata = 8, Manage = 16, Monitor = 32 }

/// The privileges Speir has, with what each allows.
const PRIVILEGES: [(&str, u8); 7] = [("read", 1), ("write", 2), ("create_index", 4), ("view_index_metadata", 8), ("monitor", 32), ("manage", 4 | 8 | 16 | 32), ("all", 63)];

struct Grant { names: Vec<String>, can: u8, query: Option<Value> }
impl Grant {
    fn covers(&self, index: &str) -> bool { self.names.iter().any(|n| matches(n, index)) }
}

/// `logs-*` covers every name that starts with `logs-`.
fn matches(pattern: &str, name: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == name,
        Some((start, rest)) => name.strip_prefix(start).is_some_and(|left| (0..=left.len()).filter(|i| left.is_char_boundary(*i)).any(|i| matches(rest, &left[i..]))),
    }
}

pub struct Key {
    pub id: String,
    pub name: String,
    hash: String,
    created: i64,
    expires: Option<i64>,
    /// As they were sent. Empty means the key may do everything.
    roles: Value,
    metadata: Value,
    grants: Vec<Grant>,
}

/// Who is asking.
#[derive(Clone)]
pub enum Access { Full, Key(Arc<Key>) }

impl Access {
    /// The key they use, if it isn't the password.
    pub fn key(&self) -> Option<&str> { match self { Access::Full => None, Access::Key(k) => Some(&k.id) } }
    /// Whether something that was started with this key, or with the password, is theirs. The password may do everything.
    pub fn owns(&self, key: &Option<String>) -> bool { match self { Access::Full => true, Access::Key(k) => Some(&k.id) == key.as_ref() } }
    /// Whether they may do this to an index, and the query that says which records they see, if not all of them.
    pub fn to(&self, index: &str, need: Need) -> Res<Option<Value>> {
        let Access::Key(k) = self else { return Ok(None) };
        if k.unlimited() { return Ok(None) }
        let no = |why: &str| Err(EsError::new(403, "security_exception", format!("API key [{}] can't {why} [{index}]", k.name)));
        let grants: Vec<&Grant> = k.grants.iter().filter(|g| g.covers(index)).collect();
        if !grants.iter().any(|g| g.can & need as u8 != 0) {
            return no(match need { Need::Read => "read", Need::Write => "write to", Need::Create => "create", Need::Metadata => "see the fields of", Need::Manage => "change", Need::Monitor => "see the size of" });
        }
        if need != Need::Read {
            // The names of the fields say nothing about the records.
            return if need != Need::Metadata && grants.iter().any(|g| g.query.is_some()) { no("do more than read: it only sees some of the records in") } else { Ok(None) };
        }
        let mut queries = vec![];
        for g in grants.iter().filter(|g| g.can & Need::Read as u8 != 0) { match &g.query { None => return Ok(None), Some(q) => queries.push(q.clone()) } }
        Ok(Some(if queries.len() == 1 { queries.remove(0) } else { json!({"bool": {"should": queries, "minimum_should_match": 1}}) }))
    }
    /// For what isn't about one index: only without a key, or with one that may do everything.
    pub fn everything(&self, what: &str) -> Res<()> {
        match self { Access::Key(k) if !k.unlimited() => Err(EsError::new(403, "security_exception", format!("API key [{}] can't {what}", k.name))), _ => Ok(()) }
    }
}

impl Key {
    fn unlimited(&self) -> bool { self.grants.is_empty() }
    fn expired(&self) -> bool { self.expires.is_some_and(|e| e <= now()) }
    fn new(v: &Value) -> Res<Self> {
        let text = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        let grants = parse_roles(&v["roles"])?;
        Ok(Key { id: text("id"), name: text("name"), hash: text("hash"), created: v["created"].as_i64().unwrap_or(0), expires: v["expires"].as_i64(), roles: v["roles"].clone(), metadata: v["metadata"].clone(), grants })
    }
    fn save(&self) -> Value { json!({"id": self.id, "name": self.name, "hash": self.hash, "created": self.created, "expires": self.expires, "roles": self.roles, "metadata": self.metadata}) }
    fn show(&self) -> Value {
        let mut v = json!({"id": self.id, "name": self.name, "type": "rest", "creation": self.created, "invalidated": false, "username": "elastic", "realm": "reserved", "metadata": self.metadata, "role_descriptors": self.roles});
        if let Some(e) = self.expires { v["expiration"] = json!(e) }
        v
    }
}

fn now() -> i64 { chrono::Utc::now().timestamp_millis() }
fn hash(secret: &str) -> String { Sha256::digest(secret.as_bytes()).iter().map(|b| format!("{b:02x}")).collect() }
pub fn random(bytes: usize) -> Res<String> {
    use base64::Engine as _;
    let mut b = vec![0; bytes];
    getrandom::fill(&mut b).map_err(EsError::internal)?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b))
}
fn only(o: &Map<String, Value>, allowed: &[&str], place: &str) -> Res<()> {
    match o.keys().find(|k| !allowed.contains(&k.as_str())) { Some(k) => Err(EsError::unsupported(format!("[{k}] in {place}"))), None => Ok(()) }
}
fn object<'a>(v: &'a Value, what: &str) -> Res<&'a Map<String, Value>> { v.as_object().ok_or_else(|| EsError::parse(format!("{what} must be an object"))) }
fn strings(v: &Value, what: &str) -> Res<Vec<String>> {
    let bad = || EsError::parse(format!("{what} must be a string or a list of strings"));
    match v {
        Value::String(s) => Ok(vec![s.clone()]),
        Value::Array(a) if !a.is_empty() => a.iter().map(|s| s.as_str().map(str::to_string).ok_or_else(bad)).collect(),
        _ => Err(bad()),
    }
}

fn parse_roles(roles: &Value) -> Res<Vec<Grant>> {
    let mut grants = vec![];
    if roles.is_null() { return Ok(grants) }
    let roles = object(roles, "[role_descriptors]")?;
    for (name, role) in roles {
        let place = format!("role [{name}]");
        let role = object(role, &place)?;
        only(role, &["cluster", "indices", "index"], &place)?;
        if role.contains_key("indices") && role.contains_key("index") { return Err(EsError::parse(format!("{place} has both [indices] and [index]"))) }
        for c in role.get("cluster").map(|v| v.as_array().ok_or_else(|| EsError::parse(format!("[cluster] in {place} must be a list")))).transpose()?.into_iter().flatten() { if c != "monitor" { return Err(EsError::unsupported(format!("cluster privilege {c} in {place}; only monitor"))) } }
        for g in role.get("indices").or(role.get("index")).map(|v| v.as_array().ok_or_else(|| EsError::parse(format!("[indices] in {place} must be a list")))).transpose()?.into_iter().flatten() {
            let g = object(g, &format!("[indices] in {place}"))?;
            only(g, &["names", "privileges", "query"], &place)?;
            let names = strings(g.get("names").unwrap_or(&Value::Null), &format!("[names] in {place}"))?;
            let mut can = 0;
            for p in strings(g.get("privileges").unwrap_or(&Value::Null), &format!("[privileges] in {place}"))? {
                can |= PRIVILEGES.iter().find(|(n, _)| *n == p).ok_or_else(|| EsError::unsupported(format!("privilege [{p}]; it has {}", PRIVILEGES.map(|(n, _)| n).join(", "))))?.1;
            }
            // Elasticsearch also takes the query as a string with JSON in it.
            let query = match g.get("query") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(serde_json::from_str(s).map_err(|e| EsError::parse(format!("[query] in {place} isn't valid JSON: {e}")))?),
                Some(q) => Some(q.clone()),
            };
            if let Some(q) = &query {
                if object(q, &format!("[query] in {place}"))?.contains_key("template") { return Err(EsError::unsupported(format!("a [template] as the query of {place}; put the values in the query"))) }
                if can & !(Need::Read as u8 | Need::Metadata as u8) != 0 { return Err(EsError::unsupported(format!("[query] in {place} together with more than the read and view_index_metadata privileges; make one key to read some of the records and another one to write"))) }
            }
            grants.push(Grant { names, can, query });
        }
    }
    // A role without indexes allows nothing, and must not look like a key without limits.
    if grants.is_empty() && !roles.is_empty() { grants.push(Grant { names: vec![], can: 0, query: None }) }
    Ok(grants)
}

fn duration(s: &str) -> Res<i64> {
    let bad = || EsError::parse(format!("failed to parse [expiration] with value [{s}]: use a number and d, h, m, s or ms"));
    let split = s.find(|c: char| !c.is_ascii_digit()).ok_or_else(bad)?;
    let unit = match &s[split..] { "d" => 86_400_000, "h" => 3_600_000, "m" => 60_000, "s" => 1000, "ms" => 1, _ => return Err(bad()) };
    s[..split].parse::<i64>().ok().and_then(|n| n.checked_mul(unit)).filter(|n| *n > 0 && *n < i64::MAX / 4).ok_or_else(bad)
}

/// All the keys, kept in `_keys.json` with only a hash of each secret.
pub struct Keys { path: PathBuf, all: RwLock<Vec<Arc<Key>>>, writing: Mutex<()> }

impl Keys {
    pub fn open(path: PathBuf) -> Res<Self> {
        let saved: Value = if path.exists() { serde_json::from_slice(&std::fs::read(&path)?).map_err(EsError::internal)? } else { json!({}) };
        let all = saved["keys"].as_array().into_iter().flatten().map(|k| Key::new(k).map(Arc::new)).collect::<Res<_>>()?;
        Ok(Keys { path, all: RwLock::new(all), writing: Mutex::new(()) })
    }
    pub fn is_empty(&self) -> bool { self.all.read().unwrap().is_empty() }

    fn replace(&self, keys: Vec<Arc<Key>>) -> Res<()> {
        write_atomically(&self.path, &serde_json::to_vec(&json!({"format": 1, "keys": keys.iter().map(|k| k.save()).collect::<Vec<_>>()})).map_err(EsError::internal)?)?;
        *self.all.write().unwrap() = keys;
        Ok(())
    }

    /// Who an `Authorization: ApiKey …` header is from.
    pub fn check(&self, encoded: &str) -> Option<Access> {
        use base64::Engine as _;
        let decoded = String::from_utf8(base64::engine::general_purpose::STANDARD.decode(encoded.trim()).ok()?).ok()?;
        let (id, secret) = decoded.split_once(':')?;
        let given = hash(secret);
        let key = self.all.read().unwrap().iter().find(|k| k.id == id).cloned()?;
        // The lengths differ if someone edited the file and lost the hash.
        let same = given.len() == key.hash.len() && given.bytes().zip(key.hash.bytes()).fold(0, |a, (x, y)| a | (x ^ y)) == 0;
        (same && !key.expired()).then_some(Access::Key(key))
    }

    pub fn create(&self, body: &Value, check: impl Fn(&str, &Value) -> Res<()>, indexes: &[String]) -> Res<Value> {
        let o = object(body, "the API key")?;
        only(o, &["name", "expiration", "role_descriptors", "metadata"], "an API key")?;
        let name = o.get("name").and_then(Value::as_str).filter(|n| !n.is_empty() && n.len() <= 256).ok_or_else(|| EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: api key name is required;"))?;
        let expires = o.get("expiration").filter(|e| !e.is_null()).map(|e| duration(e.as_str().unwrap_or_default())).transpose()?.map(|d| now() + d);
        let (id, secret) = (random(15)?, random(16)?);
        let roles = o.get("role_descriptors").cloned().unwrap_or(json!({}));
        let key = Key::new(&json!({"id": id, "name": name, "hash": hash(&secret), "created": now(), "expires": expires, "roles": roles, "metadata": o.get("metadata").cloned().unwrap_or(json!({}))}))?;
        // Better to hear about a mistake in the query now than from whoever gets the key.
        for g in &key.grants { if let Some(q) = &g.query { for i in indexes.iter().filter(|i| g.covers(i)) { check(i, q)? } } }
        let _one_at_a_time = self.writing.lock().unwrap();
        let mut keys: Vec<Arc<Key>> = self.all.read().unwrap().iter().filter(|k| !k.expired()).cloned().collect();
        keys.push(Arc::new(key));
        self.replace(keys)?;
        use base64::Engine as _;
        let mut made = json!({"id": id, "name": name});
        if let Some(e) = expires { made["expiration"] = json!(e) }
        made["encoded"] = json!(base64::engine::general_purpose::STANDARD.encode(format!("{id}:{secret}")));
        made["api_key"] = json!(secret);
        Ok(made)
    }

    pub fn list(&self, id: Option<&str>, name: Option<&str>) -> Res<Value> {
        let found: Vec<Value> = self.all.read().unwrap().iter().filter(|k| !k.expired() && id.is_none_or(|i| i == k.id) && name.is_none_or(|n| matches(n, &k.name))).map(|k| k.show()).collect();
        if found.is_empty() && let Some(id) = id { return Err(EsError::new(404, "resource_not_found_exception", format!("api key with id [{id}] not found"))) }
        Ok(json!({"api_keys": found}))
    }

    pub fn delete(&self, body: &Value) -> Res<Value> {
        let o = object(body, "the request")?;
        only(o, &["ids", "id", "name"], "deleting API keys")?;
        let ids = match (o.get("ids"), o.get("id")) { (Some(v), None) | (None, Some(v)) => strings(v, "[ids]")?, _ => vec![] };
        let name = o.get("name").map(|n| n.as_str().ok_or_else(|| EsError::parse("[name] must be a string"))).transpose()?;
        if ids.is_empty() == name.is_none() { return Err(EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: say which API keys, with either [ids] or [name];")) }
        let _one_at_a_time = self.writing.lock().unwrap();
        let (gone, kept): (Vec<_>, Vec<_>) = self.all.read().unwrap().iter().cloned().partition(|k| ids.contains(&k.id) || name == Some(&k.name));
        if gone.is_empty() && !ids.is_empty() { return Err(EsError::new(404, "resource_not_found_exception", format!("api keys with ids [{}] not found", ids.join(", ")))) }
        if !gone.is_empty() { self.replace(kept)? }
        Ok(json!({"invalidated_api_keys": gone.iter().map(|k| &k.id).collect::<Vec<_>>(), "previously_invalidated_api_keys": [], "error_count": 0}))
    }
}

pub fn who(access: &Access) -> Value {
    let mut v = json!({"username": "elastic", "roles": ["superuser"], "full_name": null, "email": null, "metadata": {}, "enabled": true, "authentication_realm": {"name": "reserved", "type": "reserved"}, "lookup_realm": {"name": "reserved", "type": "reserved"}, "authentication_type": "realm"});
    if let Access::Key(k) = access { (v["roles"], v["authentication_type"], v["api_key"]) = (json!([]), json!("api_key"), json!({"id": k.id, "name": k.name})) }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(roles: Value) -> Access { Access::Key(Arc::new(Key::new(&json!({"id": "1", "name": "k", "roles": roles})).unwrap())) }
    fn role(names: &str, privileges: &[&str], query: Option<Value>) -> Value {
        let mut r = json!({"names": [names], "privileges": privileges});
        if let Some(q) = query { r["query"] = q }
        r
    }

    #[test]
    fn names() {
        for (p, n, yes) in [("a", "a", true), ("a", "ab", false), ("a*", "ab", true), ("*", "", true), ("*-x", "a-x", true), ("a*c", "abd", false), ("a*b*c", "a1b2c", true), ("ü*", "üé", true)] { assert_eq!(matches(p, n), yes, "{p} {n}") }
    }

    #[test]
    fn grants() {
        let q = json!({"term": {"team": "a"}});
        let some = key(json!({"r": {"indices": [role("mail", &["read"], Some(q.clone()))]}}));
        assert_eq!(some.to("mail", Need::Read).unwrap(), Some(q.clone()));
        for need in [Need::Write, Need::Create, Need::Metadata, Need::Manage, Need::Monitor] { assert_eq!(some.to("mail", need).unwrap_err().status, 403) }
        assert_eq!(some.to("other", Need::Read).unwrap_err().status, 403);
        assert!(some.everything("x").is_err());
        let and_fields = key(json!({"r": {"indices": [role("mail", &["read", "view_index_metadata"], Some(q.clone()))]}}));
        assert!(and_fields.to("mail", Need::Metadata).unwrap().is_none() && and_fields.to("mail", Need::Read).unwrap().is_some() && and_fields.to("mail", Need::Write).is_err());
        // Any of several, unless one has no query.
        let two = json!([role("mail", &["read"], Some(q.clone())), role("m*", &["read"], Some(q.clone()))]);
        assert_eq!(key(json!({"r": {"indices": two}})).to("mail", Need::Read).unwrap().unwrap()["bool"]["minimum_should_match"], 1);
        // One role that writes and another that only sees some records: neither writing nor seeing more.
        let mixed = key(json!({"a": {"indices": [role("mail", &["read"], Some(q.clone()))]}, "b": {"indices": [role("*", &["write"], None)]}}));
        assert_eq!(mixed.to("mail", Need::Read).unwrap(), Some(q));
        assert!(mixed.to("mail", Need::Write).is_err() && mixed.to("other", Need::Write).is_ok() && mixed.to("other", Need::Read).is_err());
        // Nothing listed is everything, but an empty role is nothing.
        assert!(key(json!({})).to("x", Need::Manage).unwrap().is_none());
        assert!(key(json!({"r": {}})).to("x", Need::Read).is_err() && key(json!({"r": {}})).everything("x").is_err());
    }

    #[test]
    fn secrets() {
        use base64::Engine as _;
        let file = std::env::temp_dir().join(format!("speir-keys-{}.json", std::process::id()));
        let open = |hash: Value| { std::fs::write(&file, json!({"keys": [{"id": "a", "name": "k", "hash": hash}]}).to_string()).unwrap(); Keys::open(file.clone()).unwrap() };
        let is_let_in = |keys: &Keys, given: &str| keys.check(&base64::engine::general_purpose::STANDARD.encode(given)).is_some();
        let keys = open(json!(hash("right")));
        for (given, yes) in [("a:right", true), ("a:wrong", false), ("a:", false), ("b:right", false), ("right", false), ("", false)] { assert_eq!(is_let_in(&keys, given), yes, "{given}") }
        for lost in [json!(""), json!(null), json!(&hash("right")[..10])] { let keys = open(lost); assert!(!is_let_in(&keys, "a:right") && !is_let_in(&keys, "a:")) }
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn refused() {
        for bad in [json!({"r": {"indices": [role("m", &["read", "write"], Some(json!({"match_all": {}})))]}}), json!({"r": {"indices": [role("m", &["fly"], None)]}}), json!({"r": {"indices": [{"names": ["m"], "privileges": ["read"], "field_security": {}}]}}), json!({"r": {"indices": [role("m", &["read"], Some(json!({"template": {}})))]}}), json!({"r": {"cluster": ["all"]}}), json!({"r": {"cluster": "all"}}), json!({"r": {"indices": [{"names": [], "privileges": ["read"]}]}}), json!({"r": {"indices": [role("m", &["read"], Some(json!("{")))]}}), json!([1])] {
            assert!(parse_roles(&bad).is_err(), "{bad}");
        }
        for (s, ms) in [("1d", Some(86_400_000)), ("90m", Some(5_400_000)), ("5", None), ("", None), ("d", None), ("0s", None), ("-1d", None), ("99999999999999999d", None)] { assert_eq!(duration(s).ok(), ms, "{s}") }
    }
}
