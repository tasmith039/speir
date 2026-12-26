//! `_search`: run a query once in each index, keeping the best hits by score or by fields, and the matches for
//! aggregations. Each index scores its own records, as Elasticsearch does, and then their hits are put in one order.
use crate::aggs;
use crate::columns::{Words, f64_key, i64_key, key_f64, keys, scale};
use crate::dates::{self, Format};
use crate::docs::Docs;
use crate::error::{EsError, Res};
use crate::fields::{About, Fetch, single};
use crate::geo::{self, Point, in_unit};
use crate::highlight::{Highlight, Ready};
use crate::index::{Found, Index, needs_routing, words};
use crate::mapping::{self, FieldDef, Kind, Mapping, Precision, Type, signed, unsigned};
use crate::marks::Mark;
use crate::near::{Around, Before, Knn, together};
use crate::nested::{Objects, Test};
use crate::late::{Each, Late, When};
use crate::painless::V;
use crate::query::{Ctx, Q, constant, is_never};
use crate::runtime::{self, Maker, Making, Place};
use crate::score::Failed;
use crate::scripts::hits::Working;
use crate::scripts::queries::Tried;
use crate::scripts::{Context, Mine, Runner};
use serde_json::{Map, Value, json};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet};
use std::sync::Arc;
use tantivy::collector::{Collector, SegmentCollector};
use tantivy::columnar::Column;
use tantivy::query::{BooleanQuery, EnableScoring, Explanation, Occur, Query, Scorer, Weight};
use tantivy::{DocAddress, DocId, DocSet, Score, Searcher, SegmentOrdinal, SegmentReader, TERMINATED};

mod inner;
mod retrievers;
mod source;
mod top;
pub use inner::Inner;
pub use source::SourceFilter;
pub use inner::object_alone;
pub use top::{Counted, each_score, top_by, top_hits};

/// Matching records per segment, in order.
pub type Matches = Vec<Docs>;

#[derive(Clone, Debug)]
struct SortField { by: By, desc: bool, missing: Miss, pick: Pick, out: Out, nested: Option<Arc<Whose>> }
impl SortField {
    /// Whether it takes the score of a record.
    fn scored(&self) -> bool { match &self.by { By::Score => true, By::Script(t, _) => t.scored(), _ => false } }
    fn order(by: By) -> Self { SortField { by, desc: false, missing: Miss::Last, pick: Pick::Min, out: Out::Raw, nested: None } }
}
/// Which objects of a nested field have the values that count: the slots with their numbers and how many there are, and a test.
#[derive(Debug)]
struct Whose { objects: String, count: Option<String>, test: Option<Test> }
struct Only { objects: Column<i64>, test: Option<Objects> }
impl Only {
    /// Whether the object that a record's value is of counts, given the place of the value.
    fn has(&self, doc: DocId, i: usize) -> bool { self.objects.values_for_doc(doc).nth(i).is_some_and(|o| self.test.as_ref().is_none_or(|t| t.score(doc, o).is_some())) }
}
/// Where to measure from, and how.
#[derive(Debug)]
struct Far { slot: String, from: Vec<Point>, plane: bool, unit: f64 }
impl Far { fn to(&self, code: i64) -> impl Iterator<Item = u64> + '_ { let p = Point::of(code); self.from.iter().map(move |o| f64_key(in_unit(if self.plane { geo::flat(*o, p) } else { geo::distance(*o, p) }, self.unit))) } }
#[derive(Clone, Debug)]
enum By {
    Score, Doc, Number(String, Option<f64>), Text(Arc<FieldDef>, String), Nothing,
    /// Where a record is stored. Only means something while nothing changes, as in a scroll.
    Place,
    /// How far a field's points are from others.
    Far(Arc<Far>),
    /// A field of the objects being sorted, and the slot that says which object each value is of.
    Within(Box<By>, String),
    /// What a script makes of a record: a number, or text.
    Script(Arc<Tried>, bool),
    /// The values of a runtime field, or how far they are from others.
    Made(Arc<ByMade>),
}
#[derive(Debug)]
struct ByMade { f: Arc<FieldDef>, place: Place, failed: Failed, far: Option<Arc<Far>> }
/// Where a record without a value goes. For numbers that's always a number, such as the largest one there is.
#[derive(Clone, Debug)]
enum Miss { First, Last, Number(u64), Word(String) }
/// Which of a record's values counts, or what is made of them.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Pick { Min, Max, Sum, Avg, Median }
#[derive(Clone, Debug, PartialEq)]
enum Out { Score, Raw, Int, Small, Flag, Unsigned, Float, Single, Text, Ip, Date { formats: Vec<Format>, nanos: bool, shown: bool } }

/// A sort value that can be compared between segments. `rank` puts records with no value first or last.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key { rank: u8, value: KeyValue }
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum KeyValue { None, Number(u64), Text(String) }

fn key_i64(k: u64) -> i64 { (k ^ (1 << 63)) as i64 }
/// Rounds halves up, as Java does.
fn round(v: f64) -> i64 { (v + 0.5).floor() as i64 }

/// How a type's values come out, and its smallest and largest number.
fn numbers(ty: &Type) -> (Out, u64, u64) {
    let ints = |out| (out, i64_key(i64::MIN), i64_key(i64::MAX));
    let floats = |out| (out, f64_key(f64::NEG_INFINITY), f64_key(f64::INFINITY));
    match ty {
        Type::Float(Precision::Single | Precision::Half) => floats(Out::Single),
        Type::Float(_) => floats(Out::Float),
        Type::Unsigned => ints(Out::Unsigned),
        Type::Int { name: "long", .. } => ints(Out::Int),
        Type::Int { .. } => (Out::Small, i64_key(i32::MIN as i64), i64_key(i32::MAX as i64)),
        Type::Date(f) => ints(Out::Date { formats: f.clone(), nanos: false, shown: false }),
        Type::DateNanos(f) => (Out::Date { formats: f.clone(), nanos: true, shown: false }, i64_key(0), i64_key(i64::MAX)),
        Type::Bool => ints(Out::Flag),
        _ => ints(Out::Int),
    }
}

/// `within`: the nested field whose objects are being sorted, if it isn't records.
fn parse_sort(v: Option<&Value>, ctx: &Ctx, within: Option<&str>) -> Res<Vec<SortField>> {
    let mut out = sort_fields(v, ctx, within)?;
    // Sorting by score alone is the default order.
    if let [SortField { by: By::Score, desc: true, .. }] = out.as_slice() { out.clear() }
    Ok(out)
}
/// The [nested] part of a sort.
fn whose(v: Option<&Value>, f: Option<&FieldDef>, name: &str, ctx: &Ctx, within: Option<&str>) -> Res<Option<Whose>> {
    let Some(v) = v.filter(|v| !v.is_null()) else {
        if let Some(f) = f && let Some(n) = &f.nested && within.is_none() { return Err(EsError::new(400, "query_shard_exception", format!("it is mandatory to set the [nested] context on the nested sort field: [{n}.{}].", name.rsplit('.').next().unwrap_or(name)))) }
        return Ok(None)
    };
    let o = v.as_object().ok_or_else(|| EsError::parse("[nested] in [sort] must be an object"))?;
    if within.is_some() { return Err(EsError::unsupported("[nested] in the [sort] of objects")) }
    if let Some(k) = o.keys().find(|k| !["path", "filter"].contains(&k.as_str())) { return Err(EsError::unsupported(format!("[{k}] in [nested] in [sort]"))) }
    let path = o.get("path").and_then(Value::as_str).ok_or_else(|| EsError::bad("[nested] in [sort] needs a [path]"))?;
    if !ctx.mapping.is_nested(path) { return Err(EsError::new(400, "query_shard_exception", format!("[nested] failed to find nested object under path [{path}]"))) }
    let test = o.get("filter").filter(|f| !f.is_null()).map(|q| ctx.test(path, q)).transpose()?;
    let objects = f.filter(|f| f.nested.as_deref() == Some(path)).and_then(|f| ctx.mapping.objects_slot(f)).unwrap_or_default().to_string();
    Ok(Some(Whose { objects, count: ctx.mapping.count_slot(path).map(str::to_string), test }))
}
/// `_geo_distance`: how far the points of a field are.
fn sort_by_distance(o: &Map<String, Value>, ctx: &Ctx, within: Option<&str>) -> Res<SortField> {
    const OPTIONS: [&str; 7] = ["order", "mode", "unit", "distance_type", "validation_method", "ignore_unmapped", "nested"];
    let mut fields = o.iter().filter(|(k, _)| !OPTIONS.contains(&k.as_str()));
    let (name, at) = fields.next().ok_or_else(|| EsError::bad("Geo distance sorting needs at least one point."))?;
    if let Some((other, _)) = fields.next() { return Err(EsError::parse(format!("Trying to reset fieldName to [{other}], already set to [{name}]."))) }
    let word = |k: &str| o.get(k).filter(|v| !v.is_null()).map(|v| v.as_str().unwrap_or_default().to_lowercase());
    let desc = match word("order").as_deref() { None | Some("asc") => false, Some("desc") => true, Some(s) => return Err(EsError::bad(format!("Unknown SortOrder [{s}]"))) };
    let pick = match word("mode").as_deref() { None => if desc { Pick::Max } else { Pick::Min }, Some("min") => Pick::Min, Some("max") => Pick::Max, Some("avg") => Pick::Avg, Some("median") => Pick::Median, Some("sum") => return Err(EsError::bad("sort_mode [sum] isn't supported for sorting by geo distance")), Some(s) => return Err(EsError::bad(format!("Unknown SortMode [{s}]"))) };
    let plane = match word("distance_type").as_deref() { None | Some("arc") => false, Some("plane") => true, Some(s) => return Err(EsError::bad(format!("No geo distance for [{s}]"))) };
    let unit = o.get("unit").map_or(Ok(1.0), |u| geo::unit(u.as_str().unwrap_or_default()))?;
    let strict = geo::Strict::parse(o)?;
    let ignore = o.get("ignore_unmapped").is_some_and(|v| v == true || v == "true");
    let mut from: Vec<Point> = geo::points(at, true).into_iter().filter_map(Result::transpose).collect::<Res<_>>()?;
    if from.is_empty() { return Err(EsError::bad("Geo distance sorting needs at least one point.")) }
    if strict == geo::Strict::Coerce { for p in &mut from { *p = p.around() } }
    if let Some(p) = from.iter().find(|p| !p.valid()) { return Err(if strict == geo::Strict::Ignore { EsError::unsupported("points that aren't on the map in [_geo_distance]") } else { EsError::new(400, "parse_exception", format!("{} for [GeoDistanceSort] for field [{name}].", p.off_the_map(""))) }) }
    let f = ctx.mapping.field(name);
    let nested = whose(o.get("nested"), f.as_deref(), name, ctx, within)?.map(Arc::new);
    let by = match &f {
        None if ignore => By::Nothing,
        None => return Err(EsError::bad(format!("failed to find mapper for [{name}] for geo distance based sort")).alone()),
        Some(f) if !matches!(f.ty, Type::Point { .. }) => return Err(EsError::bad(format!("unable to apply geo distance sort to field [{name}] of type [{}]", f.type_name())).alone()),
        Some(_) if within.is_some() => return Err(EsError::unsupported("[_geo_distance] in the [sort] of objects")),
        Some(f) if f.made.is_some() && nested.is_some() => return Err(runtime::inside_nested(f)),
        Some(f) => {
            // (The shortest way it takes for these is never the plane one.)
            let plane = plane && !(unit == 1.0 && !desc && pick == Pick::Min && from.len() == 1 && nested.is_none());
            let far = |slot: &str| Arc::new(Far { slot: slot.into(), from, plane, unit });
            if f.made.is_some() { ctx.by_made(f, Some(far(""))) } else { By::Far(far(f.values()?)) }
        }
    };
    if nested.is_some() && pick == Pick::Median { return Err(EsError::unsupported("[mode: median] in [sort] together with [nested]")) }
    Ok(SortField { by, desc, missing: Miss::Number(f64_key(f64::INFINITY)), pick, out: Out::Float, nested })
}
/// `_script`: what a script makes of each record.
fn sort_by_script(o: &Map<String, Value>, ctx: &Ctx, within: Option<&str>) -> Res<SortField> {
    let wrong = |why: String| EsError::new(400, "x_content_parse_exception", why);
    if let Some(k) = o.keys().find(|k| !["script", "type", "order", "mode", "nested"].contains(&k.as_str())) { return Err(wrong(format!("[_script] unknown field [{k}]"))) }
    let missing: Vec<&str> = ["script", "type"].into_iter().filter(|k| !o.contains_key(*k)).collect();
    if !missing.is_empty() { return Err(EsError::bad(format!("Required [{}]", missing.join(", ")))) }
    let word = |k: &str| o.get(k).filter(|v| !v.is_null()).map(|v| v.as_str().unwrap_or_default().to_lowercase());
    let text = match word("type").as_deref() { Some("number") => false, Some("string") => true, Some("version") => return Err(EsError::unsupported("[type: version] in [_script] in [sort]")), s => return Err(wrong("[_script] failed to parse field [type]".into()).with(json!({"caused_by": EsError::bad(format!("Unknown ScriptSortType [{}]", s.unwrap_or_default())).body()}))) };
    let desc = match word("order").as_deref() { None | Some("asc") => false, Some("desc") => true, Some(s) => return Err(EsError::bad(format!("Unknown SortOrder [{s}]"))) };
    let pick = match word("mode").as_deref() { None => if desc { Pick::Max } else { Pick::Min }, Some("min") => Pick::Min, Some("max") => Pick::Max, Some(m @ ("sum" | "avg" | "median")) if text => return Err(EsError::bad(format!("script sort of type [string] doesn't support mode [{m}]"))), Some("sum") => Pick::Sum, Some("avg") => Pick::Avg, Some("median") => Pick::Median, Some(s) => return Err(EsError::bad(format!("Unknown SortMode [{s}]"))) };
    let mut nested = whose(o.get("nested"), None, "", ctx, within)?;
    let path = match (&nested, within) { (Some(_), _) => o["nested"]["path"].as_str(), (_, w) => w };
    if let Some(n) = &mut nested {
        if text { return Err(EsError::unsupported("[nested] in [_script] in [sort] with [type: string]")) }
        if n.test.is_none() { n.test = Some(ctx.test(path.unwrap_or_default(), &json!({"match_all": {}}))?) }
    }
    let tried = ctx.sorting(&o["script"], if text { Context::SortText } else { Context::SortNumber }, path)?;
    Ok(SortField { by: By::Script(tried, text), desc, missing: if text { Miss::Last } else { Miss::Number(f64_key(f64::MAX)) }, pick, out: if text { Out::Text } else { Out::Float }, nested: nested.map(Arc::new) })
}
impl Ctx<'_> { fn by_made(&self, f: &Arc<FieldDef>, far: Option<Arc<Far>>) -> By { By::Made(Arc::new(ByMade { f: f.clone(), place: self.making(), failed: self.failed.clone(), far })) } }
fn sort_fields(v: Option<&Value>, ctx: &Ctx, within: Option<&str>) -> Res<Vec<SortField>> {
    let (index, m) = (ctx.index.name.as_str(), ctx.mapping);
    let list: Vec<&Value> = match v { None | Some(Value::Null) => return Ok(vec![]), Some(Value::Array(a)) => a.iter().collect(), Some(one) => vec![one] };
    let mut out = vec![];
    for item in list {
        let (name, opts) = match item {
            Value::String(s) => (s.as_str(), json!({})),
            Value::Object(o) if o.len() == 1 => { let (k, v) = o.iter().next().unwrap(); (k.as_str(), match v { Value::String(s) => json!({"order": s}), Value::Object(_) => v.clone(), _ => return Err(EsError::parse(format!("malformed [sort] on [{k}]"))) }) }
            _ => return Err(EsError::parse("malformed [sort]: use \"field\", {\"field\": \"asc\"} or {\"field\": {\"order\": …}}")),
        };
        if let "_geo_distance" | "_geoDistance" = name { out.push(sort_by_distance(opts.as_object().unwrap(), ctx, within)?); continue }
        if name == "_script" && item.is_object() { out.push(sort_by_script(opts.as_object().unwrap(), ctx, within)?); continue }
        for k in opts.as_object().unwrap().keys() { if !["order", "missing", "unmapped_type", "mode", "format", "nested"].contains(&k.as_str()) { return Err(EsError::unsupported(format!("[{k}] in [sort]"))) } }
        let desc = match opts["order"].as_str().map(str::to_lowercase).as_deref() { None => name == "_score", Some("asc") => false, Some("desc") => true, Some(o) => return Err(EsError::parse(format!("unknown sort order [{o}]"))) };
        let pick = match opts.get("mode").map(|m| m.as_str().unwrap_or_default().to_lowercase()).as_deref() { None => if desc { Pick::Max } else { Pick::Min }, Some("min") => Pick::Min, Some("max") => Pick::Max, Some("sum") => Pick::Sum, Some("avg") => Pick::Avg, Some("median") => Pick::Median, Some(o) => return Err(EsError::bad(format!("Unknown SortMode [{o}]"))) };
        if let "_score" | "_doc" | "_shard_doc" = name {
            if let Some(k) = opts.as_object().unwrap().keys().find(|k| *k != "order") { return Err(EsError::parse(format!("[{k}] in [sort] on [{name}]"))) }
            out.push(if name == "_score" { SortField { by: By::Score, desc, missing: Miss::Last, pick, out: Out::Score, nested: None } } else { SortField { desc, ..SortField::order(By::Doc) } });
            continue;
        }
        // Every record of an index has the same one, so it's like a field that no record has.
        if name == mapping::INDEX { out.push(SortField { by: By::Nothing, desc, missing: Miss::Word(index.into()), pick, out: Out::Text, nested: None }); continue }
        if name == mapping::ID { return Err(EsError::bad("Fielddata access on the _id field is disallowed")) }
        let field = if name == mapping::SEQ { None } else { m.valued(name) };
        let nested = whose(opts.get("nested"), field.as_deref(), name, ctx, within)?;
        if nested.is_some() && pick == Pick::Median { return Err(EsError::unsupported("[mode: median] in [sort] together with [nested]")) }
        let (by, ty) = match &field {
            _ if name == mapping::SEQ => (By::Number(mapping::SEQ.into(), None), None),
            Some(f) => {
                if f.made.is_some() && (within.is_some() || nested.is_some()) { return Err(runtime::inside_nested(f)) }
                match f.ty { Type::Point { .. } if f.made.is_some() => return Err(EsError::bad("can't sort on geo_point field without using specific sorting feature, like geo_distance").alone()), Type::Point { .. } | Type::Shape { .. } => return Err(EsError::bad("can't sort on geo_point or point field without using specific sorting feature, like geo_distance").alone()), Type::Range(_) => return Err(EsError::bad(format!("Sorting by range field [{name}] is not supported")).alone()), Type::Vector(_) => return Err(EsError::bad(format!("Field [{}] of type [dense_vector] doesn't support sort", f.path)).alone()), _ => {} }
                let slot = if f.made.is_some() { String::new() } else { (if within.is_some() || nested.is_some() { f.values() } else { f.column() })?.to_string() };
                let by = if f.made.is_some() { ctx.by_made(f, None) } else if f.kind() == Kind::Keyword { By::Text(f.clone(), slot) } else { By::Number(slot, scale(&f.ty)) };
                (match m.objects_slot(f) { Some(o) if within.is_some() && f.nested.as_deref() == within => By::Within(by.into(), o.into()), _ if within.is_some() => By::Nothing, _ => by }, Some(f.ty.clone()))
            }
            None => match opts["unmapped_type"].as_str() {
                Some(t) => { let mut def = json!({"type": t}); if t == "scaled_float" { def["scaling_factor"] = json!(1) } let made = Mapping::create(Some(&json!({"properties": {"x": def}})), None)?; let f = made.own("x").expect("just made"); f.column()?; (By::Nothing, Some(f.ty.clone())) }
                None => return Err(EsError::new(400, "query_shard_exception", format!("No mapping found for [{name}] in order to sort on"))),
            },
        };
        let first = match opts.get("missing") { None => Some(false), Some(v) if v == "_last" => Some(false), Some(v) if v == "_first" => Some(true), Some(_) => None };
        let text = |ty: &Type| matches!(ty, Type::Keyword { .. } | Type::Flattened { .. } | Type::Ip);
        let mut field = match &ty {
            None => SortField { by, desc, missing: Miss::Last, pick, out: Out::Raw, nested: None },
            Some(t) if text(t) => {
                if ![Pick::Min, Pick::Max].contains(&pick) { return Err(EsError::bad(format!("we only support MIN, MAX as sort modes on keywords, such as [{name}]"))) }
                if *t == Type::Ip && first.is_none() { return Err(EsError::bad("addr is of illegal length").alone()) }
                SortField { by, desc, pick, nested: None, out: if *t == Type::Ip { Out::Ip } else { Out::Text }, missing: match first { Some(true) => Miss::First, Some(false) => Miss::Last, None => Miss::Word(mapping::plain_text(&opts["missing"]).ok_or_else(|| EsError::parse("bad [missing] in [sort]"))?) } }
            }
            Some(t) => {
                let (out, min, max) = numbers(t);
                if *t == Type::Unsigned && ![Pick::Min, Pick::Max].contains(&pick) { return Err(EsError::unsupported(format!("sorting by the sum, average or median of [{name}], an unsigned_long"))) }
                let missing = Miss::Number(match first { Some(first) => if first == desc { max } else { min }, None => after_number(&opts["missing"], &out, false).ok_or_else(|| EsError::bad(format!("For input string: {}, as the [missing] value of [{name}]", opts["missing"])))? });
                SortField { by, desc, missing, pick, out, nested: None }
            }
        };
        // Nothing in the objects of another nested field, or in none, is of this one.
        if nested.as_ref().is_some_and(|n| n.objects.is_empty()) { field.by = By::Nothing }
        field.nested = nested.map(Arc::new);
        if let Some(f) = opts.get("format").filter(|f| !f.is_null()) {
            let Out::Date { formats, shown, .. } = &mut field.out else { if field.out == Out::Ip { return Err(EsError::bad(format!("Field [{name}] of type [ip] does not support custom formats")).alone()) } return Err(EsError::unsupported(format!("[format] in [sort] on [{name}], which isn't a date"))) };
            (*formats, *shown) = (dates::parse_formats(f.as_str())?, true);
        }
        out.push(field);
    }
    Ok(out)
}

/// Whether a sort has [_shard_doc] in it, which stands for where a record is stored.
fn names_shard_doc(v: Option<&Value>) -> bool {
    let is = |v: &Value| v == "_shard_doc" || v.get("_shard_doc").is_some();
    v.is_some_and(|v| v.as_array().map_or_else(|| is(v), |a| a.iter().any(is)))
}

/// A number from a request as a sort key. Those that are too large become the largest: JavaScript can't write that one.
fn after_number(v: &Value, out: &Out, dates_too: bool) -> Option<u64> {
    let int = |v: &Value| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)).or_else(|| { let s = v.as_str()?; s.parse().ok().or_else(|| Some(s.trim().parse::<f64>().ok()? as i64)) });
    let huge = v.as_u64().is_some_and(|n| n > i64::MAX as u64);
    Some(match out {
        Out::Score => u64::from((v.as_f64()? as f32).to_bits()),
        Out::Raw | Out::Text | Out::Ip => v.as_u64()?,
        Out::Int => i64_key(int(v)?),
        // The last value over several indexes can be from one where the field has larger numbers. As text, that's an error.
        Out::Small | Out::Flag | Out::Date { .. } if huge => return None,
        Out::Flag => i64_key(match v { Value::Bool(b) => *b as i64, Value::String(s) => s.parse::<bool>().ok()? as i64, v => int(v)? }),
        Out::Small => i64_key(match v { Value::String(s) => s.parse::<i32>().ok()? as i64, v => int(v)?.clamp(i32::MIN as i64, i32::MAX as i64) }),
        Out::Unsigned => i64_key(unsigned(v.as_u64().or_else(|| v.as_str()?.parse().ok())?)),
        Out::Float => f64_key(match v.as_str() { Some("Infinity") => f64::INFINITY, Some("-Infinity") => f64::NEG_INFINITY, Some(s) => s.trim().parse().ok()?, None => v.as_f64()? }),
        Out::Single => f64_key(key_f64(after_number(v, &Out::Float, false)?) as f32 as f64),
        Out::Date { formats, nanos, .. } => match v { Value::String(s) if dates_too => { let m = dates::parse(s, formats)?; i64_key(if *nanos { m.epoch_nanos()? } else { m.ms }) } v => i64_key(int(v)?) },
    })
}
fn parse_after(v: &Value, sort: &[SortField]) -> Res<Vec<Key>> {
    let vals = v.as_array().ok_or_else(|| EsError::parse("[search_after] must be an array"))?;
    if sort.is_empty() { return Err(EsError::bad("Sort must contain at least one field.")) }
    if vals.len() != sort.len() { return Err(EsError::bad(format!("search_after has {} value(s) but sort has {}.", vals.len(), sort.len()))) }
    vals.iter().zip(sort).enumerate().map(|(i, (v, s))| {
        let bad = || EsError::bad(if let Out::Date { .. } = s.out { format!("failed to parse date field [{v}] in [search_after]") } else { format!("Failed to parse search_after value for field {}: {v}", i + 1) }).alone();
        if v.is_null() { return Ok(match s.missing { Miss::Number(n) => Key { rank: 1, value: KeyValue::Number(n) }, Miss::First => Key { rank: 0, value: KeyValue::None }, _ => Key { rank: 2, value: KeyValue::None } }) }
        Ok(Key { rank: 1, value: if s.out == Out::Ip { KeyValue::Text(crate::ip::word(crate::ip::parse(&mapping::plain_text(v).ok_or_else(bad)?).map_err(EsError::alone)?)) } else if s.out == Out::Text { KeyValue::Text(mapping::plain_text(v).ok_or_else(bad)?) } else { KeyValue::Number(after_number(v, &s.out, true).ok_or_else(bad)?) } })
    }).collect()
}

struct Collect { sort: Vec<SortField>, bases: Vec<u64>, limit: usize, after: Option<Vec<Key>>, keep_all: bool, need_score: bool, min_score: Option<f32>, group: Option<By> }

enum Source {
    Score, Number(Column<u64>), Text(Words, u64), Place(u64), Far(Column<i64>, Arc<Far>), Nothing,
    Script(ByScript, bool),
    /// Only there until its values are made, and a column of them stands here.
    Made(Mine<Maker>),
    /// The texts that a script gave for the records of a segment, in order, and which one each record has.
    Said(Vec<String>, HashMap<DocId, u64>),
}
/// A script that's sorted by, and the objects it's run for if it isn't run for records.
struct ByScript { of: Mine<Runner>, tried: Arc<Tried>, objects: Option<Objects> }
impl ByScript {
    fn one(&self, doc: DocId, object: i64, score: Score) -> Option<V> {
        if self.tried.stopped() { return None }
        self.of.on(doc, object, f64::from(score), &[]).map_err(|e| self.tried.fail(e)).ok()
    }
    fn numbers(&self, doc: DocId, score: Score) -> Vec<u64> {
        let key = |object| if let Some(V::Double(n)) = self.one(doc, object, score) { Some(f64_key(n)) } else { None };
        match &self.objects { None => key(0).into_iter().collect(), Some(o) => o.of(doc).filter_map(|(o, _)| key(o)).collect() }
    }
    fn text(&self, doc: DocId, score: Score) -> Option<String> { if let Some(V::Str(s)) = self.one(doc, 0, score) { Some(s.to_string()) } else { None } }
}
struct SegCollect {
    /// With a script that gives text, or a runtime field, the place of a record is only known when they've all been seen: until then they wait here,
    /// with where the previous page ended.
    waiting: Option<(Vec<(DocId, Score)>, Option<Vec<Key>>)>,
    sources: Vec<(Source, SortField, Option<Only>)>,
    after: Option<Vec<u128>>,
    limit: usize,
    heap: BinaryHeap<(Vec<u128>, DocId, u32)>,
    scratch: Vec<u128>,
    total: u64,
    matches: Option<Docs>,
    min_score: Option<f32>,
    max_score: f32,
    segment: SegmentOrdinal,
    seq: Column<u64>,
    groups: Option<Groups>,
    /// How many records the segment has.
    records: u32,
}
/// `collapse`: the best record for each value of a field, for as many values as there are hits to show.
struct Groups { source: Source, best: BTreeMap<Vec<u128>, (DocId, u32, Option<u64>)>, places: HashMap<Option<u64>, Vec<u128>>, many: Option<DocId> }
struct Hit {
    keys: Vec<Key>,
    /// As this hit's index has them, if `keys` had to be changed to compare them with those of other indexes.
    own: Option<Vec<Key>>,
    addr: DocAddress, score: f32, seq: u64, group: Option<KeyValue>,
}
impl Hit { fn new(keys: Vec<Key>, addr: DocAddress, score: f32, seq: u64, group: Option<KeyValue>) -> Self { Hit { keys, own: None, addr, score, seq, group } } }
struct SegFruit { hits: Vec<Hit>, total: u64, matches: Option<Docs>, max_score: f32, segment: SegmentOrdinal, many: Option<DocId> }

/// Where each segment's records begin among all those that are searched, numbered as Elasticsearch does: the index, and then the record in it.
fn bases(searcher: &Searcher, index: usize) -> Vec<u64> {
    let mut next = (index as u64) << 32;
    searcher.segment_readers().iter().map(|r| { let from = next; next += u64::from(r.max_doc()); from }).collect()
}

/// Order-preserving code inside one segment: the missing rank, then the value, inverted for descending.
fn code(rank: u8, value: u64, desc: bool) -> u128 { (rank as u128) << 64 | (if desc { !value } else { value }) as u128 }

impl SegCollect {
    #[inline]
    fn add(&mut self, doc: DocId, score: Score) {
        if self.min_score.is_some_and(|m| score < m) { return }
        self.total += 1;
        if let Some(m) = &mut self.matches { m.push(doc) }
        if self.limit == 0 { return }
        if score > self.max_score { self.max_score = score }
        self.scratch.clear();
        if self.sources.is_empty() { self.scratch.push(!(score.to_bits() as u128)); }
        for (src, s, only) in &self.sources {
            let mine = |i: usize| only.as_ref().is_none_or(|o| o.has(doc, i));
            let v = match src {
                Source::Far(c, far) => choose(c.values_for_doc(doc).enumerate().filter(|(i, _)| mine(*i)).flat_map(|(_, code)| far.to(code)).collect(), s),
                Source::Number(c) if only.is_some() => choose(c.values_for_doc(doc).enumerate().filter(|(i, _)| mine(*i)).map(|(_, v)| v).collect(), s),
                Source::Text(c, _) if only.is_some() => { let of = c.of(doc).enumerate().filter(|(i, _)| mine(*i)).map(|(_, o)| o); if s.pick == Pick::Max { of.max() } else { of.min() }.map(|o| o * 2 + 1) }
                Source::Script(w, _) => choose(w.numbers(doc, score), s),
                Source::Said(_, of) => of.get(&doc).map(|o| o * 2 + 1),
                Source::Score => Some(score.to_bits() as u64),
                Source::Place(base) => Some(base + u64::from(doc)),
                Source::Number(c) => pick(c, doc, s),
                Source::Text(c, _) => if s.pick == Pick::Max { c.of(doc).max() } else { c.of(doc).min() }.map(|o| o * 2 + 1),
                Source::Nothing | Source::Made(_) => None,
            };
            self.scratch.push(match (v, &s.missing, src) { (Some(v), ..) => code(1, v, s.desc), (_, Miss::Number(v), _) | (_, Miss::Word(_), Source::Text(_, v)) => code(1, *v, s.desc), (_, Miss::First, _) => code(0, 0, false), (_, Miss::Word(_), _) => code(1, 0, false), _ => code(2, 0, false) });
        }
        if self.after.as_ref().is_some_and(|a| self.scratch <= *a) { return }
        if let Some(g) = &mut self.groups {
            let mut values: Box<dyn Iterator<Item = u64>> = match &g.source { Source::Number(c) => Box::new(c.values_for_doc(doc)), Source::Text(c, _) => Box::new(c.of(doc)), _ => Box::new(std::iter::empty()) };
            let value = values.next();
            if values.next().is_some() { g.many.get_or_insert(doc); }
            drop(values);
            self.scratch.push(self.seq.first(doc).unwrap_or(0) as u128);
            match g.places.get(&value) {
                Some(place) => { if self.scratch >= *place { return } g.best.remove(place); }
                None if g.best.len() == self.limit => {
                    let (last, (_, _, of)) = g.best.last_key_value().expect("the limit isn't 0");
                    if self.scratch >= *last { return }
                    g.places.remove(of);
                    g.best.pop_last();
                }
                None => {}
            }
            g.places.insert(value, self.scratch.clone());
            g.best.insert(self.scratch.clone(), (doc, score.to_bits(), value));
            return
        }
        let n = self.scratch.len();
        if self.heap.len() == self.limit && self.scratch[..] > self.heap.peek().unwrap().0[..n] { return }
        // Equal records keep the order they were written in, so paging stays put when files are merged.
        self.scratch.push(self.seq.first(doc).unwrap_or(0) as u128);
        if self.heap.len() == self.limit {
            if self.scratch >= self.heap.peek().unwrap().0 { return }
            self.heap.pop();
        }
        self.heap.push((self.scratch.clone(), doc, score.to_bits()));
    }
}
/// For a list of values, ascending sorts by the smallest and descending by the largest.
#[inline]
fn pick(c: &Column<u64>, doc: DocId, s: &SortField) -> Option<u64> {
    if !c.get_cardinality().is_multivalue() { return c.first(doc) }
    let v = c.values_for_doc(doc);
    if s.pick == Pick::Min { return v.min() }
    if s.pick == Pick::Max { return v.max() }
    choose(v.collect(), s)
}
/// The one of these values that counts, or what is made of them.
fn choose(mut v: Vec<u64>, s: &SortField) -> Option<u64> {
    if v.len() < 2 { return v.pop() }
    if s.pick == Pick::Min { return v.into_iter().min() }
    if s.pick == Pick::Max { return v.into_iter().max() }
    v.sort_unstable();
    let (n, middle) = (v.len() as f64, &v[(v.len() - 1) / 2..=v.len() / 2]);
    Some(if let Out::Float | Out::Single = s.out {
        let sum = |v: &[u64]| v.iter().map(|k| key_f64(*k)).sum::<f64>();
        let x = match s.pick { Pick::Sum => sum(&v), Pick::Avg => sum(&v) / n, _ => sum(middle) / middle.len() as f64 };
        f64_key(if s.out == Out::Single { x as f32 as f64 } else { x })
    } else {
        let sum = |v: &[u64]| v.iter().fold(0i64, |a, k| a.wrapping_add(key_i64(*k)));
        i64_key(match s.pick { Pick::Sum => sum(&v), Pick::Avg => round(sum(&v) as f64 / n), _ => if middle.len() == 1 { key_i64(middle[0]) } else { round(sum(middle) as f64 / 2.0) } })
    })
}

impl SegmentCollector for SegCollect {
    type Fruit = tantivy::Result<SegFruit>;
    fn collect(&mut self, doc: DocId, score: Score) {
        match &mut self.waiting { Some((all, _)) => if self.min_score.is_none_or(|m| score >= m) { all.push((doc, score)) }, None => self.add(doc, score) }
    }
    fn harvest(mut self) -> Self::Fruit {
        if let Some((all, after)) = self.waiting.take() {
            for (src, s, _) in &mut self.sources {
                if let (Source::Made(by), By::Made(m)) = (&*src, &s.by) {
                    // Once something is wrong there's no answer, whatever they'd be.
                    let col = if m.failed.get().is_some() { Ok(aggs::Col::Empty) } else { by.column(all.iter().map(|(d, _)| *d), self.records) };
                    *src = match (col.unwrap_or_else(|e| { m.failed.set(e); aggs::Col::Empty }), &m.far) {
                        (aggs::Col::Int(n, _), Some(far)) => Source::Far(n.column, far.clone()),
                        (aggs::Col::Int(n, _), None) => Source::Number(n.through(i64_key).column),
                        (aggs::Col::Float(n), _) => Source::Number(n.through(f64_key).column),
                        (aggs::Col::Text(w), _) => { let missing = if let Miss::Word(word) = &s.missing { place(&w, &m.f, word)? } else { 0 }; Source::Text(w, missing) }
                        _ => Source::Nothing,
                    };
                    continue
                }
                let Source::Script(w, true) = src else { continue };
                let said: Vec<(DocId, String)> = all.iter().filter_map(|(d, s)| Some((*d, w.text(*d, *s)?))).collect();
                let mut words: Vec<String> = said.iter().map(|s| s.1.clone()).collect();
                words.sort_unstable();
                words.dedup();
                let of = said.into_iter().map(|(d, t)| (d, words.binary_search(&t).expect("it's one of them") as u64)).collect();
                *src = Source::Said(words, of);
            }
            self.after = after.map(|a| edge(&a, &self.sources)).transpose()?;
            for (doc, score) in all { self.add(doc, score) }
        }
        let (sources, segment) = (self.sources, self.segment);
        let mut hits = vec![];
        let (best, group, many) = match self.groups { None => (self.heap.into_sorted_vec().into_iter().map(|(k, d, s)| (k, d, s, None)).collect::<Vec<_>>(), None, None), Some(g) => (g.best.into_iter().map(|(k, (d, s, v))| (k, d, s, v)).collect(), Some(g.source), g.many) };
        for (keys, doc, score, of) in best {
            let group = match (&group, of) { (None, _) => None, (Some(Source::Text(c, _)), Some(o)) => Some(KeyValue::Text(c.text(o)?)), (_, Some(n)) => Some(KeyValue::Number(n)), _ => Some(KeyValue::None) };
            let mut out = vec![];
            for (k, (src, s, _)) in keys.iter().zip(&sources) {
                let rank = (k >> 64) as u8;
                let raw = if s.desc { !(*k as u64) } else { *k as u64 };
                let value = match src { _ if rank != 1 => KeyValue::None, Source::Said(words, _) => KeyValue::Text(words[raw as usize / 2].clone()), Source::Text(c, _) => KeyValue::Text(match &s.missing { Miss::Word(w) if raw % 2 == 0 => w.clone(), _ => c.text(raw / 2)? }), _ if matches!(s.missing, Miss::Word(_)) => match &s.missing { Miss::Word(w) => KeyValue::Text(w.clone()), _ => KeyValue::None }, _ => KeyValue::Number(raw) };
                out.push(Key { rank, value });
            }
            hits.push(Hit::new(out, DocAddress::new(segment, doc), f32::from_bits(score), *keys.last().unwrap() as u64, group));
        }
        Ok(SegFruit { hits, total: self.total, matches: self.matches, max_score: self.max_score, segment, many })
    }
}

impl Collector for Collect {
    type Fruit = Vec<SegFruit>;
    type Child = SegCollect;
    fn requires_scoring(&self) -> bool { self.need_score }
    fn for_segment(&self, ord: SegmentOrdinal, reader: &SegmentReader) -> tantivy::Result<SegCollect> {
        let ff = reader.fast_fields();
        let seq = ff.u64(mapping::SEQ)?;
        let open = |by: &By, missing: &Miss| -> tantivy::Result<Source> {
            Ok(match by {
                By::Score => Source::Score,
                By::Doc => Source::Number(seq.clone()),
                By::Place => Source::Place(self.bases[ord as usize]),
                By::Made(m) => Source::Made(Mine::new(m.place.maker(&m.f, reader))),
                By::Nothing | By::Within(..) | By::Script(..) => Source::Nothing,
                By::Number(slot, scale) => keys(reader, slot, *scale)?.map_or(Source::Nothing, Source::Number),
                By::Far(far) => ff.column_opt(&far.slot)?.map_or(Source::Nothing, |c| Source::Far(c, far.clone())),
                By::Text(f, slot) => match Words::open(reader, f, slot)? { None => Source::Nothing, Some(w) => { let missing = if let Miss::Word(m) = missing { place(&w, f, m)? } else { 0 }; Source::Text(w, missing) } },
            })
        };
        let sources = self.sort.iter().map(|s| {
            if let By::Script(t, text) = &s.by {
                let objects = s.nested.as_ref().and_then(|w| Some((w.test.as_ref()?, w.count.as_deref()))).map(|(t, count)| Objects::open(t, count, reader)).transpose()?;
                return Ok((Source::Script(ByScript { of: Mine::new(t.runner(reader)), tried: t.clone(), objects }, *text), s.clone(), None))
            }
            let only = match &s.nested {
                Some(w) if !matches!(s.by, By::Nothing) => match ff.column_opt(&w.objects)? { Some(objects) => Some(Only { objects, test: w.test.as_ref().map(|t| Objects::open(t, w.count.as_deref(), reader)).transpose()? }), None => return Ok((Source::Nothing, s.clone(), None)) },
                _ => None,
            };
            Ok((open(&s.by, &s.missing)?, s.clone(), only))
        }).collect::<tantivy::Result<Vec<_>>>()?;
        let groups = self.group.as_ref().map(|by| tantivy::Result::Ok(Groups { source: open(by, &Miss::Last)?, best: BTreeMap::new(), places: HashMap::new(), many: None })).transpose()?;
        let waits = self.limit > 0 && sources.iter().any(|s| matches!(s.0, Source::Script(_, true) | Source::Made(_)));
        let after = self.after.as_ref().filter(|_| !waits).map(|keys| edge(keys, &sources)).transpose()?;
        Ok(SegCollect { waiting: waits.then(|| (vec![], self.after.clone())), sources, after, limit: self.limit, heap: BinaryHeap::new(), scratch: vec![], total: 0, matches: self.keep_all.then(|| Docs::new(reader.max_doc())), min_score: self.min_score, max_score: 0.0, segment: ord, seq, groups, records: reader.max_doc() })
    }
    fn merge_fruits(&self, fruits: Vec<tantivy::Result<SegFruit>>) -> tantivy::Result<Self::Fruit> { fruits.into_iter().collect() }
}
/// Where the previous page ended, in this segment's terms. A word this segment lacks falls between two ordinals.
fn edge(keys: &[Key], sources: &[(Source, SortField, Option<Only>)]) -> tantivy::Result<Vec<u128>> {
    keys.iter().zip(sources).map(|(k, (src, s, _))| Ok(match (&k.value, src) {
        (KeyValue::None, _) => code(k.rank, 0, false),
        (KeyValue::Number(n), _) => code(1, *n, s.desc),
        (KeyValue::Text(t), Source::Text(c, _)) => code(1, match &s.by { By::Text(f, _) => place(c, f, t)?, By::Made(m) => place(c, &m.f, t)?, _ => 0 }, s.desc),
        (KeyValue::Text(t), Source::Said(words, _)) => code(1, match words.binary_search(t) { Ok(o) => o as u64 * 2 + 1, Err(o) => o as u64 * 2 }, s.desc),
        // Every record here has the [missing] word, if there is one: it comes before or after them all.
        (KeyValue::Text(t), _) => match &s.missing { Miss::Word(w) if t != w => code(if (t < w) != s.desc { 0 } else { 2 }, 0, false), _ => code(1, 0, false) },
    })).collect()
}
/// A word this segment lacks falls between two numbers.
fn place(c: &Words, f: &FieldDef, word: &str) -> tantivy::Result<u64> { Ok(match c.find(f, word)? { Ok(o) => o * 2 + 1, Err(o) => o * 2 }) }

/// Of one index, where the record that was written first is the first of two that are alike.
fn compare(a: &Hit, b: &Hit, sort: &[SortField]) -> Ordering { by_keys(a, b, sort).then(a.seq.cmp(&b.seq)) }
fn by_keys(a: &Hit, b: &Hit, sort: &[SortField]) -> Ordering {
    if sort.is_empty() { return b.score.total_cmp(&a.score) }
    for ((x, y), s) in a.keys.iter().zip(&b.keys).zip(sort) {
        let o = x.rank.cmp(&y.rank).then_with(|| if s.desc { y.value.cmp(&x.value) } else { x.value.cmp(&y.value) });
        if o != Ordering::Equal { return o }
    }
    Ordering::Equal
}

fn sort_json(k: &Key, s: &SortField) -> Value {
    let n = match &k.value { KeyValue::None => return Value::Null, KeyValue::Text(t) if s.out == Out::Ip => return json!(crate::ip::text(t)), KeyValue::Text(t) => return json!(t), KeyValue::Number(n) => *n };
    let float = |v: Value, f: f64| if f.is_finite() { v } else { json!(if f.is_nan() { "NaN" } else if f > 0.0 { "Infinity" } else { "-Infinity" }) };
    match &s.out {
        Out::Score => single(f32::from_bits(n as u32)),
        Out::Raw | Out::Text | Out::Ip => json!(n),
        Out::Int | Out::Small | Out::Flag => json!(key_i64(n)),
        Out::Unsigned => json!(signed(key_i64(n))),
        Out::Float => float(json!(key_f64(n)), key_f64(n)),
        Out::Single => float(single(key_f64(n) as f32), key_f64(n)),
        Out::Date { shown: true, .. } if matches!(s.missing, Miss::Number(m) if m == n) => Value::Null,
        Out::Date { formats, nanos: true, shown: true } => { let v = key_i64(n); json!(dates::show(v.div_euclid(1_000_000), v.rem_euclid(1_000_000) as u32, formats)) }
        Out::Date { formats, shown: true, .. } => json!(dates::show(key_i64(n), 0, formats)),
        Out::Date { .. } => json!(key_i64(n)),
    }
}

/// The score of a query for each of these records, or `None` for those it doesn't match.
pub fn scores(searcher: &Searcher, q: &dyn Query, at: &[DocAddress], scored: bool) -> Res<Vec<Option<f32>>> {
    let each = Each::new(q, if scored { EnableScoring::enabled_from_searcher(searcher) } else { EnableScoring::disabled_from_searcher(searcher) })?;
    let mut order: Vec<usize> = (0..at.len()).collect();
    order.sort_by_key(|i| at[*i]);
    let (mut out, mut segment, mut scorer) = (vec![None; at.len()], None, None);
    for i in order {
        let DocAddress { segment_ord, doc_id } = at[i];
        if segment != Some(segment_ord) { (segment, scorer) = (Some(segment_ord), Some(each.open(searcher.segment_reader(segment_ord))?)) }
        let s = scorer.as_mut().expect("opened above");
        if s.has(doc_id) { out[i] = Some(s.score()) }
    }
    Ok(out)
}

/// What the first record of an index scores, if it matches.
pub fn first_score(at: &Frozen, query: &Value) -> Res<Option<f32>> {
    let ctx = at.ctx();
    let q = ctx.query(query)?;
    let score = scores(&at.searcher, &*q, &[DocAddress::new(0, 0)], true)?[0];
    ctx.check_failed()?;
    Ok(score)
}

/// What to say about each hit.
struct Show { source: SourceFilter, fetch: Fetch, version: bool, seq: bool, highlight: Option<Highlight> }
impl Show {
    const KEYS: [&'static str; 4] = ["_source", "version", "seq_no_primary_term", "highlight"];
    /// `found` is what the query looks for.
    fn parse(o: &Map<String, Value>, ctx: &Ctx, found: Vec<Mark>) -> Res<Self> {
        let m = ctx.mapping;
        let fetch = Fetch::parse(o)?;
        fetch.check(m, None)?;
        let source = SourceFilter::of(o, &fetch, m)?;
        if fetch.nothing() && o.get("_source").is_some_and(|s| s != false) { return Err(EsError::bad("[stored_fields] cannot be disabled if [_source] is requested")) }
        Ok(Show { source, fetch, version: o.get("version").is_some_and(|v| v == true), seq: o.get("seq_no_primary_term").is_some_and(|v| v == true), highlight: o.get("highlight").filter(|h| !h.is_null()).map(|h| Highlight::parse(h, ctx, found)).transpose()? })
    }
    fn hits(&self, index: &Arc<Index>, m: &Arc<Mapping>, searcher: &Searcher, at: &[DocAddress]) -> Res<Vec<Value>> {
        let found = self.highlight.as_ref().map(|h| h.on(searcher, at)).transpose()?;
        let mut scripts = Working::new(&self.fetch.scripts, index, m, searcher, None);
        let made = Making::new(index, m, searcher);
        at.iter().enumerate().map(|(i, a)| { let mut hit = self.hit(index, m, searcher, *a, found.as_ref().map(|f| (f, i)), &made)?; scripts.add(*a, 0, &mut hit)?; Ok(hit) }).collect()
    }
    fn hit(&self, index: &Index, m: &Mapping, searcher: &Searcher, at: DocAddress, found: Option<(&Ready, usize)>, made: &Making) -> Res<Value> {
        let vectors = !self.source.off && !self.source.hides(m);
        let (id, source) = index.source(m, searcher, at, &|f| vectors || self.fetch.reads(m, f))?;
        let own = (!m.keeps_all()).then(|| m.kept(&source).unwrap_or(json!({})));
        let kept = own.as_ref().unwrap_or(&source);
        let ff = searcher.segment_reader(at.segment_ord).fast_fields();
        let number = |c: &str| -> Res<u64> { Ok(ff.u64(c)?.first(at.doc_id).unwrap_or(0)) };
        let (routing, ignored) = (words(searcher, mapping::ROUTING, at)?.pop(), words(searcher, mapping::IGNORED, at)?);
        let mut hit = json!({"_index": index.name});
        if !self.fetch.nothing() || !self.fetch.scripts.is_empty() {
            hit["_id"] = json!(id);
            if let Some(r) = &routing { hit["_routing"] = json!(r) }
            if !ignored.is_empty() { hit["_ignored"] = json!(ignored) }
        }
        let (version, seq) = (number(mapping::VERSION)?, number(mapping::SEQ)?);
        if self.version { hit["_version"] = json!(version) }
        if self.seq { hit["_seq_no"] = json!(seq); hit["_primary_term"] = json!(1) }
        self.fetch.add(m, &About { index: &index.name, id: &id, version, seq, routing: routing.as_deref(), ignored: &ignored, made: Some((made, at)) }, &source, kept, None, &mut hit)?;
        if let Some((f, i)) = found && let Some(h) = f.of(i, m, &index.name, &source, kept, made)? { hit["highlight"] = h }
        if m.keeps_none() { return Ok(hit) }
        if let Some(s) = self.source.show(own.unwrap_or(source), m, &|f| self.fetch.fetches(m, f)) { hit["_source"] = s }
        Ok(hit)
    }
}

/// `*` matches anything, including dots.
pub fn glob(pattern: &str, s: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == s,
        Some((head, rest)) => s.strip_prefix(head).is_some_and(|s| rest.is_empty() || (0..=s.len()).filter(|i| s.is_char_boundary(*i)).any(|i| glob(rest, &s[i..]))),
    }
}

/// Records matching a query, per segment. Skips deleted ones.
pub fn matching(searcher: &Searcher, q: &dyn Query) -> Res<Matches> {
    let c = Collect { sort: vec![], bases: vec![], limit: 0, after: None, keep_all: true, need_score: false, min_score: None, group: None };
    by_segment(searcher, &mut searcher.search(q, &c)?)
}
fn by_segment(searcher: &Searcher, fruits: &mut [SegFruit]) -> Res<Matches> {
    let mut out: Matches = searcher.segment_readers().iter().map(|r| Docs::new(r.max_doc())).collect();
    for f in fruits { if let Some(m) = f.matches.take() { out[f.segment as usize] = m } }
    Ok(out)
}

const KEYS: [&str; 24] = ["runtime_mappings", "knn", "retriever", "suggest", "collapse", "rescore", "query", "from", "size", "sort", "aggs", "aggregations", "track_total_hits", "search_after", "post_filter", "min_score", "track_scores", "timeout", "explain", "profile", "include_named_queries_score", "stats", "terminate_after", "indices_boost"];

/// An index as it was at one moment, and which of its records are there for whoever asks.
#[derive(Clone)]
pub struct Frozen {
    pub index: Arc<Index>,
    mapping: Arc<Mapping>,
    searcher: Searcher,
    /// Those their API key can see. Nothing in an answer comes from any other.
    only: Option<Value>,
    /// Those the alias stands for that they named.
    filter: Option<Value>,
    /// What to multiply the scores with.
    pub boost: f32,
    around: Around,
}
impl Frozen {
    pub fn new(index: Arc<Index>, only: Option<Value>, filter: Option<Value>) -> Res<Self> {
        index.check_open()?;
        // In this order: see `Index::core`.
        let mapping = index.mapping();
        Ok(Frozen { mapping, searcher: index.searcher(), index, only, filter, boost: 1.0, around: Around::default() })
    }
    fn ctx(&self) -> Ctx<'_> {
        let mut c = Ctx::new(&self.index, &self.mapping, &self.searcher, self.only.as_ref());
        c.around = Around { filter: self.filter.clone(), ..self.around.clone() };
        c
    }
    /// For a request that wants so many hits.
    fn sized(&self, size: usize) -> Self { Frozen { around: Around { size: Some(size), ..self.around.clone() }, ..self.clone() } }
    /// Whether a query makes sense here.
    pub fn check(&self, query: &Value) -> Res<()> { self.ctx().query(query).map(|_| ()) }
    fn limited(&self) -> bool { self.only.is_some() || self.filter.is_some() }
    /// With the runtime fields that a request has.
    fn with(&self, asked: &Value) -> Res<Self> {
        let mapping = self.mapping.with_runtime(asked)?;
        // Elasticsearch has the filter ask those then.
        if let Some(f) = &self.filter && let Some(n) = mapping.asked_in(f) { return Err(EsError::unsupported(format!("[{n}] in [runtime_mappings], as the filter of the alias may be about it"))) }
        Ok(Frozen { mapping, ..self.clone() })
    }
    /// Only the records of a query that are there for whoever asks. When something goes wrong with that, `ctx` says so later.
    fn visible(&self, ctx: &Ctx, mut q: Box<dyn Query>) -> Res<Box<dyn Query>> {
        // As queries of their own: nothing they ask for can change them, not even with runtime fields.
        for (n, only) in [&self.only, &self.filter].into_iter().enumerate().filter_map(|(n, o)| Some((n, o.as_ref()?))) {
            let ctx = Ctx { failed: if n == 0 { ctx.failed.secret() } else { ctx.failed.clone() }, ..Ctx::new(&self.index, self.mapping.plain(), &self.searcher, None) };
            ctx.unscored.set(true);
            q = within(q, ctx.query(only)?);
        }
        Ok(q)
    }
}

/// How far a search got that goes on in another request.
#[derive(Clone, Debug, Default)]
pub struct Page {
    kind: Paging,
    /// Only the records whose number divided by the second leaves the first.
    slice: Option<(u64, u64)>,
    /// The last record of each index that was on a page.
    after: Vec<Option<Vec<Key>>>,
    /// How many records there are, once that's known.
    pub total: Option<u64>,
    /// `typed_keys`: whether the names of aggregations and suggestions say what kind each is.
    typed: bool,
}
impl Page {
    pub fn new(kind: Paging, slice: Option<(u64, u64)>, total: Option<u64>) -> Self { Page { kind, slice, after: vec![], total, typed: false } }
    pub fn typed(self, typed: bool) -> Self { Page { typed, ..self } }
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Paging {
    /// Nothing is remembered.
    #[default] No,
    /// `Page` remembers where the page ended.
    Scroll,
    /// The request says where the page before ended.
    Moment,
}

/// Every so many records, for `slice`. A record is in one of the slices, and stays in it while the index is the same.
#[derive(Clone, Debug)]
struct Slice { id: u64, max: u64 }
impl Query for Slice { fn weight(&self, _: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> { Ok(Box::new(self.clone())) } }
impl Weight for Slice {
    fn scorer(&self, reader: &SegmentReader, _: Score) -> tantivy::Result<Box<dyn Scorer>> {
        let mut s = SliceScorer { of: self.clone(), seq: reader.fast_fields().u64(mapping::SEQ)?, doc: 0, max: reader.max_doc() };
        s.go(0);
        Ok(Box::new(s))
    }
    fn explain(&self, _: &SegmentReader, _: DocId) -> tantivy::Result<Explanation> { Ok(Explanation::new("slice", 1.0)) }
}
struct SliceScorer { of: Slice, seq: Column<u64>, doc: DocId, max: DocId }
impl SliceScorer { fn go(&mut self, from: DocId) -> DocId { self.doc = (from..self.max).find(|d| self.seq.first(*d).unwrap_or(0) % self.of.max == self.of.id).unwrap_or(TERMINATED); self.doc } }
impl DocSet for SliceScorer {
    fn advance(&mut self) -> DocId { if self.doc < TERMINATED { self.go(self.doc + 1) } else { TERMINATED } }
    fn seek(&mut self, target: DocId) -> DocId { if target > self.doc { self.go(target) } else { self.doc } }
    fn doc(&self) -> DocId { self.doc }
    fn size_hint(&self) -> u32 { self.max / self.of.max as u32 }
}
impl Scorer for SliceScorer { fn score(&mut self) -> Score { 1.0 } }

/// The next records in the order they're stored. Only looks at those, however many came before.
fn next_in_order(searcher: &Searcher, q: &dyn Query, bases: &[u64], after: Option<u64>, size: usize, keys: usize) -> Res<Vec<Hit>> {
    let weight = q.weight(EnableScoring::disabled_from_searcher(searcher))?;
    let next = after.map_or(0, |p| p + 1);
    let mut out = vec![];
    for (ord, (reader, base)) in searcher.segment_readers().iter().zip(bases).enumerate() {
        let from = next.saturating_sub(*base);
        if out.len() == size || from >= u64::from(reader.max_doc()) { continue }
        let mut scorer = weight.scorer(reader, 1.0)?;
        let mut doc = if u64::from(scorer.doc()) < from { scorer.seek(from as u32) } else { scorer.doc() };
        while doc != TERMINATED && out.len() < size {
            if !reader.is_deleted(doc) { out.push(Hit::new(vec![Key { rank: 1, value: KeyValue::Number(base + u64::from(doc)) }; keys], DocAddress::new(ord as u32, doc), 0.0, 0, None)) }
            doc = scorer.advance();
        }
    }
    Ok(out)
}

/// Both must match, and only the first one counts for the score.
pub fn within(q: Box<dyn Query>, filter: Box<dyn Query>) -> Box<dyn Query> {
    let filter = constant(filter, 0.0);
    let (q, filter) = match q.downcast::<Late>() { Ok(l) => return Box::new(Late::new(filter, vec![(When::Must, Arc::new(*l) as Arc<dyn crate::late::Check>)])), Err(q) => (q, filter) };
    Box::new(BooleanQuery::with_minimum_required_clauses(vec![(Occur::Must, q), (Occur::Must, filter)], 0))
}

/// The answer to a search, from the indexes in `at`, which are in the order of their names.
pub fn search(at: &[Frozen], body: &Value, page: &mut Page) -> Res<Value> {
    let started = std::time::Instant::now();
    // What was found for another request doesn't need to be kept, as some of these are for a while.
    let at: Vec<Frozen> = at.iter().map(|f| Frozen { around: Around::default(), ..f.clone() }).collect();
    let found = run(&at, body, page)?;
    let mut result = json!({"took": started.elapsed().as_millis() as u64, "timed_out": false});
    if let (Some(out), Value::Object(found)) = (result.as_object_mut(), found) { out.extend(found) }
    Ok(result)
}

/// What a request asks for, whichever index it's about.
struct Asked<'a> {
    o: &'a Map<String, Value>,
    from: usize,
    size: usize,
    query: Value,
    /// What the total and the aggregations are about, when the query only stands for a list of the best records.
    wide: Option<Value>,
    several: bool,
}
impl Asked<'_> {
    fn yes(&self, k: &str) -> bool { self.o.get(k).is_some_and(|v| v == true) }
    fn get(&self, k: &str) -> Option<&Value> { self.o.get(k).filter(|v| !v.is_null()) }
    fn aggs(&self) -> Option<&Value> { self.o.get("aggs").or(self.o.get("aggregations")) }
}

/// One index's part in a search.
struct Part<'a> {
    at: &'a Frozen,
    /// Its place among the indexes.
    n: usize,
    ctx: Ctx<'a>,
    query: Box<dyn Query>,
    /// See `Asked::wide`.
    wide: Option<Q>,
    post: Option<Q>,
    collect: Collect,
    /// How many of the sort values a hit shows.
    shown_keys: usize,
    by_score: bool,
    show_score: bool,
    again: Vec<Rescore>,
    collapse: Option<Collapse>,
    show: Show,
    names: Names,
    inner: Vec<(Inner, Names)>,
    suggestions: Option<Map<String, Value>>,
    total: u64,
    max_score: f32,
    hits: Vec<Hit>,
}

impl<'a> Part<'a> {
    fn new(at: &'a Frozen, n: usize, asked: &Asked, page: &Page) -> Res<Self> {
        let Asked { o, from, size, .. } = *asked;
        let (index, mapping, searcher) = (&at.index, &at.mapping, &at.searcher);
        let ctx = at.ctx();
        let given = |k: &str| asked.get(k).is_some();
        if given("suggest") && at.only.is_some() { return Err(EsError::bad("[suggest] would show words from records that this API key can't see")) }
        let mut sort = if page.kind == Paging::Moment { sort_fields(o.get("sort"), &ctx, None)? } else { parse_sort(o.get("sort"), &ctx, None)? };
        let by_score = sort.is_empty();
        let show_score = by_score || asked.yes("track_scores") || sort.iter().any(|s| matches!(s.by, By::Score));
        let name_scores = asked.yes("include_named_queries_score");
        let scored = show_score || sort.iter().any(SortField::scored);
        ctx.unscored.set(!scored && !o.contains_key("min_score") && !name_scores);
        ctx.all_scores.set(name_scores);
        if o.contains_key("highlight") { ctx.marks.replace(Some(vec![])); }
        ctx.inner.replace(Some(vec![]));
        let mut query = crate::query::boosted(ctx.query(&asked.query)?, at.boost);
        let mut wide = asked.wide.as_ref().map(|w| ctx.query(w)).transpose()?;
        let found = ctx.marks.take().unwrap_or_default();
        let named = (ctx.names.borrow().len(), ctx.tests.borrow().len());
        ctx.unscored.set(!name_scores);
        let after = o.get("search_after").filter(|a| page.kind == Paging::No || !a.is_null());
        let mut after = if page.kind == Paging::Moment { None } else { after.map(|a| parse_after(a, &sort)).transpose()? };
        let collapse = asked.get("collapse").map(|c| Collapse::parse(c, mapping)).transpose()?;
        if given("search_after") && let Some(c) = &collapse && !matches!(sort.as_slice(), [s] if matches!((&s.by, &c.by), (By::Number(a, _), By::Number(b, _)) | (By::Text(_, a), By::Text(_, b)) if a == b)) { return Err(EsError::bad("Cannot use [collapse] in conjunction with [search_after] unless the search is sorted on the same field. Multiple sort fields are not allowed.")) }
        let again = rescores(o.get("rescore"), &ctx)?;
        if !again.is_empty() && !by_score { return Err(EsError::bad("Cannot use [sort] option in conjunction with [rescore].")) }
        if asked.yes("explain") && (!again.is_empty() || at.boost != 1.0) { return Err(EsError::unsupported(format!("[explain] together with [{}]", if again.is_empty() { "indices_boost" } else { "rescore" }))) }
        if given("search_after") && from > 0 { return Err(EsError::bad("`from` parameter must be set to 0 when `search_after` is used.")) }
        // What makes every record's place in the order its own. After the checks above: they are about what was asked.
        if page.kind != Paging::No || names_shard_doc(o.get("sort")) && asked.several { for s in &mut sort { if let By::Doc = s.by { s.by = By::Place } } }
        let mut shown_keys = sort.len();
        match page.kind {
            Paging::No => {}
            Paging::Scroll => {
                if by_score { sort.push(SortField { by: By::Score, desc: true, missing: Miss::Last, pick: Pick::Max, out: Out::Score, nested: None }) }
                if !sort.iter().any(|s| matches!(s.by, By::Place)) { sort.push(SortField::order(By::Place)) }
                after = page.after.get(n).cloned().flatten();
            }
            Paging::Moment => {
                let given = asked.get("search_after");
                // Without the number that's added here, it goes on after every record with the values that are given.
                if !by_score && !names_shard_doc(o.get("sort")) && given.and_then(Value::as_array).is_none_or(|a| a.len() == sort.len() + 1) { sort.push(SortField::order(By::Place)) }
                shown_keys = sort.len();
                after = given.map(|a| parse_after(a, &sort)).transpose()?;
            }
        }
        let post = asked.get("post_filter").map(|f| ctx.query(f)).transpose()?;
        let mut inner = ctx.inner.take().unwrap_or_default();
        if !inner.is_empty() && named != (ctx.names.borrow().len(), ctx.tests.borrow().len()) { return Err(EsError::unsupported("a [_name] in [post_filter] or [rescore] together with [inner_hits]")) }
        let names = Names::new(ctx.names.take(), ctx.tests.take(), name_scores);
        // Elasticsearch prepares them one after another, and each also has the names of the ones before it.
        crate::score::java_order(&mut inner, 16, |i| &i.name);
        let mut before = vec![];
        let inner: Vec<(Inner, Names)> = inner.into_iter().map(|i| { before.extend(i.names.iter().cloned()); (i, Names::new(vec![], before.clone(), name_scores)) }).collect();
        for q in [Some(&mut query), wide.as_mut()].into_iter().flatten() {
            *q = at.visible(&ctx, q.box_clone())?;
            if let Some((id, max)) = page.slice { *q = within(q.box_clone(), Box::new(Slice { id, max })) }
        }
        let show = Show::parse(o, &ctx, found)?;
        if !inner.is_empty() && show.fetch.nothing() { return Err(EsError::unsupported("[stored_fields: _none_] together with [inner_hits]")) }
        let suggestions = asked.get("suggest").map(|s| crate::suggest::run(&ctx, s, asked.several, &|at| {
            if asked.yes("explain") { return Err(EsError::unsupported("[explain] together with a [completion] suggester")) }
            if !by_score { return Err(EsError::bad("[sort] can't be used together with a [completion] suggester")) }
            if !inner.is_empty() { return Err(EsError::unsupported("[inner_hits] together with a [completion] suggester")) }
            let mut hits = show.hits(index, mapping, searcher, at)?;
            for (hit, matched) in hits.iter_mut().zip(names.of(searcher, at)?) { matched.show(hit) }
            Ok(hits)
        })).transpose()?;
        let min_score = o.get("min_score").map(|m| m.as_f64().map(|m| m as f32).ok_or_else(|| EsError::parse("[min_score] must be a number"))).transpose()?;
        let window = again.iter().map(|r| r.window).max().unwrap_or(0);
        let collect = Collect { bases: bases(searcher, n), limit: if size == 0 { 0 } else { window.max(from + size) }, group: collapse.as_ref().map(|c| c.by.clone()), after, keep_all: asked.aggs().is_some(), need_score: (scored && size > 0) || min_score.is_some(), min_score, sort };
        Ok(Part { at, n, ctx, query, wide, post, collect, shown_keys, by_score, show_score, again, collapse, show, names, inner, suggestions, total: 0, max_score: 0.0, hits: vec![] })
    }

    /// Whether the hits come in the order they're stored in, and nothing else is asked about them.
    fn in_order(&self, asked: &Asked, page: &Page) -> bool {
        let c = &self.collect;
        page.kind != Paging::No && !self.by_score && c.sort.iter().all(|s| matches!(s.by, By::Place) && !s.desc) && c.after.as_ref().is_none_or(|a| a.iter().all(|k| placed(k) == placed(&a[0])))
            && !self.show_score && !self.names.scores && c.min_score.is_none() && asked.aggs().is_none() && self.post.is_none() && self.collapse.is_none() && self.suggestions.is_none() && asked.from == 0 && asked.size > 0 && (page.total.is_some() || untracked(asked, page))
    }

    /// Run the query. Returns the records it matches, for aggregations.
    fn find(&mut self) -> Res<Matches> {
        self.look(None)
    }
    fn look(&mut self, post: Option<Q>) -> Res<Matches> {
        let only = |q: &Q| match &post { Some(p) => within(q.box_clone(), p.box_clone()), None => q.box_clone() };
        let mut matches = vec![];
        let mut total = None;
        if let Some(wide) = &self.wide {
            let all = Collect { sort: vec![], bases: vec![], limit: 0, after: None, keep_all: self.collect.keep_all, need_score: self.collect.min_score.is_some(), min_score: self.collect.min_score, group: None };
            let mut fruits = self.at.searcher.search(&*only(wide), &all)?;
            if self.collect.keep_all { matches = by_segment(&self.at.searcher, &mut fruits)? }
            total = Some(fruits.iter().map(|f| f.total).sum());
            self.collect.keep_all = false;
        }
        let mut fruits = self.at.searcher.search(&*only(&self.query), &self.collect)?;
        self.ctx.check_failed()?;
        if self.collect.keep_all { matches = by_segment(&self.at.searcher, &mut fruits)? }
        self.take(fruits)?;
        if let Some(n) = total { self.total = n }
        Ok(matches)
    }
    /// What the hits are, now that the aggregations have their records.
    fn after_aggs(&mut self) -> Res<()> {
        if let Some(post) = self.post.take() {
            self.collect.keep_all = false;
            self.look(Some(post))?;
        }
        if !self.again.is_empty() && !self.hits.is_empty() {
            self.hits.truncate(self.collect.limit);
            for r in &self.again { r.apply(&self.at.searcher, &mut self.hits)? }
            self.max_score = self.hits[0].score;
        }
        Ok(())
    }
    fn take(&mut self, fruits: Vec<SegFruit>) -> Res<()> {
        self.total = fruits.iter().map(|f| f.total).sum();
        self.max_score = fruits.iter().map(|f| f.max_score).fold(0.0, f32::max);
        if self.post.is_none() && let Some(doc) = fruits.iter().find_map(|f| f.many) { return Err(EsError::bad(format!("failed to extract doc:{doc}, the grouping field must be single valued"))) }
        self.hits = fruits.into_iter().flat_map(|f| f.hits).collect();
        self.hits.sort_by(|a, b| compare(a, b, &self.collect.sort));
        if self.collapse.is_some() { one_of_each(&mut self.hits, self.collect.limit) }
        Ok(())
    }

    /// Everything about some of its hits.
    fn show(&self, hits: &[&Hit], asked: &Asked, together: &[Frozen]) -> Res<Vec<Value>> {
        let (index, mapping, searcher) = (&self.at.index, &self.at.mapping, &self.at.searcher);
        let at: Vec<DocAddress> = hits.iter().map(|h| h.addr).collect();
        let matched = self.names.of(searcher, &at)?;
        let mut out = vec![];
        for ((h, matched), mut hit) in hits.iter().zip(matched).zip(self.show.hits(index, mapping, searcher, &at)?) {
            hit["_score"] = if self.show_score { score(h.score) } else { Value::Null };
            // Elasticsearch doesn't show a score as what it's sorted by, not even from low to high, when it's one hit for each value.
            let shown = !self.by_score && !(self.collapse.is_some() && matches!(self.collect.sort.as_slice(), [SortField { by: By::Score, .. }]));
            if shown { hit["sort"] = h.keys.iter().zip(&self.collect.sort).take(self.shown_keys).map(|(k, s)| sort_json(k, s)).collect() }
            matched.show(&mut hit);
            for (i, names) in &self.inner { hit["inner_hits"][&i.name] = i.hits(index, mapping, searcher, h.addr, names, None)? }
            if let (Some(c), Some(g)) = (&self.collapse, &h.group) {
                if *g != KeyValue::None { hit["fields"][&c.name] = json!([c.value(g)]); }
                for (name, inner) in &c.inner { hit["inner_hits"][name] = json!({"hits": run(together, &c.within(inner, g, asked.wide.as_ref().or(asked.get("query").or(asked.get("knn")).map(|_| &asked.query)), asked.get("post_filter"), self.names.scores), &mut Page::default())?["hits"]}); }
            }
            if asked.yes("explain") { hit["_explanation"] = crate::explain::explain(&self.ctx, &asked.query, h.addr)?; }
            out.push(hit);
        }
        Ok(out)
    }
}

fn placed(k: &Key) -> u64 { match k.value { KeyValue::Number(n) => n, _ => 0 } }
fn untracked(asked: &Asked, page: &Page) -> bool { page.kind == Paging::Moment && asked.o.get("track_total_hits") == Some(&json!(false)) }
/// The best hit for each value of the field to `collapse` on.
fn one_of_each(hits: &mut Vec<Hit>, most: usize) {
    let mut seen = HashSet::new();
    hits.retain(|h| seen.insert(h.group.clone()));
    hits.truncate(most);
}

/// Whether there may be so many hits.
fn in_window(most: usize, from: usize, size: usize) -> Res<()> {
    let n = from.saturating_add(size);
    if n > most { return Err(EsError::bad(format!("Result window is too large, from + size must be less than or equal to: [{most}] but was [{n}]. See the scroll api for a more efficient way to request large data sets. This limit can be set by changing the [index.max_result_window] index level setting.")).alone()) }
    Ok(())
}
impl Frozen {
    fn reaches(&self, from: usize, size: usize) -> Res<()> { in_window(self.mapping.limit("max_result_window"), from, size) }
    /// Whether a scroll may have pages of this size.
    pub fn takes_batch(&self, n: usize) -> Res<()> {
        let most = self.mapping.limit("max_result_window");
        if n > most { return Err(EsError::bad(format!("Batch size is too large, size must be less than or equal to: [{most}] but was [{n}]. Scroll batch sizes cost as much memory as result windows so they are controlled by the [index.max_result_window] index level setting."))) }
        Ok(())
    }
}

/// The hits and the rest of what a search answers, all from the same moment.
fn run(at: &[Frozen], body: &Value, page: &mut Page) -> Res<Value> {
    let o = body.as_object().ok_or_else(|| EsError::parse("the search body must be a JSON object"))?;
    if let Some(k) = o.keys().find(|k| ![&KEYS[..], &Show::KEYS, &Fetch::KEYS].iter().any(|l| l.contains(&k.as_str()))) { return Err(EsError::parse(format!("Speir doesn't support [{k}] in a search"))) }
    let number = |k: &str, d: usize| -> Res<usize> { o.get(k).map_or(Ok(d), |v| if let Some(n) = v.as_i64().or_else(|| v.as_str()?.parse().ok()).filter(|n| *n < 0) { Err(EsError::bad(format!("[{k}] parameter cannot be negative but was [{n}]"))) } else { v.as_u64().or_else(|| v.as_str()?.parse().ok()).map(|n| n as usize).ok_or_else(|| EsError::bad(format!("[{k}] parameter must be a whole number that isn't negative, but was {v}"))) }) };
    let (from, size) = (number("from", 0)?, number("size", 10)?);
    // Without a retriever, mistakes in the query come first.
    if o.contains_key("retriever") && at.iter().all(|f| f.reaches(from, size).is_err()) { at.first().map_or(Ok(()), |f| f.reaches(from, size))? }
    let given = |k: &str| o.get(k).is_some_and(|v| !v.is_null());
    // Suggestions alone don't search for anything.
    let only_suggest = given("suggest") && !given("query") && !given("knn") && !given("aggs") && !given("aggregations");
    let runtime = o.get("runtime_mappings");
    if let Some(Value::Object(r)) = runtime { runtime::definitions(r, true)?; }
    let mut at: Vec<Frozen> = at.iter().map(|f| { let f = f.sized(size); runtime.map_or(Ok(f.clone()), |r| f.with(r)) }).collect::<Res<_>>()?;
    let ready = o.get("retriever").map(|_| retrievers::ready(&mut at, o, page)).transpose()?;
    let (o, wide) = ready.as_ref().map_or((o, None), |r| (&r.o, r.wide.clone()));
    let size = ready.as_ref().map_or(size, |r| size.min(r.most.saturating_sub(from)));
    if o.get("profile").is_some_and(|v| v != false) { return Err(EsError::unsupported("[profile]")) }
    if o.get("terminate_after").is_some_and(|v| v != 0) { return Err(EsError::unsupported("[terminate_after]")) }
    let near = Knn::beside(o.get("knn"), size)?;
    if !near.is_empty() { find_near(&mut at, &near)? }
    let at = &at[..];
    let query = o.get("query").filter(|q| !q.is_null()).cloned();
    let query = if near.is_empty() { query.unwrap_or(if only_suggest { json!({"match_none": {}}) } else { json!({"match_all": {}}) }) } else { json!({"bool": {"should": query.into_iter().chain(near.iter().enumerate().map(|(n, k)| k.stand_in(n))).collect::<Vec<_>>()}}) };
    let asked = &Asked { o, from, size, query, wide, several: at.len() > 1 };
    show(at, asked, go(at, asked, page)?, page)
}

/// What there is to show for a request, before any of it is.
/// The score of a hit. One that's too high for a number is a word, as in Java.
fn score(n: f32) -> Value { if n.is_finite() { single(n) } else { json!(crate::numbers::java_single(n)) } }
struct Ran<'a> { parts: Vec<Part<'a>>, /** Those of this page, each with its part. */ hits: Vec<(usize, Hit)>, total: u64, max_score: f32, skips: usize, failed: Vec<(usize, EsError)>, aggregations: Option<Value> }
fn go<'a>(at: &'a [Frozen], asked: &Asked<'a>, page: &mut Page) -> Res<Ran<'a>> {
    let Asked { o, from, size, .. } = *asked;
    let given = |k: &str| asked.get(k).is_some();

    // One that can't have a match, by its fields or its name, isn't asked for more: Elasticsearch looks at that first when the
    // hits are sorted by a field, and still asks one of them if there are [aggs] to answer.
    let empty = |f: &Frozen| given("query") && !given("suggest") && f.ctx().query(&asked.query).is_ok_and(|q| is_never(&q));
    let (mut parts, mut matches, mut failed): (Vec<Part>, Matches, Vec<(usize, EsError)>) = Default::default();
    let (mut in_order, mut without) = (false, vec![]);
    let by_field = asked.several && o.get("sort").map(|s| s.get(0).unwrap_or(s)).and_then(|s| s.as_str().or_else(|| s.as_object()?.keys().next().map(String::as_str))).is_some_and(|k| !["_score", "_doc"].contains(&k));
    let mut skipped: Vec<bool> = at.iter().map(|f| by_field && empty(f)).collect();
    if asked.aggs().is_some() && skipped.iter().all(|s| *s) && let Some(first) = skipped.first_mut() { *first = false }
    let skips = skipped.iter().filter(|s| **s).count();
    for (n, f) in at.iter().enumerate() {
        if skipped[n] { match Part::new(f, n, asked, page) { Err(e) if !e.is_alone() => return Err(e), _ => continue } }
        let one = || -> Res<(Part, Matches)> {
            let mut part = Part::new(f, n, asked, page)?;
            f.reaches(from, size)?;
            if part.in_order(asked, page) { return Ok((part, vec![])) }
            let found = part.find()?;
            Ok((part, found))
        };
        match one() {
            Ok((part, found)) => { in_order = part.in_order(asked, page); parts.push(part); matches.extend(found) }
            // An index that can't do this is left out, as long as there's another one that can.
            Err(e) if e.is_alone() && asked.several => if empty(f) { without.push((n, e)) } else { failed.push((n, e)) },
            Err(e) => return Err(e),
        }
    }
    let mut aggregations = None;
    if let Some(spec) = asked.aggs() { aggs::check(spec)? }
    while let Some(spec) = asked.aggs().filter(|_| !parts.is_empty()) {
        match aggs::run(&aggs::Over::new(parts.iter().map(|p| Counted::new(p, asked.wide.as_ref().unwrap_or(&asked.query), o)).collect(), page.typed), spec, &matches) {
            Ok(v) => { aggregations = Some(v); break }
            Err(e) if e.is_alone() && asked.several && let Some(i) = if parts.len() == 1 { Some(0) } else { parts.iter().position(|p| Some(&p.at.index.name) == e.index.as_ref()) } => {
                let before: usize = parts[..i].iter().map(|p| p.at.searcher.segment_readers().len()).sum();
                let part = parts.remove(i);
                matches.drain(before..before + part.at.searcher.segment_readers().len());
                if empty(part.at) { without.push((part.n, e)) } else { failed.push((part.n, e)) }
            }
            Err(e) => return Err(e),
        }
    }
    drop(matches);
    failed.sort_by_key(|(n, _)| *n);
    if parts.is_empty() && skips == 0 && !(failed.is_empty() && without.is_empty()) { return Err(failed.into_iter().chain(without).min_by_key(|(n, _)| *n).unwrap().1) }
    if in_order {
        let mut room = size;
        for p in &mut parts {
            p.hits = next_in_order(&p.at.searcher, &*p.query, &p.collect.bases, p.collect.after.as_ref().map(|a| placed(&a[0])), room, p.collect.sort.len())?;
            p.ctx.check_failed()?;
            room -= p.hits.len();
        }
    } else {
        for p in &mut parts { p.after_aggs()? }
    }

    let total = if in_order { page.total.unwrap_or(0) } else { parts.iter().map(|p| p.total).sum() };
    let max_score = parts.iter().map(|p| p.max_score).fold(0.0, f32::max);
    if parts.len() > 1 { comparable(&mut parts, o.get("sort"))? }
    let mut hits: Vec<(usize, Hit)> = parts.iter_mut().enumerate().flat_map(|(i, p)| std::mem::take(&mut p.hits).into_iter().map(move |h| (i, h))).collect();
    if parts.len() > 1 {
        // Within an index they are in order already.
        hits.sort_by(|(i, a), (j, b)| by_keys(a, b, &parts[0].collect.sort).then(i.cmp(j)));
        if parts[0].collapse.is_some() { let mut seen = HashSet::new(); hits.retain(|(_, h)| seen.insert(h.group.clone())) }
    }
    if page.kind == Paging::Scroll {
        page.after.resize(at.len(), None);
        for (i, h) in hits.iter().take(from + size) { page.after[parts[*i].n] = Some(h.own.as_ref().unwrap_or(&h.keys).clone()) }
    }
    if !untracked(asked, page) { page.total = Some(total) }
    let hits: Vec<(usize, Hit)> = hits.into_iter().skip(from).take(size).collect();
    Ok(Ran { parts, hits, total, max_score, skips, failed, aggregations })
}
fn show(at: &[Frozen], asked: &Asked, ran: Ran, page: &Page) -> Res<Value> {
    let (Ran { mut parts, hits, total, max_score, skips, failed, aggregations }, o) = (ran, asked.o);
    let mut out = vec![Value::Null; hits.len()];
    let together: Vec<Frozen> = if parts.iter().any(|p| p.collapse.as_ref().is_some_and(|c| !c.inner.is_empty())) { at.iter().map(|f| Frozen { boost: 1.0, ..f.clone() }).collect() } else { vec![] };
    for (i, p) in parts.iter().enumerate() {
        let (places, mine): (Vec<usize>, Vec<&Hit>) = hits.iter().enumerate().filter(|(_, (of, _))| *of == i).map(|(place, (_, h))| (place, h)).unzip();
        if mine.is_empty() { continue }
        for (place, hit) in places.into_iter().zip(p.show(&mine, asked, &together)?) { out[place] = hit }
    }
    let mut result = json!({"_shards": shards(at, &failed)});
    result["_shards"]["skipped"] = json!(skips);
    // As Elasticsearch says it when there's nothing to search.
    let nothing = if parts.is_empty() { json!(0.0) } else { Value::Null };
    let by_score = parts.first().is_none_or(|p| p.by_score);
    result["hits"] = json!({"total": {"value": total, "relation": "eq"}, "max_score": if (by_score || asked.yes("track_scores")) && asked.size > 0 && total > 0 && (asked.wide.is_none() || !hits.is_empty()) { single(max_score) } else { nothing }, "hits": out});
    match o.get("track_total_hits") {
        None | Some(Value::Null | Value::Bool(true)) => {}
        Some(v) if *v == json!(false) || *v == json!(-1) => if at.is_empty() || !parts.is_empty() { result["hits"].as_object_mut().unwrap().shift_remove("total"); }
        Some(n) => { let n = n.as_i64().filter(|n| *n >= -1).ok_or_else(|| EsError::bad(format!("[track_total_hits] parameter must be positive or equals to -1, got {n}")))?; if n >= 0 && total > n as u64 { result["hits"]["total"] = json!({"value": n, "relation": "gte"}) } }
    }
    if let Some(a) = aggregations { result["aggregations"] = a }
    if let Some(spec) = asked.get("suggest") {
        let found = crate::suggest::merge(spec, parts.iter_mut().filter_map(|p| p.suggestions.take()).collect())?;
        let kind = |name: &str| ["term", "phrase", "completion"].into_iter().find(|k| spec[name].get(k).is_some()).unwrap_or_default();
        if !found.is_empty() { result["suggest"] = Value::Object(if page.typed { found.into_iter().map(|(name, v)| (format!("{}#{name}", kind(&name)), v)).collect() } else { found }) }
    }
    Ok(result)
}

/// Look for each `knn` beside the query. That's done before anything else, as the nearest are those of all indexes together.
fn find_near(at: &mut [Frozen], asked: &[Knn]) -> Res<()> {
    let mut found: Vec<Vec<Res<Before>>> = at.iter().map(|f| f.around.near.to_vec()).collect();
    for knn in asked {
        let mut each: Vec<Res<Option<_>>> = at.iter().map(|f| f.ctx().nearest(knn, knn.k())).collect();
        let mut some: Vec<Option<_>> = each.iter_mut().map(|r| r.as_mut().ok().and_then(Option::take)).collect();
        let best = together(&mut some, knn.k());
        for (((f, into), one), (r, best)) in at.iter().zip(&mut found).zip(some).zip(each.into_iter().zip(&best)) { into.push(r.map(|_| one.map_or_else(Before::default, |n| Before::new(&f.ctx(), n, best)))) }
    }
    for (f, found) in at.iter_mut().zip(found) { f.around.near = Arc::new(found) }
    Ok(())
}

/// How many indexes there were to look in, and what went wrong in those that were left out.
fn shards(at: &[Frozen], failed: &[(usize, EsError)]) -> Value {
    let mut v = json!({"total": at.len(), "successful": at.len() - failed.len(), "skipped": 0, "failed": failed.len()});
    if !failed.is_empty() { v["failures"] = failed.iter().map(|(n, e)| json!({"shard": 0, "index": at[*n].index.name, "node": "speir", "reason": e.body()})).collect() }
    v
}

/// The same field can be of another type in another index: whole numbers there and fractions here, for example. Has the
/// values that hits are sorted by compared as Elasticsearch does.
fn comparable(parts: &mut [Part], asked: Option<&Value>) -> Res<()> {
    let float = |o: &Out| matches!(o, Out::Float | Out::Single);
    // Without hits there's nothing to compare.
    let mut parts: Vec<&mut Part> = parts.iter_mut().filter(|p| !p.hits.is_empty()).collect();
    if parts.len() < 2 { return Ok(()) }
    for k in 0..parts[0].collect.sort.len() {
        let outs: Vec<Out> = parts.iter().map(|p| p.collect.sort[k].out.clone()).collect();
        let has = |f: &dyn Fn(&Out) -> bool| outs.iter().any(f) && !outs.iter().all(f);
        let name = || { let one = match asked { Some(Value::Array(a)) => a.get(k), one => one }; one.and_then(|v| v.as_str().or_else(|| v.as_object()?.keys().next().map(String::as_str))).unwrap_or_default() };
        if has(&|o| *o == Out::Unsigned) { return Err(EsError::bad("Can't do sort across indices, as a field has [unsigned_long] type in one index, and different type in another index!")) }
        if has(&|o| *o == Out::Ip) { return Err(EsError::unsupported(format!("sorting by [{}], an ip in one index and something else in another", name()))) }
        if has(&|o| *o == Out::Text) { return Err(EsError::bad(format!("Can't sort on field [{}]; the field has incompatible sort types: text in one index, and numbers in another", name()))) }
        if !has(&float) && !has(&|o| *o == Out::Float) { continue }
        for p in &mut parts {
            let whole = !float(&p.collect.sort[k].out);
            p.collect.sort[k].out = Out::Float;
            for h in &mut p.hits {
                if h.own.is_none() { h.own = Some(h.keys.clone()) }
                if whole && let KeyValue::Number(n) = &mut h.keys[k].value { *n = f64_key(key_i64(*n) as f64) }
            }
        }
    }
    let groups: Vec<&Out> = parts.iter().filter_map(|p| p.collapse.as_ref().map(|c| &c.out)).collect();
    if groups.windows(2).any(|w| w[0] != w[1] && (float(w[0]) != float(w[1]) || [w[0], w[1]].iter().any(|o| matches!(o, Out::Text | Out::Unsigned)))) { return Err(EsError::unsupported("[collapse] on a field that has another type in another index")) }
    Ok(())
}

/// The queries with a [_name] that match a record, and what they score.
struct Matched { of: Map<String, Value>, scores: bool }
impl Matched { fn show(self, hit: &mut Value) { if !self.of.is_empty() { hit["matched_queries"] = if self.scores { json!(self.of) } else { self.of.keys().map(|k| json!(k)).collect() } } } }
/// A condition on nested objects that has a [_name], and which nested field it's about.
pub type Condition = (String, String, Test);
/// The queries with a [_name], and the conditions on nested objects that have one.
struct Names { all: Vec<(String, Named)>, scores: bool }
enum Named { Query(Q), Test(String, Test) }
impl Names {
    fn new(queries: Vec<(String, Q)>, tests: Vec<Condition>, scores: bool) -> Self {
        let mut all: Vec<_> = queries.into_iter().map(|(n, q)| (n, Named::Query(q))).chain(tests.into_iter().map(|(n, path, t)| (n, Named::Test(path, t)))).collect();
        // Of two by the same name, the last one counts.
        let mut seen = HashSet::new();
        all.reverse();
        all.retain(|(n, _)| seen.insert(n.clone()));
        all.reverse();
        crate::score::java_order(&mut all, 16, |(n, _)| n);
        Names { all, scores }
    }
    fn of(&self, searcher: &Searcher, at: &[DocAddress]) -> Res<Vec<Matched>> {
        let mut out: Vec<Matched> = at.iter().map(|_| Matched { of: Map::new(), scores: self.scores }).collect();
        for (name, n) in &self.all {
            let found = match n {
                Named::Query(q) => scores(searcher, &**q, at, self.scores)?,
                // To Elasticsearch, a record is one more object, without any of the fields: a [match_all] finds it too.
                Named::Test(_, t) => at.iter().map(|a| Ok(Objects::open(t, None, searcher.segment_reader(a.segment_ord))?.score(a.doc_id, -1))).collect::<Res<_>>()?,
            };
            for (m, s) in out.iter_mut().zip(found) { if let Some(s) = s { m.of.insert(name.clone(), single(s)); } }
        }
        Ok(out)
    }
    fn of_object(&self, reader: &SegmentReader, doc: DocId, path: &str, object: i64) -> Res<Matched> {
        let mut out = Matched { of: Map::new(), scores: self.scores };
        for (name, n) in &self.all { if let Named::Test(p, t) = n && let Some(s) = Objects::open(t, None, reader)?.score(doc, if p == path { object } else { -1 }) { out.of.insert(name.clone(), single(s)); } }
        Ok(out)
    }
}

/// `collapse`: one hit for each value of a field.
struct Collapse { name: String, by: By, out: Out, inner: Vec<(String, Map<String, Value>)> }
impl Collapse {
    fn parse(v: &Value, m: &Mapping) -> Res<Self> {
        let o = v.as_object().ok_or_else(|| EsError::parse("[collapse] must be an object"))?;
        if let Some(k) = o.keys().find(|k| !["field", "inner_hits", "max_concurrent_group_searches"].contains(&k.as_str())) { return Err(EsError::parse(format!("[collapse] unknown field [{k}]"))) }
        let name = o.get("field").and_then(Value::as_str).ok_or_else(|| EsError::bad("no collapse field specified"))?.to_string();
        let f = m.field(&name).ok_or_else(|| EsError::bad(format!("no mapping found for `{name}` in order to collapse on")).alone())?;
        if !matches!(f.ty, Type::Keyword { wildcard: false, .. } | Type::Int { .. } | Type::Unsigned | Type::Float(_)) || f.key.is_some() { return Err(EsError::bad(format!("collapse is not supported for the field [{}] of the type [{}]", f.path, f.type_name())).alone()) }
        if !f.doc_values { return Err(EsError::bad(format!("cannot collapse on field `{name}` without `doc_values`")).alone()) }
        // The objects of a nested field aren't part of the record.
        let by = if f.nested.is_some() { By::Nothing } else { let slot = f.column()?.to_string(); if f.kind() == Kind::Keyword { By::Text(f.clone(), slot) } else { By::Number(slot, scale(&f.ty)) } };
        let list = match o.get("inner_hits") { None | Some(Value::Null) => vec![], Some(Value::Array(a)) => a.iter().collect(), Some(one) => vec![one] };
        let mut inner: Vec<(String, Map<String, Value>)> = vec![];
        for i in list {
            let mut i = i.as_object().ok_or_else(|| EsError::parse("[inner_hits] must be an object"))?.clone();
            if let Some(k) = i.keys().find(|k| !["name", "ignore_unmapped", "from", "size", "explain", "track_scores", "sort", "collapse"].contains(&k.as_str()) && !Show::KEYS.contains(&k.as_str()) && !Fetch::KEYS.contains(&k.as_str())) { return Err(EsError::parse(format!("[inner_hits] unknown field [{k}]"))) }
            i.shift_remove("ignore_unmapped");
            if i.get("collapse").is_some_and(|c| c.get("inner_hits").is_some()) { return Err(EsError::parse("[inner_hits] in the [collapse] of [inner_hits] isn't allowed")) }
            let name = i.shift_remove("name").and_then(|n| n.as_str().map(str::to_string)).ok_or_else(|| EsError::parse("inner_hits must have a [name]; set the [name] field in the inner_hits definition"))?;
            i.entry("size").or_insert(json!(3));
            if !inner.iter().any(|(n, _)| *n == name) { inner.push((name, i)) }
        }
        if !inner.is_empty() && !f.indexed { return Err(EsError::bad(format!("cannot expand `inner_hits` for collapse field `{name}`, only indexed field can retrieve `inner_hits`")).alone()) }
        Ok(Collapse { name, by, out: if f.kind() == Kind::Keyword { Out::Text } else { numbers(&f.ty).0 }, inner })
    }
    fn value(&self, v: &KeyValue) -> Value { let s = SortField { by: By::Nothing, desc: false, missing: Miss::Last, pick: Pick::Min, out: self.out.clone(), nested: None }; sort_json(&Key { rank: 1, value: v.clone() }, &s) }
    /// The search for more hits like one of them.
    fn within(&self, inner: &Map<String, Value>, v: &KeyValue, query: Option<&Value>, post: Option<&Value>, name_scores: bool) -> Value {
        // Without a query, there's nothing in here that scores.
        let mut b = json!({"must": query.into_iter().collect::<Vec<_>>()});
        if *v == KeyValue::None { b["must_not"] = json!([{"exists": {"field": self.name}}]); b["filter"] = json!([]) } else { b["filter"] = json!([{"term": {&self.name: self.value(v)}}]) }
        if let (Some(p), Some(f)) = (post, b["filter"].as_array_mut()) { f.push(p.clone()) }
        let mut o = inner.clone();
        o.insert("query".into(), json!({"bool": b}));
        o.insert("include_named_queries_score".into(), json!(name_scores));
        // (Elasticsearch forgets about this one.)
        if let Some(Value::Object(s)) = o.get_mut("_source") { s.shift_remove("exclude_vectors"); }
        Value::Object(o)
    }
}

/// `rescore`: score the best hits again, with a query or a script that would be too slow for all of them.
struct Rescore { window: usize, by: Again }
enum Again { Query { query: Q, first: f32, second: f32, mode: String }, Script(Tried) }
fn rescores(v: Option<&Value>, ctx: &Ctx) -> Res<Vec<Rescore>> {
    let list: Vec<&Value> = match v { None | Some(Value::Null) => vec![], Some(Value::Array(a)) => a.iter().collect(), Some(one) => vec![one] };
    list.into_iter().map(|v| {
        let o = v.as_object().ok_or_else(|| EsError::parse("[rescore] must be an object"))?;
        if let Some(k) = o.keys().find(|k| !["window_size", "query", "script"].contains(&k.as_str())) { return Err(EsError::parse(format!("Speir doesn't support [{k}] in [rescore]; it has [query] and [script]"))) }
        if o.contains_key("query") && o.contains_key("script") { return Err(EsError::new(400, "parsing_exception", "Can't have more than one rescore type in a [rescore] object")) }
        let window = o.get("window_size").map_or(Ok(10), |w| w.as_u64().or_else(|| w.as_str()?.parse().ok()).ok_or_else(|| EsError::parse("[window_size] must be a whole number")))? as usize;
        let most = ctx.mapping.limit("max_rescore_window");
        if window > most { return Err(EsError::bad(format!("Rescore window [{window}] is too large. It must be less than [{most}]. This prevents allocating massive heaps for storing the results to be rescored. This limit can be set by changing the [index.max_rescore_window] index level setting."))) }
        if let Some(s) = o.get("script") { return Ok(Rescore { window, by: Again::Script(ctx.rescoring(s)?) }) }
        let q = o.get("query").and_then(Value::as_object).ok_or_else(|| EsError::parse("missing rescore type"))?;
        if let Some(k) = q.keys().find(|k| !["rescore_query", "query_weight", "rescore_query_weight", "score_mode"].contains(&k.as_str())) { return Err(EsError::parse(format!("[query] unknown field [{k}]"))) }
        let number = |k: &str| q.get(k).map_or(Ok(1.0), |w| w.as_f64().or_else(|| w.as_str()?.parse().ok()).map(|w| w as f32).ok_or_else(|| EsError::parse(format!("[query] failed to parse field [{k}]"))));
        let mode = q.get("score_mode").map_or(Some("total"), Value::as_str).unwrap_or_default().to_lowercase();
        if !["total", "multiply", "avg", "max", "min"].contains(&mode.as_str()) { return Err(EsError::bad(format!("illegal score_mode [{mode}]"))) }
        let before = ctx.unscored.replace(false);
        let query = ctx.alone(|| ctx.query(q.get("rescore_query").ok_or_else(|| EsError::parse("Required [rescore_query]"))?));
        ctx.unscored.set(before);
        Ok(Rescore { window, by: Again::Query { query: query?, first: number("query_weight")?, second: number("rescore_query_weight")?, mode } })
    }).collect()
}
impl Rescore {
    fn apply(&self, searcher: &Searcher, hits: &mut Vec<Hit>) -> Res<()> {
        let n = self.window.min(hits.len());
        match &self.by {
            Again::Query { query, first, second, mode } => {
                let at: Vec<DocAddress> = hits[..n].iter().map(|h| h.addr).collect();
                for (h, s) in hits.iter_mut().zip(scores(searcher, &**query, &at, true)?) {
                    let a = h.score * first;
                    h.score = match s { None => a, Some(s) => { let b = s * second; match mode.as_str() { "multiply" => a * b, "avg" => (a + b) / 2.0, "max" => a.max(b), "min" => a.min(b), _ => a + b } } };
                }
                for h in &mut hits[n..] { h.score *= first }
            }
            Again::Script(t) => { let at: Vec<_> = hits[..n].iter().map(|h| (h.addr, h.score)).collect(); for (h, s) in hits.iter_mut().zip(t.again(searcher, &at)?) { h.score = s } }
        }
        hits.sort_by(|a, b| compare(a, b, &[]));
        Ok(())
    }
}

/// A record as it is now, if whoever asks may see it.
pub fn record(index: &Arc<Index>, id: &str, routing: Option<&str>, only: Option<&Value>) -> Res<Option<Found>> {
    index.check_open()?;
    if routing.is_none() && index.mapping().needs_routing() { return Err(needs_routing(&index.name, id)) }
    let Some(only) = only else { return index.get(id) };
    // Read and check it in one search, so it can't change in between.
    index.refresh_record(id)?;
    let at = Frozen::new(index.clone(), Some(only.clone()), None)?;
    let mut found = run(&[at], &json!({"query": {"ids": {"values": [id]}}, "_source": {"exclude_vectors": false}, "size": 1, "version": true, "seq_no_primary_term": true}), &mut Page::default())?;
    let found = found["hits"]["hits"].as_array_mut().and_then(|h| h.pop()).map(|mut h| Found { whole: None, version: h["_version"].as_u64().unwrap_or(1), seq: h["_seq_no"].as_u64().unwrap_or(0), routing: h["_routing"].as_str().map(str::to_string), source: h["_source"].take() });
    if index.mapping().keeps_all() { return Ok(found) }
    // The rest of it, unless it changed since.
    let whole = index.get(id)?.filter(|w| found.as_ref().is_some_and(|f| f.seq == w.seq)).and_then(|w| w.whole);
    Ok(found.map(|f| Found { whole, ..f }))
}

/// How many records match, with how many indexes were asked.
pub fn count(at: &[Frozen], query: Option<&Value>) -> Res<Value> {
    let (mut n, mut failed) = (0, vec![]);
    for (i, f) in at.iter().enumerate() {
        match count_one(f, query.filter(|q| !q.is_null())) { Ok(more) => n += more, Err(e) if e.is_alone() && at.len() > 1 => failed.push((i, e)), Err(e) => return Err(e) }
    }
    if !failed.is_empty() && failed.len() == at.len() { return Err(failed.swap_remove(0).1) }
    Ok(json!({"count": n, "_shards": shards(at, &failed)}))
}
fn count_one(at: &Frozen, query: Option<&Value>) -> Res<u64> {
    let at = &at.sized(0);
    let ctx = at.ctx();
    ctx.unscored.set(true);
    let q = match query { None if !at.limited() => return Ok(at.searcher.num_docs()), None => ctx.query(&json!({"match_all": {}}))?, Some(q) => ctx.query(q)? };
    let c = Collect { sort: vec![], bases: vec![], limit: 0, after: None, keep_all: false, need_score: false, min_score: None, group: None };
    let n = at.searcher.search(&*at.visible(&ctx, q)?, &c)?.iter().map(|f| f.total).sum();
    ctx.check_failed()?;
    Ok(n)
}

/// Why a record has the score it has, or that a query doesn't match it.
pub fn explain(index: &Arc<Index>, id: &str, query: &Value, only: Option<Value>, filter: Option<Value>) -> Res<Option<Value>> {
    index.check_open()?;
    index.refresh_record(id)?;
    let at = Frozen::new(index.clone(), only, None)?;
    let mut ctx = at.ctx();
    ctx.around.filter = filter.clone();
    let one = at.visible(&ctx, ctx.query(&json!({"ids": {"values": [id]}}))?)?;
    let found = matching(&at.searcher, &*one)?.iter().enumerate().find_map(|(s, d)| Some(DocAddress::new(s as u32, d.iter().next()?)));
    ctx.check_failed()?;
    // To an alias with a filter, a record that isn't one of its own is there, but nothing matches it.
    let query = match filter { Some(f) => json!({"bool": {"must": [query], "filter": [f]}}), None => query.clone() };
    found.map(|at| crate::explain::explain(&ctx, &query, at)).transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn number_keys_keep_their_order() {
        let f = [f64::NEG_INFINITY, -2.5, -0.1, 0.0, 0.1, 7.0, f64::INFINITY];
        assert!(f.windows(2).all(|w| f64_key(w[0]) < f64_key(w[1])) && f.iter().all(|v| key_f64(f64_key(*v)) == *v));
        assert!(i64_key(i64::MIN) < i64_key(-1) && i64_key(-1) < i64_key(0) && i64_key(0) < i64_key(i64::MAX));
    }
    #[test]
    fn globs() { assert!(glob("a*c", "abbc") && glob("*", "") && glob("*.id", "x.y.id") && !glob("a*c", "abcd")); }
}
