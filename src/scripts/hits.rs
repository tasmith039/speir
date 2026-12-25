//! `script_fields`: what scripts make of each hit.
use super::records::Records;
use super::{Context, Runner, Script, forgivable, shown};
use crate::error::{EsError, Res, token};
use crate::index::Index;
use crate::mapping::Mapping;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tantivy::{DocAddress, Searcher};

/// A field that a script works out. `lenient`: it's left out where the script fails.
pub struct Worked { name: String, script: Script, lenient: bool }
const MOST: usize = 32;

/// The ones in a request, or in a part of it that has hits.
pub fn parse(o: &Map<String, Value>) -> Res<Vec<Worked>> {
    let fields = match o.get("script_fields") { None => return Ok(vec![]), Some(Value::Object(f)) => f, Some(v) => return Err(EsError::parse(format!("Unknown key for a {} in [script_fields].", token(v)))) };
    let read = fields.iter().map(|(name, v)| {
        let o = v.as_object().ok_or_else(|| EsError::parse(format!("Expected [START_OBJECT] in [{name}] but found [{}]", token(v))))?;
        if let Some((k, v)) = o.iter().find(|(k, _)| !["script", "ignore_failure"].contains(&k.as_str())) { return Err(EsError::parse(format!("Unknown key for a {} in [{k}].", token(v)))) }
        let script = o.get("script").ok_or_else(|| EsError::parse(format!("Script field [{name}] requires a [script]")))?;
        super::Said::parse(script)?;
        Ok((name, script, o.get("ignore_failure").is_some_and(|v| v == true || v == "true")))
    }).collect::<Res<Vec<_>>>()?;
    // Without hits nobody looks at what's in them.
    if o.get("size").is_some_and(|s| s == 0 || s == "0") { return Ok(vec![]) }
    if read.len() > MOST { return Err(EsError::bad(format!("Trying to retrieve too many script_fields. Must be less than or equal to: [{MOST}] but was [{}]. This limit can be set by changing the [index.max_script_fields] index level setting.", read.len()))) }
    read.into_iter().map(|(name, script, lenient)| Ok(Worked { name: name.clone(), script: Script::parse(script, Context::Field)?, lenient })).collect()
}

/// Working them out for the hits of one answer, or for the objects at `path` in them.
pub struct Working<'a> { of: &'a [Worked], index: &'a Arc<Index>, mapping: &'a Arc<Mapping>, searcher: &'a Searcher, path: Option<&'a str>, open: HashMap<u32, Vec<Runner>> }
impl<'a> Working<'a> {
    pub fn new(of: &'a [Worked], index: &'a Arc<Index>, mapping: &'a Arc<Mapping>, searcher: &'a Searcher, path: Option<&'a str>) -> Self { Working { of, index, mapping, searcher, path, open: HashMap::new() } }
    /// Add them to the [fields] of a hit. Those that are there already stay as they are.
    pub fn add(&mut self, at: DocAddress, object: i64, hit: &mut Value) -> Res<()> {
        if self.of.is_empty() { return Ok(()) }
        let open = self.open.entry(at.segment_ord).or_insert_with(|| { let records = Records::new(self.index, self.mapping, self.searcher, at.segment_ord, self.path); self.of.iter().map(|w| Runner::new(&w.script, Some(records.clone()))).collect() });
        let mut out = Map::new();
        for (w, r) in self.of.iter().zip(open) {
            match r.on(at.doc_id, object, 0.0, &[]).and_then(|v| shown(&v)) { Ok(v) if v.is_empty() => {} Ok(v) => { out.insert(w.name.clone(), json!(v)); } Err(e) if w.lenient && forgivable(&e) => {} Err(e) => return Err(e) }
        }
        if let Some(Value::Object(f)) = hit.get("fields") { out.extend(f.clone()) }
        if !out.is_empty() { hit["fields"] = Value::Object(out) }
        Ok(())
    }
}
