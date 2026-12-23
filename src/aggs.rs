//! Aggregations. Each works on the list of matching records, so nested ones are the same code on a smaller list,
//! and every count is exact.
use crate::dates::{self, Unit};
use crate::error::{EsError, Res};
use crate::mapping::{FieldDef, Kind, Type, Typed, convert};
use crate::query::Ctx;
use crate::search::{Matches, date_or_number, matching};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use tantivy::columnar::{Column, StrColumn};

const MAX_BUCKETS: usize = 65_536;

pub fn run(ctx: &Ctx, spec: &Value, docs: &Matches) -> Res<Value> {
    let spec = spec.as_object().ok_or_else(|| EsError::parse("[aggs] must be an object"))?;
    let mut out = Map::new();
    for (name, def) in spec {
        let def = def.as_object().ok_or_else(|| EsError::parse(format!("aggregation [{name}] must be an object")))?;
        let subs = def.get("aggs").or(def.get("aggregations"));
        let mut kinds = def.iter().filter(|(k, _)| !["aggs", "aggregations", "meta"].contains(&k.as_str()));
        let (Some((kind, body)), None) = (kinds.next(), kinds.next()) else { return Err(EsError::parse(format!("aggregation [{name}] needs exactly one type"))) };
        out.insert(name.clone(), one(ctx, name, kind, body, subs, docs)?);
    }
    Ok(Value::Object(out))
}

fn one(ctx: &Ctx, name: &str, kind: &str, body: &Value, subs: Option<&Value>, docs: &Matches) -> Res<Value> {
    let a = Agg { ctx, name, kind, body, subs, docs };
    match kind {
        "terms" => a.terms(),
        "avg" | "min" | "max" | "sum" | "stats" | "value_count" => a.metric(),
        "cardinality" => a.cardinality(),
        "range" => a.range(),
        "histogram" => a.histogram(),
        "date_histogram" => a.date_histogram(),
        "filter" => { let q = ctx.query(body)?; a.bucket(json!({}), &intersect(docs, &matching(ctx.searcher, &*q)?)) }
        "filters" => a.filters(),
        "missing" => { a.check(&["field"])?; let f = a.field()?; let m = match f { None => docs.clone(), Some(f) => { let has = a.columns(f)?; keep(docs, |s, d| !has[s].has(d)) } }; a.bucket(json!({}), &m) }
        _ => Err(EsError::parse(format!("microsearch doesn't support the [{kind}] aggregation, used by [{name}]"))),
    }
}

fn keep(docs: &Matches, mut test: impl FnMut(usize, u32) -> bool) -> Matches {
    docs.iter().enumerate().map(|(s, list)| list.iter().copied().filter(|d| test(s, *d)).collect()).collect()
}
/// Both lists are sorted.
fn intersect(a: &Matches, b: &Matches) -> Matches {
    a.iter().zip(b).map(|(x, y)| { let mut i = 0; x.iter().copied().filter(|d| { while i < y.len() && y[i] < *d { i += 1 } i < y.len() && y[i] == *d }).collect() }).collect()
}
/// The words with these numbers, which must be in order. Much faster than looking up each one.
fn each_word(c: &StrColumn, ords: impl Iterator<Item = u64> + Clone, mut f: impl FnMut(u64, &str)) -> Res<()> {
    let mut at = ords.clone();
    c.dictionary().sorted_ords_to_term_cb(ords, |t| { f(at.next().unwrap(), std::str::from_utf8(t).map_err(std::io::Error::other)?); Ok(()) })?;
    Ok(())
}
fn len(docs: &Matches) -> u64 { docs.iter().map(|d| d.len() as u64).sum() }

enum Col { Text(StrColumn), Int(Column<i64>), Float(Column<f64>), Empty }
impl Col {
    fn has(&self, d: u32) -> bool { match self { Col::Text(c) => c.ords().first(d).is_some(), Col::Int(c) => c.first(d).is_some(), Col::Float(c) => c.first(d).is_some(), Col::Empty => false } }
    fn each_f64(&self, d: u32, mut f: impl FnMut(f64)) { match self { Col::Int(c) => c.values_for_doc(d).for_each(|v| f(v as f64)), Col::Float(c) => c.values_for_doc(d).for_each(f), _ => {} } }
}

struct Agg<'a> { ctx: &'a Ctx<'a>, name: &'a str, kind: &'a str, body: &'a Value, subs: Option<&'a Value>, docs: &'a Matches }

impl<'a> Agg<'a> {
    fn check(&self, allowed: &[&str]) -> Res<()> {
        let o = self.body.as_object().ok_or_else(|| EsError::parse(format!("[{}] must be an object", self.kind)))?;
        match o.keys().find(|k| !allowed.contains(&k.as_str())) { Some(k) => Err(EsError::parse(format!("microsearch doesn't support [{k}] in the [{}] aggregation [{}]", self.kind, self.name))), None => Ok(()) }
    }
    /// The field to aggregate. `None` when it isn't mapped, which gives an empty result as in Elasticsearch.
    fn field(&self) -> Res<Option<&'a FieldDef>> {
        let n = self.body["field"].as_str().ok_or_else(|| EsError::parse(format!("[{}] needs a [field]", self.kind)))?;
        let f = self.ctx.mapping.field(n);
        if let Some(f) = f { f.column()?; }
        Ok(f)
    }
    fn number_field(&self) -> Res<Option<&'a FieldDef>> {
        match self.field()? { Some(f) if f.kind() == Kind::Keyword => Err(EsError::bad(format!("Field [{}] of type [keyword] is not supported for aggregation [{}]", f.path, self.kind))), f => Ok(f) }
    }
    fn columns(&self, f: &FieldDef) -> Res<Vec<Col>> {
        let slot = f.column()?;
        self.ctx.searcher.segment_readers().iter().map(|seg| {
            let ff = seg.fast_fields();
            Ok(match f.kind() { Kind::Keyword => ff.str(slot)?.map_or(Col::Empty, Col::Text), Kind::Float => ff.column_opt::<f64>(slot)?.map_or(Col::Empty, Col::Float), _ => ff.column_opt::<i64>(slot)?.map_or(Col::Empty, Col::Int) })
        }).collect()
    }
    fn number(&self, k: &str) -> Res<Option<f64>> { self.body.get(k).map(|v| v.as_f64().ok_or_else(|| EsError::parse(format!("[{k}] must be a number")))).transpose() }
    fn bucket(&self, mut head: Value, docs: &Matches) -> Res<Value> {
        head["doc_count"] = json!(len(docs));
        if let Some(s) = self.subs && let Value::Object(o) = run(self.ctx, s, docs)? { head.as_object_mut().unwrap().extend(o) }
        Ok(head)
    }

    fn terms(&self) -> Res<Value> {
        self.check(&["field", "size", "order", "min_doc_count", "shard_size", "show_term_doc_count_error"])?;
        let size = self.body.get("size").map_or(Ok(10), |s| s.as_u64().filter(|s| *s > 0).ok_or_else(|| EsError::bad("[size] must be greater than 0")))? as usize;
        let min = self.body.get("min_doc_count").map_or(Ok(1), |s| s.as_u64().filter(|m| *m > 0).ok_or_else(|| EsError::unsupported("[min_doc_count: 0] in [terms]")))?;
        let order: Vec<(String, bool)> = match self.body.get("order") {
            None => vec![("_count".into(), true)],
            Some(v) => v.as_array().cloned().unwrap_or_else(|| vec![v.clone()]).iter().map(|o| match o.as_object().and_then(|o| o.iter().next()) { Some((k, d)) if d == "asc" || d == "desc" => Ok((k.clone(), d == "desc")), _ => Err(EsError::parse("malformed [order] in [terms]")) }).collect::<Res<_>>()?,
        };
        if order.iter().any(|(k, _)| k != "_count" && k != "_key") { return Err(EsError::unsupported("ordering [terms] by a sub-aggregation")) }
        let mut result = json!({"doc_count_error_upper_bound": 0, "sum_other_doc_count": 0, "buckets": []});
        let Some(f) = self.field()? else { return Ok(result) };
        let cols = self.columns(f)?;

        // Count by value: within a segment by number, then joined by the value itself.
        #[derive(PartialEq, Eq, Hash, Clone, PartialOrd, Ord)]
        enum K { Text(String), Int(i64), Float(u64) }
        let float = |v: f64| if v.is_sign_negative() { !v.to_bits() } else { v.to_bits() ^ (1 << 63) };
        let mut counts: HashMap<K, u64> = HashMap::new();
        for (col, docs) in cols.iter().zip(self.docs) {
            match col {
                Col::Text(c) => {
                    let mut by_ord = vec![0u32; c.num_terms()];
                    let ords = c.ords();
                    if ords.get_cardinality().is_multivalue() {
                        let mut seen: Vec<u64> = vec![];
                        for d in docs { seen.clear(); for o in ords.values_for_doc(*d) { if !seen.contains(&o) { seen.push(o); by_ord[o as usize] += 1 } } }
                    } else {
                        let mut found = [None; 256];
                        for part in docs.chunks(found.len()) {
                            let found = &mut found[..part.len()];
                            found.fill(None);
                            ords.first_vals(part, found);
                            for o in found.iter().flatten() { by_ord[*o as usize] += 1 }
                        }
                    }
                    each_word(c, by_ord.iter().enumerate().filter(|(_, n)| **n > 0).map(|(o, _)| o as u64), |o, t| {
                        let n = by_ord[o as usize] as u64;
                        if let Some(sum) = counts.get_mut(&K::Text(t.into())) { *sum += n } else { counts.insert(K::Text(t.into()), n); }
                    })?;
                }
                Col::Int(c) => for d in docs { let mut seen = vec![]; for v in c.values_for_doc(*d) { if !seen.contains(&v) { seen.push(v); *counts.entry(K::Int(v)).or_default() += 1 } } },
                Col::Float(c) => for d in docs { let mut seen = vec![]; for v in c.values_for_doc(*d).map(float) { if !seen.contains(&v) { seen.push(v); *counts.entry(K::Float(v)).or_default() += 1 } } },
                Col::Empty => {}
            }
        }
        let all: u64 = counts.values().sum();
        let mut top: Vec<(K, u64)> = counts.into_iter().filter(|(_, n)| *n >= min).collect();
        top.sort_by(|a, b| {
            for (k, desc) in &order { let o = if k == "_count" { a.1.cmp(&b.1) } else { a.0.cmp(&b.0) }; let o = if *desc { o.reverse() } else { o }; if o.is_ne() { return o } }
            a.0.cmp(&b.0)
        });
        top.truncate(size);
        result["sum_other_doc_count"] = json!(all - top.iter().map(|t| t.1).sum::<u64>());

        // Records per chosen bucket, only when something nested needs them.
        let mut groups: Vec<Matches> = vec![];
        if self.subs.is_some() {
            groups = vec![vec![vec![]; self.docs.len()]; top.len()];
            for (s, (col, docs)) in cols.iter().zip(self.docs).enumerate() {
                let mut which: HashMap<u64, usize> = HashMap::new();
                for (b, (k, _)) in top.iter().enumerate() {
                    let raw = match (k, col) { (K::Text(t), Col::Text(c)) => c.dictionary().term_ord(t.as_bytes())?, (K::Int(v), _) => Some(*v as u64), (K::Float(v), _) => Some(*v), _ => None };
                    if let Some(r) = raw { which.insert(r, b); }
                }
                let mut put = |raw: u64, d: u32| if let Some(b) = which.get(&raw) && groups[*b][s].last() != Some(&d) { groups[*b][s].push(d) };
                for d in docs { match col { Col::Text(c) => c.ords().values_for_doc(*d).for_each(|o| put(o, *d)), Col::Int(c) => c.values_for_doc(*d).for_each(|v| put(v as u64, *d)), Col::Float(c) => c.values_for_doc(*d).for_each(|v| put(float(v), *d)), Col::Empty => {} } }
            }
        }
        let mut buckets = vec![];
        for (i, (k, n)) in top.into_iter().enumerate() {
            let mut head = match k { K::Text(t) => json!({"key": t}), K::Float(v) => json!({"key": f64::from_bits(if v >> 63 == 1 { v ^ (1 << 63) } else { !v })}), K::Int(v) => { let mut h = json!({"key": v}); if let Some(s) = date_or_number(&f.ty, v) { h["key_as_string"] = json!(s) } h } };
            buckets.push(if self.subs.is_some() { self.bucket(head, &groups[i])? } else { head["doc_count"] = json!(n); head });
        }
        result["buckets"] = json!(buckets);
        Ok(result)
    }

    fn metric(&self) -> Res<Value> {
        self.check(&["field"])?;
        let f = if self.kind == "value_count" { self.field()? } else { self.number_field()? };
        let (mut n, mut sum, mut min, mut max) = (0u64, 0f64, f64::INFINITY, f64::NEG_INFINITY);
        if let Some(f) = f {
            for (col, docs) in self.columns(f)?.iter().zip(self.docs) {
                if let Col::Text(c) = col { n += docs.iter().map(|d| c.ords().values_for_doc(*d).count() as u64).sum::<u64>(); continue }
                for d in docs { col.each_f64(*d, |v| { n += 1; sum += v; min = min.min(v); max = max.max(v) }) }
            }
        }
        let or_null = |v: f64| if n == 0 { Value::Null } else { json!(v) };
        let mut out = match self.kind {
            "value_count" => return Ok(json!({"value": n})),
            "stats" => return Ok(json!({"count": n, "min": or_null(min), "max": or_null(max), "avg": or_null(sum / n as f64), "sum": sum})),
            "avg" => json!({"value": or_null(sum / n as f64)}),
            "min" => json!({"value": or_null(min)}),
            "max" => json!({"value": or_null(max)}),
            _ => json!({"value": sum}),
        };
        if let (Some(FieldDef { ty: Type::Date(_), .. }), Some(v)) = (f, out["value"].as_f64()) { out["value_as_string"] = json!(dates::format(v as i64)) }
        Ok(out)
    }

    fn cardinality(&self) -> Res<Value> {
        self.check(&["field", "precision_threshold"])?;
        let Some(f) = self.field()? else { return Ok(json!({"value": 0})) };
        let (mut words, mut numbers) = (HashSet::new(), HashSet::new());
        for (col, docs) in self.columns(f)?.iter().zip(self.docs) {
            if let Col::Text(c) = col {
                let mut used = vec![false; c.num_terms()];
                for d in docs { for o in c.ords().values_for_doc(*d) { used[o as usize] = true } }
                each_word(c, used.iter().enumerate().filter(|u| *u.1).map(|u| u.0 as u64), |_, t| { words.insert(t.to_string()); })?;
            } else { for d in docs { match col { Col::Int(c) => numbers.extend(c.values_for_doc(*d).map(|v| v as u64)), Col::Float(c) => numbers.extend(c.values_for_doc(*d).map(f64::to_bits)), _ => {} } } }
        }
        Ok(json!({"value": words.len() + numbers.len()}))
    }

    fn range(&self) -> Res<Value> {
        self.check(&["field", "ranges", "keyed"])?;
        if self.body.get("keyed").is_some_and(|k| k != false) { return Err(EsError::unsupported("[keyed] in [range]")) }
        let f = self.number_field()?;
        let cols = f.map(|f| self.columns(f)).transpose()?;
        let mut buckets = vec![];
        for r in self.body["ranges"].as_array().ok_or_else(|| EsError::parse("[range] needs [ranges]"))? {
            if let Some(k) = r.as_object().ok_or_else(|| EsError::parse("each range must be an object"))?.keys().find(|k| !["from", "to", "key"].contains(&k.as_str())) { return Err(EsError::parse(format!("unknown key [{k}] in a range"))) }
            let edge = |k: &str| -> Res<Option<f64>> {
                match (r.get(k), f) { (None | Some(Value::Null), _) => Ok(None), (Some(v), Some(f)) if matches!(f.ty, Type::Date(_)) => Ok(convert(f, v)?.map(|t| if let Typed::Int(n) = t { n as f64 } else { 0.0 })), (Some(v), _) => v.as_f64().map(Some).ok_or_else(|| EsError::parse(format!("[{k}] must be a number"))) }
            };
            let (from, to) = (edge("from")?, edge("to")?);
            let inside = |v: f64| from.is_none_or(|a| v >= a) && to.is_none_or(|b| v < b);
            let m = match &cols { None => vec![vec![]; self.docs.len()], Some(cols) => keep(self.docs, |s, d| { let mut hit = false; cols[s].each_f64(d, |v| hit |= inside(v)); hit }) };
            let show = |v: Option<f64>| v.map_or("*".into(), |v| format!("{v:?}"));
            let mut head = json!({"key": r["key"].as_str().map(str::to_string).unwrap_or_else(|| format!("{}-{}", show(from), show(to)))});
            if let Some(v) = from { head["from"] = json!(v) }
            if let Some(v) = to { head["to"] = json!(v) }
            buckets.push(((from.unwrap_or(f64::NEG_INFINITY), to.unwrap_or(f64::INFINITY)), self.bucket(head, &m)?));
        }
        buckets.sort_by(|a, b| a.0.0.total_cmp(&b.0.0).then(a.0.1.total_cmp(&b.0.1)));
        Ok(json!({"buckets": buckets.into_iter().map(|b| b.1).collect::<Vec<_>>()}))
    }

    /// Group by `key(value)`, then fill gaps with `next` when empty buckets are wanted.
    fn group(&self, f: Option<&FieldDef>, key: impl Fn(f64) -> i64, next: impl Fn(i64) -> Option<i64>, head: impl Fn(i64) -> Value) -> Res<Value> {
        let min = self.body.get("min_doc_count").map_or(Ok(0), |m| m.as_u64().ok_or_else(|| EsError::parse("[min_doc_count] must be a whole number")))?;
        let mut groups: BTreeMap<i64, Matches> = BTreeMap::new();
        let too_many = || EsError::new(400, "too_many_buckets_exception", format!("Trying to create too many buckets. Must be less than or equal to: [{MAX_BUCKETS}]."));
        if let Some(f) = f {
            for (s, (col, docs)) in self.columns(f)?.iter().zip(self.docs).enumerate() {
                for d in docs { col.each_f64(*d, |v| { let g = &mut groups.entry(key(v)).or_insert_with(|| vec![vec![]; self.docs.len()])[s]; if g.last() != Some(d) { g.push(*d) } }) }
                if groups.len() > MAX_BUCKETS { return Err(too_many()) }
            }
        }
        let empty: Matches = vec![vec![]; self.docs.len()];
        let mut buckets = vec![];
        let mut expected: Option<i64> = None;
        for (k, m) in &groups {
            while min == 0 && let Some(e) = expected.filter(|e| e < k) {
                buckets.push(self.bucket(head(e), &empty)?);
                if buckets.len() > MAX_BUCKETS { return Err(too_many()) }
                expected = next(e);
            }
            if len(m) >= min { buckets.push(self.bucket(head(*k), m)?) }
            expected = next(*k);
        }
        Ok(json!({"buckets": buckets}))
    }

    fn histogram(&self) -> Res<Value> {
        self.check(&["field", "interval", "min_doc_count", "offset"])?;
        let step = self.number("interval")?.filter(|i| *i > 0.0).ok_or_else(|| EsError::bad("[interval] must be >0 for histogram aggregation"))?;
        let offset = self.number("offset")?.unwrap_or(0.0);
        self.group(self.number_field()?, |v| ((v - offset) / step).floor() as i64, |k| k.checked_add(1), |k| json!({"key": k as f64 * step + offset}))
    }

    fn date_histogram(&self) -> Res<Value> {
        self.check(&["field", "calendar_interval", "fixed_interval", "min_doc_count", "format"])?;
        if let Some(f) = self.body.get("format") { return Err(EsError::unsupported(format!("[format: {f}] in [date_histogram]"))) }
        let f = self.number_field()?;
        if let Some(f) = f && !matches!(f.ty, Type::Date(_)) { return Err(EsError::bad(format!("Field [{}] of type [{}] is not supported for aggregation [date_histogram]", f.path, f.type_name()))) }
        let head = |k: i64| json!({"key_as_string": dates::format(k), "key": k});
        match (self.body["calendar_interval"].as_str(), self.body["fixed_interval"].as_str()) {
            (Some(c), None) => {
                let unit = match c { "year" | "1y" => Unit::Year, "quarter" | "1q" => Unit::Quarter, "month" | "1M" => Unit::Month, "week" | "1w" => Unit::Week, "day" | "1d" => Unit::Day, "hour" | "1h" => Unit::Hour, "minute" | "1m" => Unit::Minute, _ => return Err(EsError::bad(format!("The supplied interval [{c}] could not be parsed as a calendar interval."))) };
                self.group(f, |v| unit.floor(v as i64), |k| unit.add(k, 1), head)
            }
            (None, Some(x)) => {
                let split = x.find(|c: char| !c.is_ascii_digit()).unwrap_or(x.len());
                let bad = || EsError::bad(format!("failed to parse [fixed_interval] [{x}]"));
                let unit: i64 = match &x[split..] { "ms" => 1, "s" => 1000, "m" => 60_000, "h" => 3_600_000, "d" => 86_400_000, _ => return Err(bad()) };
                let step = x[..split].parse::<i64>().ok().and_then(|n| n.checked_mul(unit)).filter(|s| *s > 0).ok_or_else(bad)?;
                self.group(f, |v| (v as i64).div_euclid(step) * step, |k| k.checked_add(step), head)
            }
            _ => Err(EsError::bad("[date_histogram] needs one of [calendar_interval] or [fixed_interval]")),
        }
    }

    fn filters(&self) -> Res<Value> {
        self.check(&["filters"])?;
        let run = |q: &Value| -> Res<Value> { self.bucket(json!({}), &intersect(self.docs, &matching(self.ctx.searcher, &*self.ctx.query(q)?)?)) };
        match &self.body["filters"] {
            Value::Object(o) => Ok(json!({"buckets": o.iter().map(|(k, q)| Ok((k.clone(), run(q)?))).collect::<Res<Map<_, _>>>()?})),
            Value::Array(a) => Ok(json!({"buckets": a.iter().map(run).collect::<Res<Vec<_>>>()?})),
            _ => Err(EsError::parse("[filters] needs [filters]")),
        }
    }
}
