//! Pipeline aggregations: those that work on the answers of others, such as the change from one month to the next.
use super::metrics::Stats;
use super::values::{Shown, number};
use super::*;
use crate::error::token;
use crate::numbers::{Decimal, java_number};
use crate::painless::{List, Ty, V};
use crate::scripts::{Context, Said};
use std::cmp::Ordering;

/// Beside the aggregation they are about.
const BESIDE: [&str; 7] = ["avg_bucket", "max_bucket", "min_bucket", "sum_bucket", "stats_bucket", "extended_stats_bucket", "percentiles_bucket"];
/// Inside it, for each of its buckets.
const WITHIN: [&str; 8] = ["derivative", "cumulative_sum", "serial_diff", "moving_fn", "normalize", "bucket_sort", "bucket_script", "bucket_selector"];
/// Those about the numbers of several others, by the names that a script has for them.
const SCRIPTED: [&str; 2] = ["bucket_script", "bucket_selector"];
pub fn is(kind: &str) -> bool { BESIDE.contains(&kind) || WITHIN.contains(&kind) }

/// A part of a path: the name of an aggregation, which of its buckets or numbers, and what of that bucket.
pub struct Step<'p> { pub name: &'p str, pub key: Option<&'p str>, pub of: Option<&'p str> }
pub fn steps(path: &str) -> Res<Vec<Step<'_>>> {
    let bad = |p: &str| EsError::bad(format!("Invalid path element [{p}] in path [{path}]"));
    let parts: Vec<&str> = path.split('>').collect();
    parts.iter().enumerate().map(|(i, p)| {
        let last = i + 1 == parts.len();
        if let Some(at) = p.rfind('[') {
            let (key, of) = match p.rfind("].").filter(|e| last && *e > at) { Some(e) => (&p[..=e], Some(&p[e + 2..])), None => (*p, None) };
            if at == 0 || !key.ends_with(']') || at + 2 >= key.len() { return Err(bad(p)) }
            return Ok(Step { name: &p[..at], key: Some(&key[at + 1..key.len() - 1]), of })
        }
        if last && let Some(at) = p.rfind('.') {
            if at == 0 || at + 1 == p.len() { return Err(bad(p)) }
            return Ok(Step { name: &p[..at], key: Some(&p[at + 1..]), of: None })
        }
        if p.is_empty() { return Err(bad(p)) }
        Ok(Step { name: p, key: None, of: None })
    }).collect()
}
/// All of those in one list. A key of a bucket is in quotes there, which tells it from a name.
fn names<'p>(steps: &[Step<'p>]) -> Vec<&'p str> { steps.iter().flat_map(|s| [Some(s.name), s.key, s.of]).flatten().collect() }
fn unquoted(key: &str) -> Option<&str> { key.strip_prefix('\'').and_then(|k| k.strip_suffix('\'')) }

/// What to do with a bucket that has no number, or no records.
#[derive(Clone, Copy, PartialEq)]
enum Gap { Skip, Zeros, Keep }

/// One of them, read from the request.
struct Pipe<'a> { name: &'a str, kind: &'a str, body: &'a Value, meta: Option<&'a Value>, path: Option<&'a str>, given: Vec<(String, String)>, gap: Gap, shown: Option<Shown> }
impl<'a> Pipe<'a> {
    fn parse(name: &'a str, d: &Def<'a>) -> Res<Self> {
        let Def { kind, body, .. } = *d;
        if d.subs.is_some() { return Err(EsError::bad(format!("Aggregation [{name}] cannot define sub-aggregations"))) }
        let o = body.as_object().ok_or_else(|| EsError::parse(format!("[{kind}] must be an object")))?;
        let more: &[&str] = match kind { "derivative" => &["gap_policy", "unit"], "cumulative_sum" => &[], "serial_diff" => &["gap_policy", "lag"], "normalize" => &["method"], "moving_fn" => &["gap_policy", "window", "shift", "script"], "bucket_script" => &["gap_policy", "script"], "bucket_selector" => &["gap_policy", "script"], "bucket_sort" => &["gap_policy", "sort", "from", "size"], "extended_stats_bucket" => &["gap_policy", "sigma"], "percentiles_bucket" => &["gap_policy", "percents", "keyed"], _ => &["gap_policy"] };
        if let Some(k) = o.keys().find(|k| !more.contains(&k.as_str()) && (kind == "bucket_sort" || !["buckets_path", "format"].contains(&k.as_str()))) { return Err(EsError::parse(format!("[{kind}] aggregation [{name}] has an unknown option [{k}]"))) }
        let mut given = vec![];
        let path = match o.get("buckets_path") {
            _ if kind == "bucket_sort" => None,
            Some(of) if SCRIPTED.contains(&kind) => {
                let text = |v: &Value| crate::mapping::plain_text(v).filter(|_| !v.is_null()).ok_or_else(|| EsError::parse(format!("Unexpected token {} in [{name}].", token(v))));
                match of {
                    Value::String(s) => given.push(("_value".to_string(), s.clone())),
                    Value::Array(a) => for (i, p) in a.iter().enumerate() { given.push((format!("_value{i}"), text(p)?)) },
                    Value::Object(o) => for (k, p) in o { given.push((k.clone(), text(p)?)) },
                    v => return Err(EsError::parse(format!("Unexpected token {} in [{name}].", token(v)))),
                }
                None
            }
            None if ["moving_fn", "bucket_script"].contains(&kind) => return Err(EsError::bad("Required [buckets_path]")),
            None | Some(Value::Null) => return Err(EsError::parse(format!("Missing required field [buckets_path] for {kind} aggregation [{name}]"))),
            Some(Value::String(s)) => Some(s.as_str()),
            Some(v) if kind == "moving_fn" && !v.is_string() => return Err(EsError::new(400, "x_content_parse_exception", format!("[moving_fn] buckets_path doesn't support values of type: {}", token(v)))),
            Some(Value::Array(a)) if !a.is_empty() && a.iter().all(Value::is_string) => { if a.len() > 1 { validate_first(a, name)? } a[0].as_str() }
            Some(_) => return Err(EsError::parse(format!("[buckets_path] of [{name}] must be text"))),
        };
        let gap = match o.get("gap_policy") { None | Some(Value::Null) => Gap::Skip, Some(g) => match g.as_str() { Some("skip") => Gap::Skip, Some("insert_zeros") => Gap::Zeros, Some("keep_values") => Gap::Keep, _ => return Err(EsError::parse(format!("Invalid gap policy: [{}], accepted values: [insert_zeros, skip, keep_values]", g.as_str().unwrap_or_default()))) } };
        let shown = match o.get("format") { None | Some(Value::Null) => None, Some(f) => Some(Shown::Number(Decimal::parse(f.as_str().ok_or_else(|| EsError::parse("[format] must be text"))?)?)) };
        if let Some(l) = o.get("lag") && number(l).is_none_or(|l| l < 1.0) { return Err(EsError::parse("Lag must be a positive, non-zero integer")) }
        if let Some(s) = o.get("sigma") && number(s).is_none_or(|s| s < 0.0) { return Err(EsError::bad("sigma must be a non-negative double")) }
        if kind == "normalize" && !o.get("method").and_then(Value::as_str).is_some_and(|m| ["rescale_0_1", "rescale_0_100", "mean", "z-score", "percent_of_sum", "softmax"].contains(&m)) { return Err(EsError::bad(format!("invalid method [{}]", o.get("method").and_then(Value::as_str).unwrap_or("null")))) }
        for k in ["from", "size"] { if let Some(n) = o.get(k) && number(n).is_none_or(|n| n < if k == "from" { 0.0 } else { 1.0 }) { return Err(EsError::bad(format!("[{k}] must be a {}integer: [{n}]", if k == "from" { "non-negative " } else { "positive " }))) } }
        if let Some(p) = o.get("percents") && !p.as_array().is_some_and(|a| a.iter().all(|p| number(p).is_some_and(|p| (0.0..=100.0).contains(&p)))) { return Err(EsError::bad(format!("[{name}] must only contain non-null doubles from 0.0-100.0 inclusive"))) }
        if kind == "moving_fn" || SCRIPTED.contains(&kind) { Said::parse(o.get("script").ok_or_else(|| if kind == "bucket_selector" { EsError::parse(format!("Missing required field [script] for {kind} aggregation [{name}]")) } else { EsError::bad("Required [script]") })?)?; }
        if kind == "moving_fn" {
            let whole = |k: &str| o.get(k).map(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)).or_else(|| v.as_str()?.parse().ok()).ok_or_else(|| EsError::parse(format!("[{k}] in [{name}] must be a number")))).transpose();
            match whole("window")? { None => return Err(EsError::bad("Required [window]")), Some(n) if n < 1 => return Err(EsError::bad("[window] must be a positive, non-zero integer.")), _ => {} }
            whole("shift")?;
        }
        let p = Pipe { name, kind, body, meta: d.meta, path, given, gap, shown };
        p.sorts()?;
        Ok(p)
    }
    /// What [bucket_sort] sorts by, and whether from high to low.
    fn sorts(&self) -> Res<Vec<(&'a str, bool)>> {
        let list: Vec<&Value> = match self.body.get("sort").filter(|_| self.kind == "bucket_sort") { None | Some(Value::Null) => vec![], Some(Value::Array(a)) => a.iter().collect(), Some(v @ Value::String(_)) => return Err(EsError::new(400, "x_content_parse_exception", format!("[bucket_sort] sort doesn't support values of type: {}", token(v)))), Some(one) => vec![one] };
        let bad = || EsError::parse(format!("malformed [sort] in [{}]", self.name));
        let desc = |d: &Value| match d.as_str().map(str::to_lowercase).as_deref() { Some("asc") => Ok(false), Some("desc") => Ok(true), _ => Err(bad()) };
        let mut out = vec![];
        for s in list {
            match s {
                Value::String(s) => out.push((s.as_str(), s == "_score")),
                Value::Object(o) => for (k, d) in o { out.push((k, match d { Value::Object(d) => d.get("order").map_or(Ok(false), desc)?, d => desc(d)? })) },
                _ => return Err(bad()),
            }
        }
        Ok(out)
    }
    fn paths(&self) -> Res<Vec<&str>> { Ok(self.path.into_iter().chain(self.sorts()?.into_iter().map(|s| s.0)).chain(self.given.iter().map(|g| &*g.1)).collect()) }
    fn script(&self, context: Context) -> Res<Runner> { Ok(Runner::new(&Script::parse(&self.body["script"], context)?, None)) }
    fn whole(&self, k: &str) -> i64 { self.body.get(k).map_or(0, |v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)).or_else(|| v.as_str()?.parse().ok()).unwrap_or(0)) }

    /// A number as a result, with its text and [meta].
    fn result(&self, kind: &str, v: f64, typed: bool) -> Value {
        let mut out = json!({"value": if v.is_finite() { json!(v) } else { Value::Null }});
        if let Some(s) = self.shown.as_ref().filter(|_| v.is_finite()) { out["value_as_string"] = json!(s.text(v)) }
        self.finish(out, kind, typed)
    }
    fn finish(&self, mut out: Value, kind: &str, typed: bool) -> Value {
        if let Some(m) = self.meta { out["meta"] = m.clone() }
        if typed { out[KIND] = json!(kind) }
        out
    }
    /// The number that a path leads to in a bucket. `NaN` for a gap, and `None` for an answer that isn't there.
    fn number(&self, bucket: &Value, path: &str, kind: &str) -> Res<Option<f64>> {
        let path = names(&steps(path)?);
        if path == ["_key"] && DATES.contains(&kind) { return Err(not_a_number("ZonedDateTime", "_key")) }
        Ok(number_in(bucket, &path)?.map(|v| gap_or(v, bucket, &path, self.gap)))
    }
}
const DATES: [&str; 2] = ["date_histogram", "auto_date_histogram"];
fn gap_or(v: f64, bucket: &Value, path: &[&str], gap: Gap) -> f64 {
    let empty = bucket["doc_count"].as_u64() == Some(0) && path != ["_count"];
    match gap { Gap::Skip if !v.is_finite() || empty => f64::NAN, Gap::Zeros if !v.is_finite() || empty => 0.0, Gap::Keep if !v.is_finite() => f64::NAN, _ => v }
}
fn validate_first(paths: &[Value], name: &str) -> Res<()> { Err(EsError::unsupported(format!("{} paths in [buckets_path] of [{name}]", paths.len()))) }
fn invalid(why: impl std::fmt::Display) -> EsError { EsError::new(400, "action_request_validation_exception", format!("Validation Failed: 1: {why};")) }

/// The buckets of an aggregation, each with its name.
fn buckets_of(agg: &Value) -> Vec<(String, &Value)> {
    match &agg["buckets"] {
        Value::Object(o) => o.iter().map(|(k, v)| (k.clone(), v)).collect(),
        // Those of `filters` without names are called by their place.
        Value::Array(a) => a.iter().enumerate().map(|(i, b)| (if b.get("key").is_none() { i.to_string() } else { name_of(b) }, b)).collect(),
        _ => vec![],
    }
}
fn name_of(b: &Value) -> String { b["key_as_string"].as_str().or(b["key"].as_str()).map_or_else(|| match &b["key"] { Value::Number(n) if n.is_f64() => java_number(n.as_f64().unwrap_or(0.0)), Value::Null => String::new(), k => k.to_string() }, str::to_string) }

fn not_a_number(what: &str, at: &str) -> EsError { EsError::bad(format!("buckets_path must reference either a number value or a single value numeric metric aggregation, got: [{what}] at aggregation [{at}]")) }
fn number_in(bucket: &Value, path: &[&str]) -> Res<Option<f64>> {
    match path {
        [] => Err(not_a_number("Bucket", "")),
        ["_count"] => Ok(Some(bucket["doc_count"].as_f64().unwrap_or(0.0))),
        ["_key"] => bucket["key"].as_f64().map(Some).ok_or_else(|| not_a_number("String", "_key")),
        // It has a name that was asked for, so it's one that this bucket has no answer to.
        [name, rest @ ..] => match bucket.get(name).filter(|a| a.is_object()) { Some(agg) => number_of(agg, name, rest), None => Ok(None) },
    }
}
fn number_of(agg: &Value, name: &str, path: &[&str]) -> Res<Option<f64>> {
    let null = |v: &Value| match v { Value::String(t) if t == "Infinity" => f64::INFINITY, Value::String(t) if t == "-Infinity" => f64::NEG_INFINITY, v => v.as_f64().unwrap_or(f64::NAN) };
    // Scripts can give anything.
    if let Some(v) = agg.get("value").filter(|_| path == ["value"]) { match v { Value::Array(_) => return Err(not_a_number("ArrayList", name)), Value::Object(_) => return Err(not_a_number("HashMap", name)), Value::Bool(_) => return Err(not_a_number("Boolean", name)), Value::String(t) if !["NaN", "Infinity", "-Infinity"].contains(&t.as_str()) => return Err(not_a_number("String", name)), _ => {} } }
    if agg.get("buckets").is_some() {
        let all = buckets_of(agg);
        return match path {
            ["_bucket_count", ..] => Ok(Some(all.len() as f64)),
            [key, rest @ ..] if let Some(key) = unquoted(key) => match all.iter().find(|(n, _)| n == key) { Some((_, b)) => number_in(b, rest).map_err(|e| if rest.is_empty() { not_a_number("Bucket", name) } else { e }), None => Ok(None) },
            // Something of each of them, which isn't one number. If one of them doesn't have it, there's nothing.
            _ => { if !path.is_empty() && all.iter().any(|(_, b)| matches!(number_in(b, path), Ok(None))) { return Ok(None) } Err(not_a_number("Object[]", name)) }
        }
    }
    if agg.get("doc_count").is_some() && agg.get("fields").is_none() {
        return match path { [] => Err(not_a_number("InternalSingleBucketAggregation", name)), ["_count", ..] => number_in(agg, path), [n, ..] if agg.get(n).is_none_or(|a| !a.is_object()) => Err(EsError::bad(format!("Cannot find an aggregation named [{n}] in [{name}]"))), _ => number_in(agg, path) }
    }
    // Percentiles, or the ranks of some values. One alone doesn't need to be named.
    let points: Vec<(f64, &Value)> = match &agg["values"] {
        Value::Object(o) => o.iter().filter_map(|(k, v)| Some((k.parse().ok()?, v))).collect(),
        Value::Array(a) => a.iter().filter_map(|v| Some((v["key"].as_f64()?, &v["value"]))).collect(),
        _ => vec![],
    };
    if !points.is_empty() {
        return match (path, &points[..]) {
            ([], [(_, v)]) => Ok(Some(null(v))),
            ([], _) => Err(EsError::bad(format!("buckets_path must reference either a number value or a single value numeric metric aggregation, but [{name}] contains multiple values. Please specify which to use."))),
            ([k, ..], _) => {
                let k = k.parse::<f64>().map_err(|_| EsError::bad(format!("For input string: \"{k}\"")))?;
                match points.iter().find(|p| p.0 == k) { Some((_, v)) => Ok(Some(null(v))), None => Err(EsError::unsupported(format!("[{k}] of [{name}], which isn't one of those it's asked for"))) }
            }
        }
    }
    let no = || EsError::bad(format!("path not supported for [{name}]: [{}]", path.join(", ")));
    if let Some(hits) = agg.get("hits").and_then(|h| h["hits"].as_array()) {
        let [asked] = path else { return Err(if path.is_empty() { not_a_number("InternalTopHits", name) } else { no() }) };
        let hit = hits.first().ok_or_else(|| EsError::bad(format!("there's no record in [{name}] to take [{asked}] from")))?;
        // In small letters, so a field with a capital in its name is never found. It's the same in Elasticsearch.
        let asked = asked.to_lowercase();
        let mut parts = asked.split('.');
        let v = match parts.next() {
            Some("_score") => return Ok(Some(null(&hit["_score"]))),
            Some("_sort") => match hit["sort"].as_array().map(Vec::as_slice) { Some([v]) => v, all => return Err(EsError::bad(format!("property path for top_hits [{name}] requires a single sort value, got {}", all.map_or(0, <[Value]>::len)))) },
            Some("_source") => parts.next().and_then(|f| hit["_source"].get(f)).filter(|v| !v.is_null()).ok_or_else(no)?,
            _ => return Err(no()),
        };
        return match v { Value::Number(n) => Ok(n.as_f64()), Value::String(_) => Err(not_a_number("String", name)), Value::Bool(_) => Err(not_a_number("Boolean", name)), Value::Array(_) => Err(not_a_number("ArrayList", name)), _ => Err(not_a_number("LinkedHashMap", name)) };
    }
    match path {
        [] | ["value"] => agg.get("value").map(|v| Some(null(v))).ok_or_else(|| if path.is_empty() { not_a_number("InternalStats", name) } else { no() }),
        [k @ ("lat" | "lon")] if let Some(p) = agg.get("location") => Ok(Some(null(&p[k]))),
        [k @ ("top" | "left")] if let Some(b) = agg.get("bounds") => Ok(Some(null(&b["top_left"][if *k == "top" { "lat" } else { "lon" }]))),
        [k @ ("bottom" | "right")] if let Some(b) = agg.get("bounds") => Ok(Some(null(&b["bottom_right"][if *k == "bottom" { "lat" } else { "lon" }]))),
        [k] if agg.get("top").is_some() => Ok(Some(null(&agg["top"][0]["metrics"][k]))),
        [k] if k.starts_with("std_") && agg.get("std_deviation_bounds").is_some() && agg.get(k).is_none() => Ok(Some(null(&agg["std_deviation_bounds"][&k[4..]]))),
        [k] => agg.get(k).map(|v| Some(null(v))).ok_or_else(no),
        _ => Err(no()),
    }
}

/// Every pipeline aggregation in a request, before anything is searched.
pub fn check(spec: &Value) -> Res<()> { check_in(spec, None) }
fn check_in(spec: &Value, parent: Option<&Def>) -> Res<()> {
    let spec = object(spec)?;
    let mut pipes = vec![];
    for (name, def) in spec {
        let d = definition(name, def)?;
        if is(d.kind) { pipes.push(Pipe::parse(name, &d)?); continue }
        if let Some(s) = d.subs { check_in(s, Some(&d))? }
    }
    in_order(spec, &pipes)?;
    for p in &pipes {
        let (name, kind) = (p.name, p.kind);
        if WITHIN.contains(&kind) {
            let in_order = ["derivative", "cumulative_sum", "serial_diff", "moving_fn"].contains(&kind);
            let Some(parent) = parent else { return Err(invalid(format!("{kind} aggregation [{name}] must {}", if in_order { "have a histogram, date_histogram or auto_date_histogram as parent but doesn't have a parent" } else { "be declared inside of another aggregation" }))) };
            if in_order {
                if !["histogram", "date_histogram", "auto_date_histogram"].contains(&parent.kind) { return Err(invalid(format!("{kind} aggregation [{name}] must have a histogram, date_histogram or auto_date_histogram as parent"))) }
                if kind != "serial_diff" && parent.body.get("min_doc_count").and_then(number).is_some_and(|m| m != 0.0) { return Err(invalid(format!("parent histogram of {kind} aggregation [{name}] must have min_doc_count of 0"))) }
            }
            if kind == "bucket_sort" && ["sort", "from", "size"].iter().all(|k| p.body.get(k).is_none()) { return Err(invalid(format!("[{name}] is configured to perform nothing. Please set either of [sort, size, from] to use bucket_sort"))) }
            if METRICS.contains(&parent.kind) || !MULTI.contains(&parent.kind) { return Err(EsError::bad(format!("Expected a multi bucket aggregation but got [Internal{}] for aggregation [{name}]", parent.kind.split('_').map(|w| w[..1].to_uppercase() + &w[1..]).collect::<String>()))) }
        } else {
            let path = p.path.unwrap_or_default();
            let mut defs = Some(spec);
            let mut last = "";
            let all = steps(path)?;
            if !spec.contains_key(all[0].name) { return Err(invalid(format!("buckets_path aggregation does not exist for aggregation [{name}]: {path}"))) }
            for (i, s) in all.iter().enumerate() {
                let Some(d) = defs.and_then(|d| d.get(s.name)).map(|d| definition(s.name, d)).transpose()? else { break };
                last = d.kind;
                if MULTI.contains(&d.kind) && (s.key.and_then(unquoted).is_none() || i + 1 == all.len()) { last = ""; break }
                defs = d.subs.and_then(Value::as_object);
            }
            if !last.is_empty() { return Err(invalid(format!("Unable to find unqualified multi-bucket aggregation in buckets_path. Path must include a multi-bucket aggregation for aggregation [{name}] found :{last} for buckets path: {path}"))) }
        }
    }
    Ok(())
}
const MULTI: [&str; 17] = ["geo_distance", "geohash_grid", "geotile_grid", "terms", "multi_terms", "rare_terms", "significant_terms", "significant_text", "composite", "range", "date_range", "ip_range", "ip_prefix", "histogram", "date_histogram", "auto_date_histogram", "filters"];

/// Each one after those that it needs.
fn in_order<'p, 'a>(spec: &Map<String, Value>, pipes: &'p [Pipe<'a>]) -> Res<Vec<&'p Pipe<'a>>> {
    fn visit<'p, 'a>(p: &'p Pipe<'a>, spec: &Map<String, Value>, pipes: &'p [Pipe<'a>], open: &mut Vec<&'p str>, done: &mut Vec<&'p Pipe<'a>>) -> Res<()> {
        if open.contains(&p.name) { return Err(invalid(format!("Cyclical dependency found with pipeline aggregator [{}]", p.name))) }
        if done.iter().any(|d| d.name == p.name) { return Ok(()) }
        open.push(p.name);
        for path in p.paths()? {
            if path == "_count" || path == "_key" { continue }
            let steps = steps(path).map_err(|e| invalid(e.reason))?;
            if let Some(other) = pipes.iter().find(|o| o.name == steps[0].name) { visit(other, spec, pipes, open, done)?; continue }
            let mut def = spec.get(steps[0].name).ok_or_else(|| invalid(format!("No aggregation found for path [{path}]")))?;
            let mut whole = true;
            for (i, s) in steps.iter().enumerate().skip(1) {
                if i + 1 == steps.len() && ["_key", "_count"].contains(&s.name) { whole = false; break }
                def = def.get("aggs").or(def.get("aggregations")).and_then(|d| d.get(s.name)).ok_or_else(|| invalid(format!("No aggregation [{}] found for path [{path}]", s.name)))?;
            }
            if let Some(last) = steps.last() && last.key.is_some() && let Some(top) = def.get("top_hits") && top.get("size").and_then(number) != Some(1.0) { return Err(EsError::bad(format!("property paths for top_hits [{}] require configuring it with size to 1", last.name))) }
            if let Some(last) = steps.last() && whole && last.key.is_none() && def.get("scripted_metric").is_some() { return Err(not_a_number("InternalScriptedMetric", last.name)) }
        }
        open.pop();
        done.push(p);
        Ok(())
    }
    let mut done = vec![];
    for p in pipes { visit(p, spec, pipes, &mut vec![], &mut done)? }
    Ok(done)
}
fn those<'a>(spec: &'a Map<String, Value>, kinds: &[&str]) -> Res<Vec<Pipe<'a>>> {
    let mut out = vec![];
    for (name, def) in spec { let d = definition(name, def)?; if kinds.contains(&d.kind) { out.push(Pipe::parse(name, &d)?) } }
    Ok(out)
}

/// Those about the buckets of an aggregation beside them.
pub fn beside(spec: &Value, out: &mut Map<String, Value>, typed: bool) -> Res<()> {
    let spec = object(spec)?;
    let pipes = those(spec, &BESIDE)?;
    if pipes.is_empty() { return Ok(()) }
    for p in in_order(spec, &pipes)? {
        let path = p.path.unwrap_or_default();
        let all = steps(path)?;
        let mut found: Vec<(String, f64)> = vec![];
        let (mut at, mut rest, mut asked) = (out.get(all[0].name), &all[..], spec.get(all[0].name));
        while let Some(agg) = at {
            let s = &rest[0];
            rest = &rest[1..];
            if agg.get("buckets").is_some() {
                let mut buckets = buckets_of(agg);
                let more = |k: &str| asked.and_then(|a| a["filters"].get(k)).is_some_and(|v| !v.is_null() && v != false);
                if agg["buckets"].is_array() && (more("other_bucket") || more("other_bucket_key")) && let Some(b) = buckets.last_mut() && b.1.get("key").is_none() { b.0 = "_other_".into() }
                let dated = asked.is_some_and(|a| DATES.iter().any(|k| a.get(k).is_some()));
                asked = asked.and_then(|a| a.get("aggs").or(a.get("aggregations"))).and_then(|a| a.get(rest.first()?.name));
                if let Some(k) = s.key.filter(|_| !rest.is_empty()).and_then(unquoted) {
                    let b = buckets.iter().find(|(n, _)| n == k).ok_or_else(|| EsError::new(500, "invalid_aggregation_path_exception", format!("Cannot find an key ['{k}'] in [{}]", s.name)))?.1;
                    at = b.get(rest[0].name);
                    continue
                }
                let path: Vec<&str> = s.key.into_iter().chain(s.of).chain(names(rest)).collect();
                if path == ["_key"] && dated { return Err(not_a_number("ZonedDateTime", "_key")) }
                for (name, b) in buckets {
                    let v = number_in(b, &path).map_err(|e| if path.is_empty() { not_a_number("Bucket", s.name) } else { e })?;
                    if let Some(v) = v.map(|v| gap_or(v, b, &path, p.gap)).filter(|v| !v.is_nan()) { found.push((name, v)) }
                }
                break
            }
            at = rest.first().and_then(|r| agg.get(r.name));
            asked = asked.and_then(|a| a.get("aggs").or(a.get("aggregations"))).and_then(|a| a.get(rest.first()?.name));
        }
        out.insert(p.name.into(), p.about(&found, typed));
    }
    Ok(())
}
impl Pipe<'_> {
    fn about(&self, found: &[(String, f64)], typed: bool) -> Value {
        let values = || found.iter().map(|f| f.1);
        let n = found.len() as f64;
        let mut stats = Stats::new();
        for v in values() { stats.add(v) }
        match self.kind {
            "avg_bucket" => self.result("simple_value", values().sum::<f64>() / n, typed),
            "sum_bucket" => self.result("simple_value", values().sum::<f64>() + 0.0, typed),
            "stats_bucket" => self.finish(stats.json(self.shown.as_ref()), "stats_bucket", typed),
            "extended_stats_bucket" => self.finish(stats.extended(self.body.get("sigma").and_then(number).unwrap_or(2.0), self.shown.as_ref()), "extended_stats_bucket", typed),
            "percentiles_bucket" => {
                let mut sorted: Vec<f64> = values().collect();
                sorted.sort_by(f64::total_cmp);
                let percents: Vec<f64> = self.body.get("percents").and_then(Value::as_array).map_or_else(|| vec![1.0, 5.0, 25.0, 50.0, 75.0, 95.0, 99.0], |a| a.iter().filter_map(number).collect());
                let of = |p: f64| if sorted.is_empty() { f64::NAN } else { sorted[((p / 100.0 * (n - 1.0) + 0.5).floor() as usize).min(sorted.len() - 1)] };
                let text = |v: f64| self.shown.as_ref().filter(|_| v.is_finite()).map(|s| s.text(v));
                let value = |v: f64| if v.is_finite() { json!(v) } else { Value::Null };
                let out = if self.body.get("keyed").is_some_and(|k| k == false) {
                    json!({"values": percents.iter().map(|p| { let mut o = json!({"key": p, "value": value(of(*p))}); if let Some(t) = text(of(*p)) { o[format!("{}_as_string", java_number(*p))] = json!(t) } o }).collect::<Vec<_>>()})
                } else {
                    let mut o = Map::new();
                    for p in &percents { o.insert(java_number(*p), value(of(*p))); if let Some(t) = text(of(*p)) { o.insert(format!("{}_as_string", java_number(*p)), json!(t)); } }
                    json!({"values": o})
                };
                self.finish(out, "percentiles_bucket", typed)
            }
            kind => {
                let best = values().fold(f64::NAN, |a, b| if a.is_nan() || (if kind == "max_bucket" { b > a } else { b < a }) { b } else { a });
                let mut out = self.result("bucket_metric_value", best, typed);
                out["keys"] = found.iter().filter(|f| f.1 == best).map(|f| json!(f.0)).collect();
                out
            }
        }
    }
}

/// Those about the buckets of the aggregation they're in.
pub fn among(kind: &str, subs: &Value, mut buckets: Vec<(String, Value)>, typed: bool) -> Res<Vec<(String, Value)>> {
    let spec = object(subs)?;
    let pipes = those(spec, &WITHIN)?;
    if pipes.is_empty() { return Ok(buckets) }
    // Those beside other ones are done already.
    let all = [those(spec, &BESIDE)?, pipes].into_iter().flatten().collect::<Vec<_>>();
    for p in in_order(spec, &all)? {
        if !WITHIN.contains(&p.kind) { continue }
        if p.kind == "bucket_sort" { buckets = p.sort(buckets, kind)?; continue }
        if SCRIPTED.contains(&p.kind) { buckets = p.scripted(buckets, kind, typed)?; continue }
        let path = p.path.unwrap_or_default();
        let there = buckets.iter().map(|(_, b)| p.number(b, path, kind)).collect::<Res<Vec<Option<f64>>>>()?;
        let mut values: Vec<f64> = there.iter().map(|v| v.unwrap_or(f64::NAN)).collect();
        let mut set = |i: usize, v: Value| { buckets[i].1[p.name] = v };
        match p.kind {
            "cumulative_sum" => { let mut sum = 0.0; for (i, v) in values.iter().enumerate() { if v.is_finite() { sum += v } set(i, p.result("simple_value", sum, typed)) } }
            "serial_diff" => { let lag = p.body.get("lag").and_then(number).unwrap_or(1.0) as usize; for i in lag..values.len() { let d = values[i] - values[i - lag]; if !d.is_nan() { set(i, p.result("simple_value", d, typed)) } } }
            "moving_fn" => {
                let (script, window, shift) = (p.script(Context::Moving)?, p.whole("window"), p.whole("shift"));
                let some: Vec<V> = values.iter().filter(|v| !v.is_nan()).map(|v| V::Double(*v)).collect();
                let mut at = 0;
                for (i, _) in values.iter().enumerate().filter(|(_, v)| !v.is_nan()) {
                    let place = |n: i64| n.clamp(0, some.len() as i64) as usize;
                    let seen = List::array(Ty::Double, some[place(at + shift - window)..place(at + shift)].to_vec());
                    set(i, p.result("simple_value", script.run(0.0, &[seen])?.double().map_err(|t| EsError::bad(t.why))?, typed));
                    at += 1;
                }
            }
            "derivative" => {
                let unit = p.body.get("unit").filter(|u| !u.is_null()).map(|u| u.as_str().and_then(|u| super::buckets::unit(u).and_then(|u| u.add(0, 1)).or_else(|| super::buckets::duration(u))).ok_or_else(|| EsError::bad(format!("failed to parse setting [unit] with value [{u}] as a time value: unit is missing or unrecognized")))).transpose()?;
                let keys: Vec<f64> = buckets.iter().map(|(_, b)| b["key"].as_f64().unwrap_or(0.0)).collect();
                if unit.is_some() && kind == "histogram" { return Err(EsError::bad(format!("[unit] in [{}] is only for a [date_histogram]", p.name))) }
                for i in 1..values.len() {
                    if there[i].is_none() || there[i - 1].is_none() { continue }
                    let d = values[i] - values[i - 1];
                    let mut out = p.result("derivative", d, typed);
                    if let Some(u) = unit && keys[i] > keys[i - 1] { let n = d / ((keys[i] - keys[i - 1]) / u as f64); out["normalized_value"] = if n.is_finite() { json!(n) } else { Value::Null }; if let Some(s) = p.shown.as_ref().filter(|_| n.is_finite()) { out["normalized_value_as_string"] = json!(s.text(n)) } }
                    buckets[i].1[p.name] = out;
                }
            }
            _ => {
                let some: Vec<f64> = values.iter().copied().filter(|v| !v.is_nan()).collect();
                let (sum, n) = (some.iter().sum::<f64>(), some.len() as f64);
                // The largest starts out as the smallest number above 0, as it does there.
                let (min, max, mean) = (some.iter().copied().fold(f64::INFINITY, f64::min), some.iter().copied().fold(f64::from_bits(1), f64::max), sum / n);
                let spread = (some.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / n).sqrt();
                let powers: f64 = some.iter().map(|v| v.exp()).sum();
                for v in &mut values { *v = match p.body["method"].as_str().unwrap_or_default() { "rescale_0_1" => (*v - min) / (max - min), "rescale_0_100" => 100.0 * (*v - min) / (max - min), "mean" => (*v - mean) / (max - min), "z-score" => (*v - mean) / spread, "percent_of_sum" => *v / sum, _ => v.exp() / powers } }
                for (i, v) in values.iter().enumerate() { buckets[i].1[p.name] = p.result("simple_value", *v, typed) }
            }
        }
    }
    Ok(buckets)
}
impl Pipe<'_> {
    /// What a script makes of the numbers in each bucket: another one, or whether the bucket stays.
    fn scripted(&self, buckets: Vec<(String, Value)>, kind: &str, typed: bool) -> Res<Vec<(String, Value)>> {
        let select = self.kind == "bucket_selector";
        let script = self.script(if select { Context::Select } else { Context::Bucket })?;
        let mut out = Vec::with_capacity(buckets.len());
        'each: for (name, mut b) in buckets {
            for (k, path) in &self.given {
                let v = self.number(&b, path, kind)?;
                // One that's worked out has to have all its numbers, unless zeros take the place of those that aren't there.
                if !select && self.gap != Gap::Zeros && v.is_none_or(f64::is_nan) { out.push((name, b)); continue 'each }
                script.give(k, v.map_or(V::Null, V::Double));
            }
            let made = script.run(0.0, &[])?;
            if select { if made.bool().unwrap_or(false) { out.push((name, b)) } continue }
            if !matches!(made, V::Null) { b[self.name] = self.result("simple_value", made.double().map_err(|t| EsError::bad(t.why))?, typed) }
            out.push((name, b));
        }
        Ok(out)
    }
    fn sort(&self, buckets: Vec<(String, Value)>, kind: &str) -> Res<Vec<(String, Value)>> {
        #[derive(Clone)]
        enum By { None, Number(f64), Key(Value) }
        let sorts = self.sorts()?;
        let mut all = vec![];
        for b in buckets {
            let by = sorts.iter().map(|(path, _)| Ok(if *path == "_key" { By::Key(b.1["key"].clone()) } else { self.number(&b.1, path, kind)?.filter(|v| !v.is_nan()).map_or(By::None, By::Number) })).collect::<Res<Vec<By>>>()?;
            // One without any of the numbers is left out, unless it should count as having them. It still comes last.
            if sorts.is_empty() || self.gap == Gap::Zeros || by.iter().any(|b| !matches!(b, By::None)) { all.push((by, b)) }
        }
        all.sort_by(|(a, _), (b, _)| {
            for ((x, y), (_, desc)) in a.iter().zip(b).zip(&sorts) {
                let o = match (x, y) {
                    (By::None, By::None) => continue,
                    (By::None, _) => return Ordering::Greater,
                    (_, By::None) => return Ordering::Less,
                    (By::Number(x), By::Number(y)) => x.total_cmp(y),
                    (By::Key(x), By::Key(y)) => match (x.as_str(), y.as_str()) { (Some(x), Some(y)) => x.cmp(y), _ => x.as_f64().unwrap_or(0.0).total_cmp(&y.as_f64().unwrap_or(0.0)) },
                    _ => Ordering::Equal,
                };
                if o.is_ne() { return if *desc { o.reverse() } else { o } }
            }
            Ordering::Equal
        });
        let get = |k: &str| self.body.get(k).and_then(number).map(|n| n as usize);
        Ok(all.into_iter().map(|b| b.1).skip(get("from").unwrap_or(0)).take(get("size").unwrap_or(usize::MAX)).collect())
    }
}
