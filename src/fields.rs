//! `fields`, `docvalue_fields` and `stored_fields`: values the way their fields see them. All of it is worked out from
//! the record as it was sent, through the mapping.
use crate::dates::{self, Format, Moment};
use crate::error::{EsError, Res};
use crate::geo::{self, Point};
use crate::numbers::{Decimal, java_number};
use crate::ranges::Span;
use crate::shapes::{self, P, Shape};
use crate::mapping::*;
use crate::runtime::{Got, Making, Told, inside_nested};
use crate::scripts::hits::{self, Worked};
use crate::search::glob;
use crate::vectors::Space;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;
use tantivy::DocAddress;

struct Wanted { pattern: String, formats: Option<Shown>, unmapped: bool }
/// A [format], which is one for dates, numbers or places.
#[derive(Clone)]
pub struct Shown { name: String, dates: Vec<Format>, number: Option<Decimal> }
#[derive(Default)]
pub struct Fetch { fields: Vec<Wanted>, columns: Vec<Wanted>, stored: Option<Vec<String>>, pub scripts: Vec<Worked> }
/// What else a hit is known by.
pub struct About<'a> { pub index: &'a str, pub id: &'a str, pub version: u64, pub seq: u64, pub routing: Option<&'a str>, pub ignored: &'a [String], /** What makes its runtime fields, and where it is. */ pub made: Option<(&'a Making<'a>, DocAddress)> }

fn list(v: Option<&Value>, what: &str, unmapped: bool) -> Res<Vec<Wanted>> {
    let items = match v { None | Some(Value::Null) => return Ok(vec![]), Some(Value::Array(a)) => a.iter().collect(), Some(one) => vec![one] };
    items.into_iter().map(|v| {
        let o = match v { Value::String(s) => return Ok(Wanted { pattern: s.clone(), formats: None, unmapped: false }), Value::Object(o) => o, _ => return Err(EsError::parse(format!("[{what}] must list names, or objects with a [field]"))) };
        if let Some(k) = o.keys().find(|k| !(["field", "format"].contains(&k.as_str()) || unmapped && *k == "include_unmapped")) { return Err(EsError::parse(format!("Speir doesn't support [{k}] in [{what}]"))) }
        let pattern = o.get("field").and_then(Value::as_str).ok_or_else(|| EsError::parse(format!("Required [field] in [{what}]")))?;
        let formats = match o.get("format") { None | Some(Value::Null) => None, Some(Value::String(s)) => Some(Shown { name: s.clone(), dates: dates::parse_formats(Some(s)).unwrap_or_default(), number: Decimal::parse(s).ok() }), Some(f) => return Err(EsError::parse(format!("bad [format] {f} in [{what}]"))) };
        Ok(Wanted { pattern: pattern.into(), formats, unmapped: o.get("include_unmapped") == Some(&Value::Bool(true)) })
    }).collect()
}

/// Every value at a path in a record, whether its names are nested or have dots in them.
pub fn values_at<'v>(v: &'v Value, path: &str, out: &mut Vec<&'v Value>) {
    match v {
        Value::Array(a) => for v in a { values_at(v, path, out) },
        _ if path.is_empty() => out.push(v),
        Value::Object(o) => {
            for (end, _) in path.match_indices('.').chain([(path.len(), "")]) { if let Some(v) = o.get(&path[..end]) { values_at(v, path[end..].trim_start_matches('.'), out) } }
        }
        _ => {}
    }
}

/// What a flattened field has of an object: without the words that are too long for it.
fn short_words(v: &Value, limit: usize) -> Option<Value> {
    match v {
        Value::Object(o) => { let out: Map<String, Value> = o.iter().filter_map(|(k, v)| Some((k.clone(), short_words(v, limit)?))).collect(); (!out.is_empty()).then_some(Value::Object(out)) }
        Value::Array(a) => { let mut out: Vec<Value> = a.iter().filter_map(|v| short_words(v, limit)).collect(); if out.len() < a.len() && out.len() < 2 { out.pop() } else { Some(Value::Array(out)) } }
        v => plain_text(v).is_none_or(|s| s.encode_utf16().count() <= limit).then(|| v.clone()),
    }
}

/// A date's text in the first of these formats, or in the field's own.
fn date_text(m: Moment, own: &[Format], asked: Option<&[Format]>) -> Value { json!(dates::show(m.ms, m.nanos, asked.unwrap_or(own))) }
/// A number with 32 bits, without the digits it only gets from being written with 64.
pub fn single(n: f32) -> Value { crate::numbers::java_single(n).parse::<f64>().map_or(Value::Null, |n| json!(n)) }

impl Mapping {
    /// Where in a record a field's values come from: itself, and the fields that are copied to it.
    fn sources(&self, f: &FieldDef) -> Vec<String> {
        let own = f.parent.as_ref().filter(|_| f.key.is_none()).unwrap_or(&f.path);
        // Elasticsearch takes them in an order that changes with every restart.
        std::iter::once(own.clone()).chain(self.fields().filter(|s| s.copy_to.contains(own)).map(|s| s.path.clone())).collect()
    }
    /// The vectors that a record has for a field: its own, or the one that's copied to it.
    pub fn vectors_in<'v>(&self, f: &FieldDef, source: &'v Value) -> Vec<&'v Value> {
        let (mut found, mut froms) = (vec![], self.sources(f).into_iter());
        whole_values_at(source, &froms.next().unwrap_or_default(), &mut found);
        if found.is_empty() && f.nested.is_none() { for from in froms { whole_values_at(source, &from, &mut found) } found.retain(|v| v.is_string()) }
        found
    }
    /// What a field has for one value in the record, or `Err` when it was left out of the index.
    fn seen(&self, f: &FieldDef, v: &Value, formats: Option<&Shown>) -> Result<Option<Value>, ()> {
        let formats = formats.map(|f| &f.dates[..]);
        if let Type::Range(span) = &f.ty { return if v.is_null() { Ok(None) } else { span.as_given(self, f, v, formats).map(Some) } }
        // (Empty text for a number is listed as left out, though the record doesn't say that it was.)
        let Some(v) = f.or_null(v) else { return if v.is_null() { Ok(None) } else { Err(()) } };
        if let Type::Flattened { ignore_above, .. } = f.ty && v.is_object() { return Ok(short_words(v, ignore_above)) }
        if matches!(f.ty, Type::Flattened { .. } | Type::Binary | Type::Completion { .. }) || f.key.is_some() && v.is_object() { return Ok(Some(v.clone())) }
        let typed = if f.key.is_some() { self.convert(&f.asked(), v) } else { self.convert(f, v) };
        let Ok(Some(typed)) = typed else { return Err(()) };
        Ok(Some(match (&f.ty, typed) {
            (Type::Date(own) | Type::DateNanos(own), _) => {
                let Some(m) = plain_text(v).and_then(|s| dates::parse(&s, own)) else { return Err(()) };
                date_text(if let Type::Date(_) = f.ty { Moment { nanos: 0, ..m } } else { m }, own, formats)
            }
            (Type::Bool, Typed::Int(n)) => json!(n != 0),
            (Type::Unsigned, Typed::Int(n)) => json!(signed(n)),
            (Type::Float(Precision::Single | Precision::Half), Typed::Float(n)) => single(n as f32),
            (Type::Ip, Typed::Str(s)) => json!(crate::ip::text(&s)),
            (_, Typed::Str(s)) => json!(s),
            (_, Typed::Int(n)) => json!(n),
            (_, Typed::Float(n)) => json!(n),
        }))
    }
    /// The fields a name or pattern stands for, with the name each was asked for by.
    pub fn matching(&self, pattern: &str) -> Vec<(String, Arc<FieldDef>)> {
        if !pattern.contains('*') { return self.field(pattern).map(|f| (pattern.to_string(), f)).into_iter().collect() }
        // (A runtime field stands in front of the one with the same name.)
        let mut out: Vec<(String, Arc<FieldDef>)> = self.fields().filter(|f| !self.makes(&f.path)).chain(self.runtime()).filter(|f| glob(pattern, &f.path)).map(|f| (f.path.clone(), f.clone())).collect();
        out.extend(self.aliases.iter().filter(|(a, _)| glob(pattern, a) && !self.makes(a)).filter_map(|(a, to)| Some((a.clone(), self.own(to)?.clone()))));
        out
    }
}

/// A field's values as text, for `highlight`. Those in nested objects count as the record's own.
impl Mapping {
    pub fn texts(&self, f: &FieldDef, source: &Value) -> Res<Vec<String>> {
        let (values, _) = collect(self, f, source, None, None);
        values.iter().map(|v| plain_text(v).ok_or_else(|| EsError::unsupported(format!("[no_match_size] in [highlight] on [{}] of type [{}]", f.path, f.type_name())))).collect()
    }
}

impl Fetch {
    pub const KEYS: [&'static str; 4] = ["fields", "docvalue_fields", "stored_fields", "script_fields"];
    pub fn parse(o: &Map<String, Value>) -> Res<Self> {
        let stored = match o.get("stored_fields") { None | Some(Value::Null) => None, Some(Value::String(s)) => Some(vec![s.clone()]), Some(Value::Array(a)) => Some(a.iter().map(|v| v.as_str().map(str::to_string).ok_or_else(|| EsError::parse("[stored_fields] must list names"))).collect::<Res<_>>()?), Some(_) => return Err(EsError::parse("[stored_fields] must list names")) };
        if stored.as_ref().is_some_and(|s| s.len() > 1 && s.iter().any(|f| f == "_none_")) { return Err(EsError::bad("cannot combine _none_ with other fields")) }
        Ok(Fetch { fields: list(o.get("fields"), "fields", true)?, columns: list(o.get("docvalue_fields"), "docvalue_fields", false)?, stored, scripts: hits::parse(o)? })
    }
    /// [stored_fields] without [_source] in it means that the record itself isn't wanted, unless it's asked for.
    /// So does asking for what scripts make of it.
    pub fn hides_source(&self) -> bool { self.stored.as_ref().map_or(!self.scripts.is_empty(), |s| !s.iter().any(|f| f == SOURCE)) }
    /// With it in the list, it's shown even with [_source: false].
    pub fn wants_source(&self) -> bool { self.stored.is_some() && !self.hides_source() }
    /// Leave out everything about the record, even its id.
    pub fn nothing(&self) -> bool { self.stored.as_ref().is_some_and(|s| s.iter().any(|f| f == "_none_")) }

    fn names(of: &[Wanted], m: &Mapping, f: &FieldDef) -> bool { of.iter().any(|w| glob(&w.pattern, &f.path) || m.aliases.iter().any(|(a, to)| *to == f.path && glob(&w.pattern, a))) }
    /// Whether a field's values are asked for with [fields], with [docvalue_fields], or with either.
    pub fn has_fields(&self, m: &Mapping) -> bool { self.fields.iter().any(|w| !m.matching(&w.pattern).is_empty()) }
    pub fn fetches(&self, m: &Mapping, f: &FieldDef) -> bool { Self::names(&self.fields, m, f) }
    pub fn shows(&self, m: &Mapping, f: &FieldDef) -> bool { Self::names(&self.columns, m, f) }
    pub fn reads(&self, m: &Mapping, f: &FieldDef) -> bool { self.fetches(m, f) || self.shows(m, f) }

    /// Mistakes that would come up with any record. `within`: the nested field whose objects are the hits.
    pub fn check(&self, m: &Mapping, within: Option<&str>) -> Res<()> {
        let few = |what: &str, n: usize, most: &str| { let max = m.limit(most); if n > max { Err(EsError::bad(format!("Trying to retrieve too many {what}. Must be less than or equal to: [{max}] but was [{n}]. This limit can be set by changing the [index.{most}] index level setting."))) } else { Ok(()) } };
        few("docvalue_fields", self.columns.iter().map(|w| m.matching(&w.pattern).len()).sum(), "max_docvalue_fields_search")?;
        few("script_fields", self.scripts.len(), "max_script_fields")?;
        for w in &self.fields {
            if let Some(n) = [SEQ, FIELDS, SOURCE, "_tier", "_nested_path", "_doc_count", "_feature"].iter().find(|n| **n == w.pattern) { return Err(EsError::bad(format!("error fetching [{n}]: Cannot fetch values for internal field [{n}]."))) }
            for (name, f) in m.matching(&w.pattern) {
                if f.made.is_some() && within.is_some() { return Err(inside_nested(&f)) }
                let inside = |why: String| EsError::bad(format!("error fetching [{name}]{}: {why}", if name == w.pattern { String::new() } else { format!(" which matched [{}]", w.pattern) }));
                if let (Type::Point { .. } | Type::Shape { .. }, Some(Shown { name: s, .. })) = (&f.ty, &w.formats) {
                    if s.starts_with("mvt") { return Err(EsError::unsupported("the format [mvt] in [fields]")) }
                    if !["geojson", "wkt"].contains(&s.as_str()) { return Err(inside(format!("Unrecognized geometry format [{s}]."))) }
                    continue
                }
                if let (true, Some(s)) = (has_dates(&f), &w.formats) { dates::parse_formats(Some(&s.name)).map_err(|e| if e.status == 400 { inside(e.reason) } else { e })?; continue }
                if let (true, Some(s)) = (f.made.is_some(), &w.formats) { if no_formats(&f) { return Err(inside(format!("Field [{name}] of type [{}] does not support custom formats", f.type_name()))) } Decimal::parse(&s.name)?; continue }
                if let Type::Vector(_) = f.ty { if let Some(why) = no_format(&f, w.formats.as_ref()) { return Err(inside(why)) } continue }
                if let (Type::Features { sparse: true, .. }, Some(_)) = (&f.ty, &w.formats) { return Err(inside(format!("Field [{name}] doesn't support formats."))) }
                if w.formats.is_some() { return Err(EsError::bad(format!("error fetching [{name}]{}: Field [{name}] of type [{}] doesn't support formats.", if name == w.pattern { String::new() } else { format!(" which matched [{}]", w.pattern) }, f.type_name()))) }
            }
        }
        for w in &self.columns {
            if w.pattern == "*" || [ID, SOURCE, FIELDS, "_tier"].contains(&w.pattern.as_str()) { return Err(EsError::bad(format!("Fielddata is not supported on [{}]", w.pattern))) }
            for (name, f) in m.matching(&w.pattern) {
                if f.made.is_some() && within.is_some() { return Err(inside_nested(&f)) }
                if let Type::Vector(_) = f.ty { if let Some(why) = no_format(&f, w.formats.as_ref()) { return Err(EsError::bad(why).alone()) } continue }
                if f.is_weighed() && w.formats.is_some() { return Err(EsError::bad(format!("Field [{name}] of type [{}] does not support custom formats", f.type_name())).alone()) }
                if let Type::Shape { .. } = f.ty { return Err(EsError::unsupported(format!("[docvalue_fields] on [{name}] of type [geo_shape]"))) }
                if let Some(s) = &w.formats {
                    if has_dates(&f) { dates::parse_formats(Some(&s.name))?; }
                    else if no_formats(&f) { return Err(EsError::bad(format!("Field [{name}] of type [{}] does not support custom formats", f.type_name())).alone()) }
                    else if f.ty != Type::Unsigned { Decimal::parse(&s.name)?; }
                }
                if f.made.is_none() && !(f.ty == Type::Binary && f.doc_values) && f.words_slot().is_none() && (f.nested.is_none() || within.is_some()) { f.values()?; }
            }
        }
        Ok(())
    }

    /// Add `fields` and `ignored_field_values` to a hit. One that's an object of the nested field `within` has only the
    /// fields in it.
    /// `whole` is the record as it was sent, and `source` what's kept of it.
    pub fn add(&self, m: &Mapping, about: &About, whole: &Value, source: &Value, within: Option<&str>, hit: &mut Value) -> Res<()> {
        let (mut out, mut left_out) = (json!({}), json!({}));
        for w in &self.fields { self.of_pattern(m, w, about, source, within, &mut out, &mut left_out)? }
        // Objects that have none of them aren't there. (Until here they are, so that each pattern finds them by their number.)
        without_empty(m, "", &mut out);
        let asked: Vec<String> = self.columns.iter().flat_map(|w| m.matching(&w.pattern)).map(|(name, _)| name).filter(|n| out.get(n).is_some() || left_out.get(n).is_some()).collect();
        for w in &self.columns {
            match w.pattern.as_str() { "_index" => out["_index"] = json!([about.index]), VERSION => out[VERSION] = json!([about.version]), SEQ => out[SEQ] = json!([about.seq]), _ => {} }
            for (name, f) in m.matching(&w.pattern) {
                if f.nested.as_deref() != within { continue }
                let v = if f.made.is_some() { made(&f, about, w.formats.as_ref(), true)? } else { column(m, &f, about, whole, w.formats.as_ref())? };
                // One that's in [fields] too is shown as it is there.
                if !v.is_empty() && !asked.contains(&name) { out[name] = json!(v) }
            }
        }
        for name in self.stored.iter().flatten() {
            for (name, f) in m.matching(name) {
                if !f.stored || f.is_weighed() || within.is_some() && f.nested.as_deref() != within { continue }
                let found = stored(m, &name, &f, whole)?;
                if !found.is_empty() { out[name] = json!(found) }
            }
        }
        for (key, v) in [("fields", out), ("ignored_field_values", left_out)] { if v != json!({}) { hit[key] = v } }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn of_pattern(&self, m: &Mapping, w: &Wanted, about: &About, source: &Value, within: Option<&str>, out: &mut Value, left_out: &mut Value) -> Res<()> {
        match w.pattern.as_str() { ID => out[ID] = json!([about.id]), "_index" => out["_index"] = json!([about.index]), VERSION => out[VERSION] = json!([about.version]), ROUTING => { if let Some(r) = about.routing { out[ROUTING] = json!([r]) } return Ok(()) } IGNORED => { if !about.ignored.is_empty() { out[IGNORED] = json!(about.ignored) } return Ok(()) } _ => {} }
        let mut found = m.matching(&w.pattern);
        let mut paths = if w.unmapped { m.nested_paths() } else { vec![] };
        // (Elasticsearch has no vectors for the objects, unless they're in the record.)
        if within.is_some() { found.retain(|(_, f)| f.nested.as_deref() == within && !(f.is_vector() && m.hides_vectors())); paths.retain(|p| Some(p.as_str()) == within) }
        if let Some(p) = within && m.nested_paths().iter().any(|n| m.around(n) == Some(p)) && let Some((name, _)) = m.matching(&w.pattern).iter().find(|(_, f)| f.nested.as_deref().is_some_and(|n| n != p && n.strip_prefix(p).is_some_and(|r| r.starts_with('.')))) { return Err(EsError::unsupported(format!("[{name}] in the [fields] of objects of [{p}], in a nested field further in"))) }
        if let Some(p) = within.filter(|p| m.around(p).is_some()) && (w.unmapped || found.iter().any(|(_, f)| f.nested.as_deref() == Some(p))) { return Err(EsError::unsupported(format!("[fields] of objects of [{p}], a nested field inside another; [docvalue_fields] has them"))) }
        let mut nested: BTreeSet<&str> = paths.iter().map(String::as_str).collect();
        let all_nested = if found.iter().any(|(_, f)| f.made.is_some()) { m.nested_paths() } else { vec![] };
        let mut within_objects: Vec<(&String, &str, Vec<Value>)> = vec![];
        for (name, f) in &found {
            if let Some(n) = &f.nested { nested.insert(n); continue }
            if f.made.is_some() {
                // One whose name is within a nested field is shown with each of its objects, though it's about the record.
                if let Some(n) = all_nested.iter().filter(|n| name.strip_prefix(n.as_str()).is_some_and(|rest| rest.starts_with('.'))).max_by_key(|n| n.len()) { nested.insert(n); within_objects.push((n, &name[n.len() + 1..], made(f, about, w.formats.as_ref(), false)?)); continue }
                let v = made(f, about, w.formats.as_ref(), false)?;
                if !v.is_empty() { out[name] = json!(v) }
                continue
            }
            let (kept, ignored) = if f.filled.is_some() { (told(f, about, w.formats.as_ref())?, vec![]) } else { collect(m, f, source, None, w.formats.as_ref()) };
            if !kept.is_empty() { out[name] = json!(kept) }
            if !ignored.is_empty() { left_out[name] = json!(ignored) }
        }
        // Fields in a nested object come with their object, which comes with the one around it.
        let mut inner: Vec<&str> = nested.iter().copied().filter(|n| within.is_none() && m.around(n).is_some()).collect();
        let around = |mut n: &str| { while let Some(a) = m.around(n) { n = a } m.nested_paths().into_iter().find(|p| p == n) };
        let outermost: Vec<String> = inner.iter().filter_map(|n| around(n)).collect();
        nested.retain(|n| !inner.contains(n));
        nested.extend(outermost.iter().map(String::as_str));
        inner.sort_unstable();
        if !inner.is_empty() && (w.unmapped || !within_objects.is_empty()) { return Err(EsError::unsupported("[include_unmapped] or runtime fields in the [fields] of nested objects inside others")) }
        for n in nested {
            let mut objects = vec![];
            values_at(source, n, &mut objects);
            let mut list: Vec<Value> = out[n].as_array().cloned().unwrap_or_default();
            let fresh = list.is_empty();
            for (i, o) in objects.into_iter().enumerate() {
                let mut one = json!({});
                for (name, f) in found.iter().filter(|(_, f)| f.nested.as_deref() == Some(n)) {
                    let (kept, _) = collect(m, f, o, Some(n), w.formats.as_ref());
                    if !kept.is_empty() { one[name[n.len() + 1..].to_string()] = json!(kept) }
                }
                for (_, name, v) in within_objects.iter().filter(|(of, _, v)| *of == n && !v.is_empty()) { one[*name] = json!(v) }
                if w.unmapped { let mut more = json!({}); inside(m, &w.pattern, o, n, &mut more); for (k, v) in more.as_object().into_iter().flatten() { one[k[n.len() + 1..].to_string()] = v.clone() } }
                further(m, &found, w.formats.as_ref(), o, n, &inner, &mut one);
                if fresh { list.push(one) } else if let Some(before) = list.get_mut(i) { together(m, n, before, one) }
            }
            out[n] = json!(list);
        }
        if w.unmapped { unmapped(m, &w.pattern, source, "", out) }
        Ok(())
    }
}

/// The values of a field with [store] in a record.
pub fn stored(m: &Mapping, name: &str, f: &FieldDef, whole: &Value) -> Res<Vec<Value>> {
    if f.is_special() {
        if !matches!(f.ty, Type::Point { .. }) { return Err(EsError::unsupported(format!("[stored_fields] on [{name}] of type [{}]", f.type_name()))) }
        return Ok(points(m, f, whole, None, true).into_iter().map(|p| json!(format!("{}, {}", java_number(p.lat), java_number(p.lon)))).collect())
    }
    let mut all = vec![];
    for path in m.sources(f) { values_at(whole, &path, &mut all) }
    Ok(all.into_iter().filter_map(|v| m.seen(f, v, None).ok().flatten()).collect())
}
/// What the script of a mapped field says about a record that's shown. Elasticsearch runs it again for that.
fn told(f: &Arc<FieldDef>, about: &About, formats: Option<&Shown>) -> Res<Vec<Value>> {
    let Some((all, at)) = about.made else { return Ok(vec![]) };
    Ok(all.maker(f, at.segment_ord).told(at.doc_id)?.into_iter().map(|v| match v {
        Told::At(p) => { let s = Shape::Point(P { x: p.lon, y: p.lat, z: None }); if formats.is_some_and(|f| f.name == "wkt") { json!(s.text()) } else { s.json() } }
        Told::Is(Typed::Str(w)) => if f.ty == Type::Ip { json!(crate::ip::text(&w)) } else { json!(w) },
        Told::Is(Typed::Float(n)) => json!(n),
        Told::Is(Typed::Int(n)) => match &f.ty { Type::Bool => json!(n != 0), Type::Date(own) => json!(dates::show(n, 0, formats.map_or(&own[..], |f| &f.dates))), _ => json!(n) },
    }).collect())
}

/// What's wrong with asking for vectors in a format.
fn no_format(f: &FieldDef, asked: Option<&Shown>) -> Option<String> { asked.filter(|s| !["array", "binary"].contains(&s.name.as_str())).map(|s| format!("Field [{}] of type [dense_vector] doesn't support format [{}]. Supported formats are [array, binary].", f.path, s.name)) }
/// A vector in the format that was asked for.
fn vector_in(space: Space, v: &Value, asked: Option<&Shown>) -> Option<Value> { let v = space.read(v, true).ok()?; Some(if asked.is_some_and(|s| s.name == "binary") { json!(v.text()) } else { v.json() }) }
/// Whether its values are always written the same way.
fn no_formats(f: &FieldDef) -> bool { !has_dates(f) && !matches!(f.ty, Type::Int { .. } | Type::Unsigned | Type::Float(_)) }
fn has_dates(f: &FieldDef) -> bool { f.date().is_some() || matches!(f.ty, Type::Range(Span::Date(_))) }
/// Like `values_at`, but a list of numbers may be one value.
pub fn whole_values_at<'v>(v: &'v Value, path: &str, out: &mut Vec<&'v Value>) {
    match v {
        _ if path.is_empty() => out.push(v),
        Value::Array(a) => for v in a { whole_values_at(v, path, out) },
        Value::Object(o) => for (end, _) in path.match_indices('.').chain([(path.len(), "")]) { if let Some(v) = o.get(&path[..end]) { whole_values_at(v, path[end..].trim_start_matches('.'), out) } },
        _ => {}
    }
}
/// The points of a field, or the values that aren't one. `whole`: with what stands in for null.
fn points(m: &Mapping, f: &FieldDef, source: &Value, nested: Option<&str>, whole: bool) -> Vec<Point> {
    let Type::Point { height } = f.ty else { return vec![] };
    let mut out = vec![];
    for path in m.sources(f) {
        let path = match nested { None => path.as_str(), Some(n) => match path.strip_prefix(n) { Some(p) => &p[1..], None => continue } };
        let mut found = vec![];
        whole_values_at(source, path, &mut found);
        for v in found {
            out.extend(geo::points(v, height).into_iter().filter_map(|p| match p {
                Ok(None) => f.null_value.as_ref().filter(|_| whole).and_then(|n| geo::point(n, true).ok()),
                Ok(Some(p)) if p.valid() => Some(p),
                Ok(Some(p)) if f.ignore_malformed && !p.lat.is_nan() && !p.lon.is_nan() => Some(p.around()),
                _ => None,
            }))
        }
    }
    out
}

/// A field's values in a record or, given its nested field, in one of its objects. And the ones that were left out.
pub fn collect(m: &Mapping, f: &FieldDef, source: &Value, nested: Option<&str>, formats: Option<&Shown>) -> (Vec<Value>, Vec<Value>) {
    let (mut kept, mut ignored) = (vec![], vec![]);
    let show = |s: Shape| if formats.is_some_and(|f| f.name == "wkt") { json!(s.text()) } else { s.json() };
    if let Type::Point { .. } = f.ty {
        return (points(m, f, source, nested, false).into_iter().map(|p| show(Shape::Point(P { x: p.lon, y: p.lat, z: None }))).collect(), ignored)
    }
    let copied = f.space().filter(|_| nested.is_none()).map(|s| (s, m.vectors_in(f, source)));
    if let Some((s, found)) = copied { for v in found { match vector_in(s, v, formats) { Some(Value::Array(a)) => kept.extend(a), one => kept.extend(one) } } return (kept, ignored) }
    for path in m.sources(f) {
        let path = match nested { None => path.as_str(), Some(n) => match path.strip_prefix(n) { Some(p) => &p[1..], None => continue } };
        let mut found = vec![];
        if f.is_weighed() {
            whole_values_at(source, path, &mut found);
            for v in found.into_iter().filter(|v| !v.is_null()) {
                match f.space() { Some(s) => match vector_in(s, v, formats) { Some(Value::Array(a)) => kept.extend(a), one => kept.extend(one) }, None => kept.push(if let Type::Feature { .. } = f.ty { crate::features::weight(v, &f.path, "").map_or(Value::Null, single) } else { v.clone() }) }
            }
            continue
        }
        values_at(source, path, &mut found);
        if let Type::Shape { close, clockwise, .. } = f.ty {
            for v in found.into_iter().filter(|v| !v.is_null()) {
                // (Elasticsearch doesn't list the ones it left out, nor those of points.)
                if let Ok(s) = shapes::for_field(f, v).and_then(|_| shapes::read(v, shapes::How { close, clockwise })?.shown(clockwise)) { kept.push(show(s)) }
            }
            continue
        }
        for v in found { match m.seen(f, v, formats) { Ok(v) => kept.extend(v), Err(()) => ignored.push(v.clone()) } }
    }
    (kept, ignored)
}

/// The values of a runtime field in a record, for [fields] or for [docvalue_fields].
fn made(f: &Arc<FieldDef>, about: &About, formats: Option<&Shown>, column: bool) -> Res<Vec<Value>> {
    let Some((all, at)) = about.made else { return Ok(vec![]) };
    let maker = all.maker(f, at.segment_ord);
    if matches!(f.ty, Type::Point { .. }) && !column {
        return Ok(maker.places(at.doc_id)?.into_iter().map(|p| { let s = Shape::Point(P { x: p.lon, y: p.lat, z: None }); if formats.is_some_and(|f| f.name == "wkt") { json!(s.text()) } else { s.json() } }).collect())
    }
    let number = formats.and_then(|f| f.number.as_ref());
    let mut out: Vec<Value> = match maker.of(at.doc_id)? {
        Got::Words(w) => w.into_iter().map(|w| if f.ty == Type::Ip { json!(crate::ip::text(&w)) } else { json!(w) }).collect(),
        Got::Floats(n) => n.into_iter().map(|n| if let Some(d) = number { json!(d.show(n)) } else if n.is_finite() { json!(n) } else { json!(java_number(n)) }).collect(),
        Got::Ints(n) => n.into_iter().map(|n| match &f.ty {
            Type::Bool => json!(n != 0),
            Type::Date(own) => json!(dates::show(n, 0, formats.map_or(&own[..], |f| &f.dates))),
            Type::Point { .. } => { let p = Point::of(n); json!(format!("{}, {}", java_number(p.lat), java_number(p.lon))) }
            _ => number.map_or(json!(n), |d| json!(d.show_whole(n))),
        }).collect(),
    };
    // Places are sorted as text.
    if let Type::Point { .. } = f.ty { out.sort_by(|a, b| a.as_str().cmp(&b.as_str())) }
    Ok(out)
}
/// The same as text, for `highlight`.
pub fn made_text(f: &Arc<FieldDef>, all: &Making, at: DocAddress) -> Res<Vec<String>> {
    if f.filled.is_some() { return Ok(all.maker(f, at.segment_ord).told(at.doc_id)?.into_iter().filter_map(|t| if let Told::Is(Typed::Str(w)) = t { Some(w) } else { None }).collect()) }
    match all.maker(f, at.segment_ord).of(at.doc_id)? { Got::Words(w) => Ok(w), _ => Err(EsError::unsupported(format!("[highlight] on the runtime field [{}] of type [{}]", f.path, f.type_name()))) }
}

/// The values in the order the index has them: sorted, and each keyword once.
fn column(m: &Mapping, f: &FieldDef, about: &About, source: &Value, formats: Option<&Shown>) -> Res<Vec<Value>> {
    if let Some(space) = f.space() {
        // The way they are kept, even if that's not how they are in the record.
        let kept = |v: &Value| if m.hides_vectors() { Some(v.clone()) } else { Some(space.kept(space.read(v, true).ok()?).json()) };
        return Ok(m.vectors_in(f, source).into_iter().filter_map(|v| vector_in(space, &kept(v)?, formats)).collect())
    }
    let (formats, number) = (formats.map(|f| &f.dates[..]), formats.and_then(|f| f.number.as_ref()));
    let filled = match about.made.filter(|_| f.filled.is_some()) { Some((all, at)) => Some(crate::scripts::records::in_columns(all.searcher, at, f)?), None => None };
    if let Type::Point { .. } = f.ty {
        let mut codes: Vec<i64> = match &filled { Some(all) => all.iter().filter_map(|v| if let Typed::Int(n) = v { Some(*n) } else { None }).collect(), None => points(m, f, source, None, true).into_iter().map(Point::code).collect() };
        codes.sort_unstable();
        let mut shown: Vec<String> = codes.into_iter().map(|c| { let p = Point::of(c); format!("{}, {}", java_number(p.lat), java_number(p.lon)) }).collect();
        // They are sorted as text.
        shown.sort();
        return Ok(shown.into_iter().map(Value::String).collect())
    }
    if f.path == ROUTING { return Ok(about.routing.map(|r| json!(r)).into_iter().collect()) }
    if f.path == IGNORED { return Ok(about.ignored.iter().map(|r| json!(r)).collect()) }
    // A sub-field of a point has its geohash.
    let hashes: Vec<Value> = match f.path.rsplit_once('.').and_then(|(p, _)| m.own(p)).filter(|p| matches!(p.ty, Type::Point { .. })) { Some(at) => points(m, at, source, None, true).into_iter().map(|p| json!(geo::hash_text(geo::hash_code(p.code()), 12))).collect(), None => vec![] };
    let mut all: Vec<&Value> = hashes.iter().collect();
    if all.is_empty() { for path in m.sources(f) { values_at(source, &path, &mut all) } }
    if let Type::Range(span) = &f.ty {
        let mut found: Vec<_> = all.into_iter().filter_map(|v| span.read(m, f, v).ok().flatten()).collect();
        found.sort_unstable();
        found.dedup();
        return Ok(found.into_iter().map(|r| span.shown(r, formats)).collect())
    }
    // A text has its different words.
    if f.words_slot().is_some() {
        let a = m.analyzers.for_storing(f.analyzer())?;
        let texts: Vec<String> = all.into_iter().filter_map(crate::mapping::plain_text).collect();
        return Ok(texts.iter().flat_map(|t| a.words(t).list.into_iter().map(|w| w.text.into_owned())).collect::<BTreeSet<_>>().into_iter().map(Value::String).collect())
    }
    if let Type::Flattened { .. } = f.ty { let mut leaves = vec![]; for v in &all { leaves_of(v, &mut leaves) } all = leaves }
    if f.ty == Type::Binary {
        use base64::Engine as _;
        let found: BTreeSet<Vec<u8>> = all.into_iter().filter_map(bytes_of).collect();
        return Ok(found.into_iter().map(|b| json!(base64::engine::general_purpose::STANDARD.encode(b))).collect())
    }
    let mut typed: Vec<Typed> = if let Some(filled) = filled { filled } else { all.into_iter().filter_map(|v| m.convert(f, f.or_null(v)?).ok().flatten()).collect() };
    typed.sort_by(|a, b| match (a, b) { (Typed::Str(a), Typed::Str(b)) => a.cmp(b), (Typed::Int(a), Typed::Int(b)) => a.cmp(b), (Typed::Float(a), Typed::Float(b)) => a.total_cmp(b), _ => std::cmp::Ordering::Equal });
    if f.kind() == Kind::Keyword { typed.dedup() }
    Ok(typed.into_iter().map(|t| match (&f.ty, t) {
        (Type::Ip, Typed::Str(s)) => json!(crate::ip::text(&s)),
        (_, Typed::Str(s)) => json!(s),
        (ty, Typed::Float(n)) => { let n = crate::columns::scale(ty).map_or(n, |s| crate::columns::steps(n, s)); number.map_or(json!(n), |d| json!(d.show(n))) }
        (Type::Bool, Typed::Int(n)) => json!(n != 0),
        (Type::Unsigned, Typed::Int(n)) => json!(signed(n)),
        (Type::Date(own), Typed::Int(n)) => json!(dates::show(n, 0, formats.unwrap_or(own))),
        (Type::DateNanos(own), Typed::Int(n)) => json!(dates::show(n.div_euclid(1_000_000), n.rem_euclid(1_000_000) as u32, formats.unwrap_or(own))),
        (_, Typed::Int(n)) => number.map_or(json!(n), |d| json!(d.show_whole(n))),
    }).collect())
}
/// The bytes of a `binary` field.
pub fn bytes_of(v: &Value) -> Option<Vec<u8>> { use base64::Engine as _; base64::engine::general_purpose::STANDARD.decode(v.as_str()?).ok() }
fn leaves_of<'v>(v: &'v Value, out: &mut Vec<&'v Value>) {
    match v { Value::Object(o) => for v in o.values() { leaves_of(v, out) }, Value::Array(a) => for v in a { leaves_of(v, out) }, v => out.push(v) }
}

/// Put the objects of nested fields inside this object, each with its fields, in what's shown of it.
fn further(m: &Mapping, found: &[(String, Arc<FieldDef>)], formats: Option<&Shown>, object: &Value, path: &str, all: &[&str], out: &mut Value) {
    for n in m.nested_paths().iter().filter(|n| m.around(n) == Some(path) && all.iter().any(|a| a == n || a.strip_prefix(n.as_str()).is_some_and(|r| r.starts_with('.')))) {
        let mut objects = vec![];
        values_at(object, &n[path.len() + 1..], &mut objects);
        let list: Vec<Value> = objects.into_iter().map(|o| {
            let mut one = json!({});
            for (name, f) in found.iter().filter(|(_, f)| f.nested.as_deref() == Some(n)) {
                let (kept, _) = collect(m, f, o, Some(n), formats);
                if !kept.is_empty() { one[name[n.len() + 1..].to_string()] = json!(kept) }
            }
            further(m, found, formats, o, n, all, &mut one);
            one
        }).collect();
        if !list.is_empty() { out[n[path.len() + 1..].to_string()] = json!(list) }
    }
}
/// Add to what's shown of an object. Objects further in go with the ones that are there.
fn together(m: &Mapping, path: &str, into: &mut Value, more: Value) {
    let Value::Object(more) = more else { return };
    for (k, v) in more {
        let full = join(path, &k);
        match (into.get_mut(&k), v) {
            (Some(Value::Array(a)), Value::Array(b)) if m.is_nested(&full) => for (a, b) in a.iter_mut().zip(b) { together(m, &full, a, b) },
            (_, v) => into[&k] = v,
        }
    }
}
/// Leave out the objects of nested fields that have nothing to show.
fn without_empty(m: &Mapping, path: &str, v: &mut Value) {
    let Value::Object(o) = v else { return };
    for n in m.nested_paths().iter().filter(|n| if path.is_empty() { m.around(n).is_none() } else { m.around(n) == Some(path) }) {
        let k = if path.is_empty() { n.as_str() } else { &n[path.len() + 1..] };
        if let Some(Value::Array(a)) = o.get_mut(k) {
            for v in a.iter_mut() { without_empty(m, n, v) }
            a.retain(|v| v != &json!({}));
            if a.is_empty() { o.shift_remove(k); }
        }
    }
}
fn join(path: &str, key: &str) -> String { if path.is_empty() { key.to_string() } else { format!("{path}.{key}") } }

fn inside(m: &Mapping, pattern: &str, object: &Value, path: &str, out: &mut Value) {
    for (k, v) in object.as_object().into_iter().flatten() { unmapped(m, pattern, v, &if path.is_empty() { k.clone() } else { format!("{path}.{k}") }, out) }
}
/// Values that match the pattern and have no mapping.
fn unmapped(m: &Mapping, pattern: &str, v: &Value, path: &str, out: &mut Value) {
    match v {
        Value::Object(_) => {
            if !path.is_empty() && (m.field(path).is_some() || m.is_nested(path)) { return }
            inside(m, pattern, v, path, out);
        }
        // Elasticsearch puts what's further in first.
        Value::Array(a) => for deeper in [true, false] { for v in a.iter().filter(|v| (v.is_object() || v.is_array()) == deeper) { unmapped(m, pattern, v, path, out) } },
        Value::Null => {}
        v => if glob(pattern, path) && m.field(path).is_none() {
            if !out[path].is_array() { out[path] = json!([]) }
            out[path].as_array_mut().unwrap().push(v.clone());
        },
    }
}
