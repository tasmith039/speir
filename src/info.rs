//! What an index knows about itself and about queries: `_field_caps`, `_stats` and `_validate/query`.
use crate::error::{EsError, Res};
use crate::index::Index;
use crate::mapping::{Kind, Mapping, Type};
use crate::search::{Frozen, glob};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Elasticsearch's own fields, as it describes them: name, type, whether it can be searched, and aggregated.
const METADATA: [(&str, &str, bool, bool); 16] = [("_id", "_id", true, false), ("_index", "_index", true, true), ("_source", "_source", false, false), ("_routing", "_routing", true, false), ("_ignored", "_ignored", true, true), ("_version", "_version", false, true), ("_seq_no", "_seq_no", true, true), ("_field_names", "_field_names", true, false), ("_nested_path", "_nested_path", true, false), ("_doc_count", "integer", false, false), ("_tier", "keyword", true, true), ("_index_mode", "_index_mode", true, true), ("_feature", "_feature", false, false), ("_ignored_source", "_ignored_source", false, false), ("_inference_fields", "_inference_fields", false, false), ("_data_stream_timestamp", "_data_stream_timestamp", false, false)];

/// Fields that every record has, which only their names are shown of.
const OWN: [&str; 16] = ["_data_stream_timestamp", "_doc_count", "_feature", "_field_names", "_id", "_ignored", "_ignored_source", "_index", "_index_mode", "_inference_fields", "_nested_path", "_routing", "_seq_no", "_source", "_tier", "_version"];
/// The definitions of some of an index's fields, each under its full name.
pub fn field_mappings(m: &Mapping, names: &[&str]) -> Value {
    fn walk(v: &Value, path: &str, names: &[&str], out: &mut Map<String, Value>) {
        for (k, def) in ["properties", "fields"].iter().filter_map(|k| v[*k].as_object()).flatten() {
            let path = if path.is_empty() { k.clone() } else { format!("{path}.{k}") };
            let field = def.get("type").is_some_and(|t| t != "object" && t != "nested");
            if field && names.iter().any(|n| glob(n, &path)) { out.insert(path.clone(), json!({"full_name": path, "mapping": {k.as_str(): def}})); }
            walk(def, &path, names, out);
        }
    }
    let mut out: Map<String, Value> = OWN.iter().filter(|o| names.iter().any(|n| glob(n, o))).map(|o| (o.to_string(), json!({"full_name": o, "mapping": {}}))).collect();
    walk(&m.json, "", names, &mut out);
    out.into()
}

/// The fields of some indexes together: where a field's type isn't the same in all of them, each type says where it is.
pub fn field_caps(of: &[(String, Arc<Mapping>)], patterns: &[&str], filters: &[&str], types: &[&str], unmapped: bool) -> Res<Value> {
    if let Some(f) = filters.iter().find(|f| !["+metadata", "-metadata", "-nested", "-parent", "-multifield"].contains(f)) { return Err(EsError::bad(format!("Unknown field caps filter [{f}]"))) }
    let names: Vec<&String> = of.iter().map(|(n, _)| n).collect();
    // By field and type, what each index says.
    let mut all: BTreeMap<String, BTreeMap<String, Vec<(&String, Value)>>> = BTreeMap::new();
    for (name, m) in of { for (field, types) in caps(m, patterns, filters, types) { for (ty, v) in types.as_object().into_iter().flatten() { all.entry(field.clone()).or_default().entry(ty.clone()).or_default().push((name, v.clone())) } } }
    let mut out = Map::new();
    for (field, types) in all {
        let mut here = Map::new();
        let missing: Vec<&String> = names.iter().filter(|n| !types.values().flatten().any(|(i, _)| i == *n)).copied().collect();
        let missing = Some(missing).filter(|m| unmapped && !m.is_empty());
        let several = types.len() + usize::from(missing.is_some()) > 1;
        for (ty, found) in types {
            let mut v = found[0].1.clone();
            if several { v["indices"] = found.iter().map(|(i, _)| json!(i)).collect() }
            for (k, list) in [("searchable", "non_searchable_indices"), ("aggregatable", "non_aggregatable_indices")] {
                let not: Vec<&String> = found.iter().filter(|(_, v)| v[k] == false).map(|(i, _)| *i).collect();
                v[k] = json!(not.is_empty());
                if !not.is_empty() && not.len() < found.len() { v[list] = json!(not) }
            }
            let mut meta: BTreeMap<&String, BTreeSet<&str>> = BTreeMap::new();
            for (_, v) in &found { for (k, v) in v["meta"].as_object().into_iter().flatten() { meta.entry(k).or_default().extend(v.as_array().into_iter().flatten().filter_map(Value::as_str)) } }
            if !meta.is_empty() { v["meta"] = json!(meta) }
            here.insert(ty, v);
        }
        if let Some(m) = missing { here.insert("unmapped".into(), json!({"type": "unmapped", "metadata_field": false, "searchable": false, "aggregatable": false, "inference": false, "indices": m})); }
        out.insert(field, Value::Object(here));
    }
    Ok(json!({"indices": names, "fields": out}))
}
fn caps(m: &Mapping, patterns: &[&str], filters: &[&str], types: &[&str]) -> Map<String, Value> {
    let has = |f: &str| filters.contains(&f);
    let of_type = |t: &str| types.is_empty() || types.contains(&t);
    let mut out = Map::new();
    let add = |out: &mut Map<String, Value>, name: &str, ty: &str, metadata: bool, searchable: bool, aggregatable: bool| {
        let mut v = json!({"type": ty, "metadata_field": metadata, "searchable": searchable, "aggregatable": aggregatable, "inference": false});
        if ["object", "flattened"].contains(&ty) { v["passthrough"] = json!(false) }
        out.insert(name.into(), json!({ty: v}));
    };
    for p in patterns {
        if !has("-metadata") { for (name, ty, searchable, aggregatable) in METADATA { if glob(p, name) && of_type(ty) { add(&mut out, name, ty, true, searchable, aggregatable) } } }
        if has("+metadata") { continue }
        for (name, f) in m.matching(p) {
            // The keys of a flattened field aren't fields, and a multi-field is one by its own name.
            if f.key.is_some() || name.starts_with('_') && METADATA.iter().any(|m| m.0 == name) { continue }
            let ty = match &f.ty { Type::Keyword { .. } => "keyword", Type::Text { .. } => "text", _ => f.type_name() };
            if !of_type(ty) || has("-nested") && f.nested.is_some() || has("-multifield") && f.parent.is_some() && name == f.path { continue }
            let text = f.kind() == Kind::Text;
            let vector = f.space().is_some() || matches!(f.ty, Type::Feature { .. } | Type::Features { .. });
            add(&mut out, &name, ty, false, f.space().map_or(f.slot.is_some() || f.made.is_some(), |s| s.indexed), !vector && (!text || f.words_slot().is_some()) && f.kind() != Kind::Completion && f.doc_values);
            if let Some(o) = f.made.as_ref().map_or(&m.definition(&f.path)["meta"], |m| m.meta.as_ref().unwrap_or(&Value::Null)).as_object() { out[&name][ty]["meta"] = o.iter().map(|(k, v)| (k.clone(), json!([v]))).collect::<Map<_, _>>().into() }
            if has("-parent") { continue }
            for (end, _) in name.match_indices('.') {
                let parent = &name[..end];
                if m.own(parent).is_none() { add(&mut out, parent, if m.is_nested(parent) { "nested" } else { "object" }, false, false, false) }
            }
        }
    }
    out
}

const METRICS: [&str; 17] = ["bulk", "completion", "docs", "fielddata", "flush", "get", "indexing", "merge", "query_cache", "recovery", "refresh", "request_cache", "search", "segments", "store", "translog", "warmer"];

pub fn stats(of: &[Arc<Index>], metrics: &[&str], path: &str) -> Res<Value> {
    if let Some(m) = metrics.iter().find(|m| **m != "_all" && !METRICS.contains(m) && !["shard_stats", "dense_vector", "sparse_vector", "suggest", "mappings"].contains(m)) { return Err(EsError::bad(format!("request [{path}] contains unrecognized metric: [{m}]"))) }
    if let Some(m) = metrics.iter().find(|m| !["_all", "docs", "store", "segments", "shard_stats"].contains(m)) { return Err(EsError::unsupported(format!("[{m}] in [_stats]; it has docs, store and segments"))) }
    let wanted = |m: &str| metrics.is_empty() || metrics.contains(&m) || metrics.contains(&"_all");
    fn sum(into: &mut Value, add: &Value) { match add { Value::Object(o) => for (k, v) in o { sum(&mut into[k], v) }, v => *into = json!(into.as_u64().unwrap_or(0) + v.as_u64().unwrap_or(0)) } }
    let (mut all, mut indices) = (json!({}), Map::new());
    for ix in of {
        let (s, size) = (ix.searcher(), ix.size_bytes());
        let mut v = json!({});
        if wanted("docs") { v["docs"] = json!({"count": s.num_docs(), "deleted": s.segment_readers().iter().map(|r| r.num_deleted_docs() as u64).sum::<u64>(), "total_size_in_bytes": size}) }
        if wanted("shard_stats") { v["shard_stats"] = json!({"total_count": 1}) }
        if wanted("store") { v["store"] = json!({"size_in_bytes": size, "total_data_set_size_in_bytes": size, "reserved_in_bytes": 0}) }
        if wanted("segments") { v["segments"] = json!({"count": s.segment_readers().len()}) }
        sum(&mut all, &v);
        indices.insert(ix.name.clone(), json!({"uuid": ix.uuid, "health": "green", "status": if ix.is_closed() { "close" } else { "open" }, "primaries": v, "total": v}));
    }
    Ok(json!({"_shards": {"total": of.len(), "successful": of.len(), "failed": 0}, "_all": {"primaries": all, "total": all}, "indices": indices}))
}

/// Whether a query makes sense for some indexes. One that only Speir can't run is an error, not an invalid query.
pub fn validate(of: &[Frozen], body: &Value, explain: bool, each_shard: bool) -> Res<Value> {
    let o = body.as_object().ok_or_else(|| EsError::parse("the request must be a JSON object"))?;
    if o.is_empty() { return Err(EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: query cannot be null;")) }
    let malformed = |e: &EsError| { let mut out = json!({"valid": false}); if explain { out["error"] = json!(e.reason) } Ok(out) };
    if let Some(k) = o.keys().find(|k| *k != "query") { return malformed(&EsError::parse(format!("request does not support [{k}]"))) }
    let (mut valid, mut explanations) = (true, vec![]);
    for f in of {
        let mut one = json!({"index": f.index.name});
        if each_shard { one["shard"] = json!(0) }
        match f.check(&o["query"]) {
            Err(e) if e.kind == "unsupported_operation_exception" || e.reason.contains("Speir") || e.status != 400 => return Err(e),
            Err(e) if e.kind == "parsing_exception" => return malformed(&e),
            Err(e) => { valid = false; if let Some(o) = one.as_object_mut() { o.shift_remove("shard"); } (one["valid"], one["error"]) = (json!(false), json!(e.reason)) }
            Ok(()) => (one["valid"], one["explanation"]) = (json!(true), json!(o["query"].to_string())),
        }
        explanations.push(one);
    }
    let mut out = json!({"_shards": {"total": of.len(), "successful": of.len(), "failed": 0}, "valid": valid});
    if explain { out["explanations"] = json!(explanations) }
    Ok(out)
}
