//! Processors: programs of your own that turn what was sent into the record to save, such as an Outlook file into its
//! text and HTML. They run beside Speir and speak HTTP, so they can be written in anything, and one that crashes on a
//! damaged file takes nothing else with it. Requests use them as Elasticsearch's ingest pipelines: `?pipeline=outlook`.
//!
//! Speir posts `{"pipeline": "outlook", "docs": [{"_index", "_id", "_source"}, …]}` and expects
//! `{"docs": [{"_source": {…}} or {"error": {"reason": "…"}}, …]}` back, one for each, in the same order.
use crate::error::{EsError, Res};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Duration;

mod document;
pub mod fields;
mod patterns;
pub mod pipelines;
pub mod processors;
mod reader;
pub use document::{Document, METADATA};
pub use patterns::known;
pub use pipelines::{Env, Failure, Step, Trace};

/// Records and text in one request to a processor. A single larger record goes alone.
const MAX_DOCS: usize = 100;
const MAX_BYTES: usize = 16 << 20;
const MAX_ANSWER: u64 = 200 << 20;

pub struct Processors { urls: BTreeMap<String, String>, agent: ureq::Agent }

/// A record on its way in. `text` is its JSON, to know its size.
pub struct Incoming<'a> { pub index: &'a str, pub id: &'a str, pub source: &'a Value }

impl Processors {
    /// `outlook=http://outlook:8080/, pdf=http://localhost:8081/`
    pub fn parse(setting: &str, timeout: Duration) -> Result<Self, String> {
        let mut urls = BTreeMap::new();
        for one in setting.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let (name, url) = one.split_once('=').map(|(n, u)| (n.trim(), u.trim())).ok_or(format!("\"{one}\" should be name=http://…"))?;
            if name.is_empty() || name.starts_with('_') || !name.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)) { return Err(format!("\"{name}\" can't be the name of a processor: use letters, digits, - and _")) }
            if !url.starts_with("http://") { return Err(format!("the address of {name} must start with http://. Speir doesn't do https, so keep the processor on the same machine or network")) }
            if urls.insert(name.to_string(), url.to_string()).is_some() { return Err(format!("there are two processors called {name}")) }
        }
        let agent = ureq::Agent::config_builder().timeout_connect(Some(Duration::from_secs(5))).timeout_global(Some(timeout)).http_status_as_error(false).max_redirects(0).build().into();
        Ok(Processors { urls, agent })
    }
    pub fn is_empty(&self) -> bool { self.urls.is_empty() }
    pub fn names(&self) -> impl Iterator<Item = &str> { self.urls.keys().map(String::as_str) }
    pub fn check(&self, name: &str) -> Res<()> {
        if self.urls.contains_key(name) { return Ok(()) }
        Err(EsError::bad(format!("pipeline with id [{name}] does not exist. Pipelines are set with SPEIR_PROCESSORS when Speir starts")))
    }

    /// What to save for each record. Those a processor can't handle have an error and must not be saved.
    pub fn run(&self, name: &str, docs: &[Incoming]) -> Vec<Res<Value>> {
        if let Err(e) = self.check(name) { return docs.iter().map(|_| Err(e.clone())).collect() }
        let (mut out, mut batch, mut bytes) = (Vec::with_capacity(docs.len()), vec![], 0);
        for d in docs {
            let one = json!({"_index": d.index, "_id": d.id, "_source": d.source}).to_string();
            if !batch.is_empty() && (batch.len() == MAX_DOCS || bytes + one.len() > MAX_BYTES) { out.extend(self.send(name, &std::mem::take(&mut batch))); bytes = 0 }
            bytes += one.len();
            batch.push(one);
        }
        if !batch.is_empty() { out.extend(self.send(name, &batch)) }
        out
    }

    fn send(&self, name: &str, docs: &[String]) -> Vec<Res<Value>> {
        let failed = |why: String| EsError::new(502, "ingest_processor_exception", format!("processor [{name}] {why}"));
        let answer = (|| {
            let body = format!("{{\"pipeline\":{},\"docs\":[{}]}}", json!(name), docs.join(","));
            let mut r = self.agent.post(&self.urls[name]).header("content-type", "application/json").send(body.as_bytes()).map_err(|e| failed(format!("didn't answer: {e}")))?;
            let status = r.status().as_u16();
            let raw = r.body_mut().with_config().limit(MAX_ANSWER).read_to_vec().map_err(|e| failed(format!("didn't finish its answer: {e}")))?;
            if status != 200 { return Err(failed(format!("answered with status {status}: {}", String::from_utf8_lossy(&raw).chars().take(200).collect::<String>()))) }
            let answer: Value = serde_json::from_slice(&raw).map_err(|e| failed(format!("answered with something that isn't JSON: {e}")))?;
            match answer { Value::Object(mut o) => match o.remove("docs") { Some(Value::Array(a)) if a.len() == docs.len() => Ok(a), _ => Err(failed(format!("must answer with \"docs\", a list of {}", docs.len()))) }, _ => Err(failed("must answer with a JSON object".into())) }
        })();
        match answer {
            Err(e) => docs.iter().map(|_| Err(e.clone())).collect(),
            Ok(list) => list.into_iter().map(|mut d| {
                if let Some(e) = d.get("error").filter(|e| !e.is_null()) { return Err(EsError::new(400, "ingest_processor_exception", format!("processor [{name}] couldn't read it: {}", e["reason"].as_str().unwrap_or("it didn't say why")))) }
                match d.get_mut("_source") { Some(s) if s.is_object() => Ok(s.take()), _ => Err(failed("answered without a \"_source\" object for this record".into())) }
            }).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings() {
        let p = |s| Processors::parse(s, Duration::from_secs(1));
        assert_eq!(p(" a=http://x:1/, b-2=http://y ,").ok().unwrap().names().collect::<Vec<_>>(), ["a", "b-2"]);
        assert!(p("").ok().unwrap().is_empty());
        for bad in ["a", "=http://x", "_none=http://x", "a b=http://x", "a=https://x", "a=x", "a=http://x,a=http://y"] { assert!(p(bad).is_err(), "{bad}") }
    }
}
