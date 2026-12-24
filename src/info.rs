//! What an index knows about itself and about queries: `_field_caps`, `_stats` and `_validate/query`.
use crate::error::{EsError, Res};
use crate::index::Index;
use crate::mapping::{Kind, Mapping, Type};
use crate::query::Ctx;
use crate::search::glob;
use serde_json::{Map, Value, json};

/// Elasticsearch's own fields, as it describes them: name, type, whether it can be searched, and aggregated.
const METADATA: [(&str, &str, bool, bool); 16] = [("_id", "_id", true, false), ("_index", "_index", true, true), ("_source", "_source", false, false), ("_routing", "_routing", true, false), ("_ignored", "_ignored", true, true), ("_version", "_version", false, true), ("_seq_no", "_seq_no", true, true), ("_field_names", "_field_names", true, false), ("_nested_path", "_nested_path", true, false), ("_doc_count", "integer", false, false), ("_tier", "keyword", true, true), ("_index_mode", "_index_mode", true, true), ("_feature", "_feature", false, false), ("_ignored_source", "_ignored_source", false, false), ("_inference_fields", "_inference_fields", false, false), ("_data_stream_timestamp", "_data_stream_timestamp", false, false)];

pub fn field_caps(index: &str, m: &Mapping, patterns: &[&str], filters: &[&str], types: &[&str]) -> Res<Value> {
    if let Some(f) = filters.iter().find(|f| !["+metadata", "-metadata", "-nested", "-parent", "-multifield"].contains(f)) { return Err(EsError::bad(format!("Unknown field caps filter [{f}]"))) }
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
            let ty = match &f.ty { Type::Keyword { .. } => "keyword", _ => f.type_name() };
            if !of_type(ty) || has("-nested") && f.nested.is_some() || has("-multifield") && f.parent.is_some() && name == f.path { continue }
            let text = f.kind() == Kind::Text;
            add(&mut out, &name, ty, false, f.slot.is_some(), !text && f.ty != Type::Binary && f.kind() != Kind::Completion && f.doc_values);
            if let Some(o) = m.definition(&f.path)["meta"].as_object() { out[&name][ty]["meta"] = o.iter().map(|(k, v)| (k.clone(), json!([v]))).collect::<Map<_, _>>().into() }
            if has("-parent") { continue }
            for (end, _) in name.match_indices('.') {
                let parent = &name[..end];
                if m.own(parent).is_none() { add(&mut out, parent, if m.is_nested(parent) { "nested" } else { "object" }, false, false, false) }
            }
        }
    }
    Ok(json!({"indices": [index], "fields": out}))
}

const METRICS: [&str; 17] = ["bulk", "completion", "docs", "fielddata", "flush", "get", "indexing", "merge", "query_cache", "recovery", "refresh", "request_cache", "search", "segments", "store", "translog", "warmer"];

pub fn stats(ix: &Index, metrics: &[&str], path: &str) -> Res<Value> {
    if let Some(m) = metrics.iter().find(|m| **m != "_all" && !METRICS.contains(m) && !["shard_stats", "dense_vector", "sparse_vector", "suggest", "mappings"].contains(m)) { return Err(EsError::bad(format!("request [{path}] contains unrecognized metric: [{m}]"))) }
    if let Some(m) = metrics.iter().find(|m| !["_all", "docs", "store", "segments", "shard_stats"].contains(m)) { return Err(EsError::unsupported(format!("[{m}] in [_stats]; it has docs, store and segments"))) }
    let wanted = |m: &str| metrics.is_empty() || metrics.contains(&m) || metrics.contains(&"_all");
    let (s, size) = (ix.searcher(), ix.size_bytes());
    let mut all = json!({});
    if wanted("docs") { all["docs"] = json!({"count": s.num_docs(), "deleted": s.segment_readers().iter().map(|r| r.num_deleted_docs() as u64).sum::<u64>(), "total_size_in_bytes": size}) }
    if wanted("shard_stats") { all["shard_stats"] = json!({"total_count": 1}) }
    if wanted("store") { all["store"] = json!({"size_in_bytes": size, "total_data_set_size_in_bytes": size, "reserved_in_bytes": 0}) }
    if wanted("segments") { all["segments"] = json!({"count": s.segment_readers().len()}) }
    let both = json!({"primaries": all, "total": all});
    let mut one = json!({"uuid": ix.uuid, "health": "green", "status": if ix.is_closed() { "close" } else { "open" }});
    for (k, v) in both.as_object().into_iter().flatten() { one[k] = v.clone() }
    Ok(json!({"_shards": {"total": 1, "successful": 1, "failed": 0}, "_all": both, "indices": {ix.name.clone(): one}}))
}

/// Whether a query makes sense for an index. One that only Speir can't run is an error, not an invalid query.
pub fn validate(ix: &Index, body: &Value, only: Option<&Value>, explain: bool, each_shard: bool) -> Res<Value> {
    ix.check_open()?;
    let shards = json!({"total": 1, "successful": 1, "failed": 0});
    let o = body.as_object().ok_or_else(|| EsError::parse("the request must be a JSON object"))?;
    if o.is_empty() { return Err(EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: query cannot be null;")) }
    let invalid = |e: EsError| {
        if e.kind == "unsupported_operation_exception" || e.reason.contains("Speir") || e.status != 400 { return Err(e) }
        let before = e.kind == "parsing_exception";
        let mut out = if before { json!({"valid": false}) } else { json!({"_shards": shards, "valid": false}) };
        if explain { if before { out["error"] = json!(e.reason) } else { out["explanations"] = json!([{"index": ix.name, "valid": false, "error": e.reason}]) } }
        Ok(out)
    };
    if let Some(k) = o.keys().find(|k| *k != "query") { return invalid(EsError::parse(format!("request does not support [{k}]"))) }
    let (mapping, searcher) = (ix.mapping(), ix.searcher());
    let ctx = Ctx::new(ix, &mapping, &searcher, only);
    if let Err(e) = ctx.query(&o["query"]) { return invalid(e) }
    let mut out = json!({"_shards": shards, "valid": true});
    if explain {
        let mut one = json!({"index": ix.name, "valid": true, "explanation": o["query"].to_string()});
        if each_shard { one["shard"] = json!(0) }
        out["explanations"] = json!([one]);
    }
    Ok(out)
}
