//! Aggregations that make a few numbers out of many: sums, averages, percentiles.
use super::values::{Col, Lead, One, Shown, each_value, each_word, every_word, number};
use super::*;
use crate::dates::Unit;
use crate::numbers::java_number;
use crate::zones::Step;
use std::collections::HashSet;

/// Adds up without losing the small parts, as Elasticsearch does.
#[derive(Clone, Copy, Default)]
pub struct Sum { pub value: f64, lost: f64 }
impl Sum {
    #[inline]
    pub fn add(&mut self, v: f64) {
        if !v.is_finite() { self.value += v }
        if self.value.is_finite() {
            let more = v + self.lost;
            let sum = self.value + more;
            self.lost = more - (sum - self.value);
            self.value = sum;
        }
    }
}

/// A number, or its name for those that JSON doesn't have.
pub fn or_name(v: f64) -> Value { if v.is_finite() { json!(v) } else { json!(java_number(v)) } }

pub struct Stats { n: u64, sum: Sum, squares: Sum, min: f64, max: f64 }
impl Stats {
    pub fn new() -> Self { Stats { n: 0, sum: Sum::default(), squares: Sum::default(), min: f64::INFINITY, max: f64::NEG_INFINITY } }
    #[inline]
    pub fn add(&mut self, v: f64) { self.n += 1; self.sum.add(v); self.squares.add(v * v); if v < self.min || v.is_nan() { self.min = v } if v > self.max || v.is_nan() { self.max = v } }
    pub fn json(&self, shown: Option<&Shown>) -> Value {
        if self.n == 0 { return json!({"count": 0, "min": null, "max": null, "avg": null, "sum": 0.0}) }
        let all = [("min", self.min), ("max", self.max), ("avg", self.sum.value / self.n as f64), ("sum", self.sum.value)];
        let mut out = json!({"count": self.n});
        for (k, v) in all { out[k] = or_name(v) }
        if let Some(s) = shown { for (k, v) in all { out[format!("{k}_as_string")] = if k.starts_with("std") { json!(s.text(v)) } else { s.json(v) } } }
        out
    }
    pub fn extended(&self, sigma: f64, shown: Option<&Shown>) -> Value {
        const BOUNDS: [&str; 6] = ["upper", "lower", "upper_population", "lower_population", "upper_sampling", "lower_sampling"];
        const NAMES: [&str; 7] = ["sum_of_squares", "variance", "variance_population", "variance_sampling", "std_deviation", "std_deviation_population", "std_deviation_sampling"];
        let (mut out, n) = (self.json(shown), self.n as f64);
        if self.n == 0 {
            for k in NAMES { out[k] = Value::Null }
            out["std_deviation_bounds"] = BOUNDS.iter().map(|k| (k.to_string(), Value::Null)).collect::<Map<_, _>>().into();
            return out
        }
        let (sum, avg) = (self.sum.value, self.sum.value / n);
        let of = |over: f64| { let v = (self.squares.value - sum * sum / n) / over; if v < 0.0 { 0.0 } else { v } };
        let (whole, sample) = (of(n), if self.n == 1 { f64::NAN } else { of(n - 1.0) });
        let bounds = [avg + whole.sqrt() * sigma, avg - whole.sqrt() * sigma, avg + whole.sqrt() * sigma, avg - whole.sqrt() * sigma, avg + sample.sqrt() * sigma, avg - sample.sqrt() * sigma];
        let values = [self.squares.value, whole, whole, sample, whole.sqrt(), whole.sqrt(), sample.sqrt()];
        for (k, v) in NAMES.iter().zip(values) { out[k] = or_name(v) }
        let all = |f: &dyn Fn(f64) -> Value| Value::Object(BOUNDS.iter().zip(bounds).map(|(k, v)| (k.to_string(), f(v))).collect());
        out["std_deviation_bounds"] = all(&or_name);
        if let Some(s) = shown {
            for (k, v) in NAMES.iter().zip(values) { out[format!("{k}_as_string")] = if k.starts_with("std") { json!(s.text(v)) } else { s.json(v) } }
            out["std_deviation_bounds_as_string"] = all(&|v| json!(s.text(v)));
        }
        out
    }
}

/// Sorted, and without those that only scripts make.
fn real(all: Vec<f64>) -> Res<Vec<f64>> { match all.iter().find(|v| !v.is_finite()) { Some(v) => Err(EsError::bad(format!("Invalid value: {}", java_number(*v)))), None => Ok(sorted(all)) } }
/// The value that this part of them are below, going in a straight line between two.
pub fn quantile(sorted: &[f64], part: f64) -> f64 {
    let Some(last) = sorted.len().checked_sub(1) else { return f64::NAN };
    let at = part * last as f64;
    let (low, high) = (sorted[at.floor() as usize], sorted[(at.ceil() as usize).min(last)]);
    if low == high { low } else { low + (high - low) * at.fract() }
}
/// How many out of a hundred are below a value. Each value stands for the space halfway to its neighbours.
fn rank(sorted: &[f64], x: f64) -> f64 {
    let n = sorted.len();
    if n == 0 { return f64::NAN }
    let (first, last) = (sorted[0], sorted[n - 1]);
    let part = if first == last && x == first { 0.5 } else if x < first { 0.0 } else if x > last { 1.0 }
        else if x == first { sorted.partition_point(|v| *v <= x) as f64 / 2.0 / n as f64 }
        else if x == last { (n as f64 - (n - sorted.partition_point(|v| *v < x)) as f64 / 2.0) / n as f64 }
        else {
            // The first one with `x` in its space to the right.
            let right = |i: usize| (sorted[(i + 1).min(n - 1)] - sorted[i.min(n - 2)]) / 2.0;
            let (mut i, mut end) = (0, n - 1);
            while i < end { let middle = (i + end) / 2; if x >= sorted[middle] + right(middle) { i = middle + 1 } else { end = middle } }
            let left = if i == 0 { right(0) } else { (sorted[i] - sorted[i - 1]) / 2.0 };
            (i as f64 + (x - (sorted[i] - left)) / (left + right(i))) / n as f64
        };
    part * 100.0
}
fn sorted(mut all: Vec<f64>) -> Vec<f64> { all.sort_unstable_by(f64::total_cmp); all }

const VALUES: [&str; 5] = ["field", "missing", "format", "value_type", "script"];

impl Agg<'_> {
    fn check_values(&self, more: &[&str]) -> Res<()> { self.check(&[&VALUES[..], more].concat()) }
    /// One number, with how it's written beside it.
    fn single(&self, v: Option<f64>, shown: Option<&Shown>) -> Value {
        let mut out = json!({"value": v.map(or_name)});
        if let (Some(v), Some(s)) = (v, shown) { out["value_as_string"] = json!(s.text(v)) }
        out
    }

    pub fn metric(&self) -> Res<Value> {
        self.check_values(if self.kind == "extended_stats" { &["sigma"] } else { &[] })?;
        if self.kind == "value_count" {
            let w = self.fields(self.body)?;
            return Ok(json!({"value": self.columns(&w)?.iter().zip(self.docs).map(|(c, docs)| c.count(docs)).sum::<u64>()}))
        }
        let sigma = self.number("sigma")?.unwrap_or(2.0);
        if sigma < 0.0 { return Err(EsError::parse(format!("[sigma] must be greater than or equal to 0. Found [{sigma:?}] in [{}]", self.name))) }
        let w = self.number_fields(self.body)?;
        let mut all = Stats::new();
        for (col, docs) in self.columns(&w)?.iter().zip(self.docs) { col.each_f64(docs, |_, v| all.add(v)) }
        let shown = self.shown(&w, if ["min", "max"].contains(&self.kind) { Lead::FirstMapped } else { Lead::First })?;
        let shown = shown.as_ref();
        let some = |v: f64| (all.n > 0).then_some(v);
        Ok(match self.kind {
            "stats" => all.json(shown),
            "extended_stats" => all.extended(sigma, shown),
            "avg" => self.single(some(all.sum.value / all.n as f64), shown),
            // Infinity stands for no value at all there.
            "min" => self.single(some(all.min).filter(|v| !v.is_infinite()), shown),
            "max" => self.single(some(all.max).filter(|v| !v.is_infinite()), shown),
            _ => self.single(Some(all.sum.value), shown),
        })
    }

    pub fn cardinality(&self) -> Res<Value> {
        self.check(&["field", "missing", "value_type", "script", "precision_threshold", "execution_hint"])?;
        if let Some(p) = self.number("precision_threshold")?.filter(|p| *p < 0.0) { return Err(EsError::bad(format!("[precisionThreshold] must be greater than or equal to 0. Found [{p}] in [{}]", self.name))) }
        let w = self.fields(self.body)?;
        if let Some(f) = w.fields.iter().flatten().find(|f| f.key.is_some()) { return Err(EsError::unsupported(format!("[cardinality] of [{}], one key of a flattened field: Elasticsearch always answers 0", f.path))) }
        let (mut words, mut numbers) = (HashSet::new(), HashSet::new());
        let mut add = |one: &One| match one { One::Text(t) => { words.insert(t.clone()); } One::Int(n) => { numbers.insert(*n as u64); } One::Float(c) => { numbers.insert(c.float().to_bits()); } };
        let (mut parts, mut spans) = (vec![], HashSet::new());
        for (col, docs) in self.columns(&w)?.iter().zip(self.docs) {
            let mut without = false;
            match &*col.col {
                Col::Same(one) => if docs.len() > 0 { add(one) },
                Col::Empty => {}
                Col::Spans(c) => {
                    let own: HashSet<Vec<(i64, i64)>> = docs.iter().map(|d| c.of(d)).filter(|r| !r.is_empty()).collect();
                    for all in own { spans.insert(all.into_iter().map(|r| c.text(r)).collect::<Res<Vec<_>>>()?); }
                }
                Col::Text(c) => {
                    let mut used = vec![false; c.len()];
                    each_word(c, docs, col.missing.is_some(), |_, o| match o { Some(o) => used[o as usize] = true, None => without = true });
                    c.each(used.iter().enumerate().filter(|u| *u.1).map(|u| u.0 as u64), |_, t| add(&One::Text(t.into())))?;
                }
                Col::Int(c, scale) => {
                    let mut own = HashSet::new();
                    each_value(c, docs, col.missing.is_some().then_some(None), |v| Some(scale.of(v) as u64), |_, v| match v { Some(v) => { own.insert(v); } None => without = true });
                    parts.push(own);
                }
                Col::Float(c) => {
                    let mut own = HashSet::new();
                    each_value(c, docs, col.missing.is_some().then_some(None), |v| Some(v.to_bits()), |_, v| match v { Some(v) => { own.insert(v); } None => without = true });
                    parts.push(own);
                }
            }
            if without && let Some(m) = &col.missing { add(m) }
        }
        for p in parts { if numbers.is_empty() { numbers = p } else { numbers.extend(p) } }
        Ok(json!({"value": words.len() + numbers.len() + spans.len()}))
    }

    /// A list of numbers in the request.
    fn numbers_in(&self, k: &str) -> Res<Option<Vec<f64>>> {
        match self.body.get(k) {
            None => Ok(None),
            Some(v @ (Value::Number(_) | Value::String(_))) if let Some(n) = number(v) => Ok(Some(vec![n])),
            Some(Value::Array(a)) => Ok(Some(a.iter().map(|v| number(v).ok_or_else(|| EsError::parse(format!("[{}] failed to parse field [{k}]: For input string: {v}", self.kind)))).collect::<Res<_>>()?)),
            Some(v) => Err(EsError::new(400, "x_content_parse_exception", format!("[{}] {k} doesn't support values of type: {}", self.kind, crate::error::token(v)))),
        }
    }
    /// How Elasticsearch estimates percentiles. Here they are exact, so there's nothing to choose.
    fn check_estimate(&self) -> Res<()> {
        if self.body.get("hdr").is_some_and(|h| !h.is_null()) { return Err(EsError::unsupported("[hdr], which rounds the values that percentiles are worked out from")) }
        let hint = |of: &Value| match of.get("execution_hint").filter(|h| *h != "default" && *h != "high_accuracy") { Some(h) => Err(EsError::new(400, "x_content_parse_exception", format!("Invalid execution_hint [{}], valid values are [default, high_accuracy]", h.as_str().unwrap_or_default()))), None => Ok(()) };
        hint(self.body)?;
        if let Some(t) = self.body.get("tdigest").filter(|t| !t.is_null()) { self.check_in(t, &["compression", "execution_hint"])?; hint(t)?; if let Some(c) = number(&t["compression"]).filter(|c| *c < 0.0) { return Err(EsError::new(400, "x_content_parse_exception", format!("[compression] must be greater than or equal to 0. Found [{c:?}]"))) } }
        if let Some(c) = self.number("compression")? && c <= 0.0 { return Err(EsError::parse(format!("[compression] must be greater than 0. Found [{c:?}] in [{}]", self.name))) }
        Ok(())
    }
    fn at_points(&self, points: &[f64], value: impl Fn(f64) -> Option<f64>, shown: Option<&Shown>) -> Res<Value> {
        let keyed = self.body.get("keyed").is_none_or(Value::is_null) || self.yes("keyed")?;
        let one = |p: f64| { let v = value(p); (v.map(or_name), v.zip(shown).map(|(v, s)| s.text(v))) };
        if keyed {
            let mut out = Map::new();
            for p in points { let (v, text) = one(*p); out.insert(java_number(*p), json!(v)); if let Some(t) = text { out.insert(format!("{}_as_string", java_number(*p)), json!(t)); } }
            return Ok(json!({"values": out}))
        }
        Ok(json!({"values": points.iter().map(|p| { let (v, text) = one(*p); let mut o = json!({"key": p, "value": v}); if let Some(t) = text { o["value_as_string"] = json!(t) } o }).collect::<Vec<_>>()}))
    }
    pub fn percentiles(&self) -> Res<Value> {
        self.check_values(&["percents", "keyed", "tdigest", "hdr"])?;
        self.check_estimate()?;
        let percents = sorted(self.numbers_in("percents")?.unwrap_or_else(|| vec![1.0, 5.0, 25.0, 50.0, 75.0, 95.0, 99.0]));
        if percents.is_empty() { return Err(EsError::parse(format!("[percents] must not be empty: [{}]", self.name))) }
        if let Some(p) = percents.iter().find(|p| !(0.0..=100.0).contains(*p)) { return Err(EsError::parse(format!("percent must be in [0,100], got [{p:?}]: [{}]", self.name))) }
        if let Some(p) = percents.windows(2).find(|p| p[0] == p[1]) { return Err(EsError::parse(format!("percent [{:?}] has been specified twice: [{}]", p[0], self.name))) }
        let (all, w) = self.numbers(self.body)?;
        let all = real(all)?;
        self.at_points(&percents, |p| (!all.is_empty()).then(|| quantile(&all, p / 100.0)), self.shown(&w, Lead::First)?.as_ref())
    }
    pub fn percentile_ranks(&self) -> Res<Value> {
        self.check_values(&["values", "keyed", "tdigest", "hdr"])?;
        self.check_estimate()?;
        let values = sorted(self.numbers_in("values")?.ok_or_else(|| EsError::parse(format!("[values] must not be null: [{}]", self.name)))?);
        if values.is_empty() { return Err(EsError::parse(format!("[values] must not be an empty array: [{}]", self.name))) }
        let (all, w) = self.numbers(self.body)?;
        let all = real(all)?;
        self.at_points(&values, |v| (!all.is_empty()).then(|| rank(&all, v)), self.shown(&w, Lead::First)?.as_ref())
    }
    pub fn median_absolute_deviation(&self) -> Res<Value> {
        self.check_values(&["compression", "execution_hint"])?;
        self.check_estimate()?;
        let (all, w) = self.numbers(self.body)?;
        let all = real(all)?;
        let middle = quantile(&all, 0.5);
        let away = sorted(all.iter().map(|v| (v - middle).abs()).collect());
        Ok(self.single((!all.is_empty()).then(|| quantile(&away, 0.5)), self.shown(&w, Lead::First)?.as_ref()))
    }
    pub fn boxplot(&self) -> Res<Value> {
        self.check_values(&["compression", "execution_hint"])?;
        self.check_estimate()?;
        let (all, w) = self.numbers(self.body)?;
        let all = real(all)?;
        let of = |q| quantile(&all, q);
        let (q1, q3) = (of(0.25), of(0.75));
        let reach = 1.5 * (q3 - q1);
        let lower = all.iter().find(|v| **v > q1 - reach).copied().unwrap_or(f64::NAN);
        let upper = all.iter().rfind(|v| **v <= q3 + reach).copied().unwrap_or(f64::NEG_INFINITY);
        let values = [("min", all.first().copied().unwrap_or(f64::INFINITY)), ("max", all.last().copied().unwrap_or(f64::NEG_INFINITY)), ("q1", q1), ("q2", of(0.5)), ("q3", q3), ("lower", lower), ("upper", upper)];
        let mut out: Map<String, Value> = values.iter().map(|(k, v)| (k.to_string(), or_name(*v))).collect();
        if let Some(s) = self.shown(&w, Lead::First)? { for (k, v) in values { out.insert(format!("{k}_as_string"), json!(s.text(v))); } }
        Ok(out.into())
    }

    pub fn weighted_avg(&self) -> Res<Value> {
        self.check(&["value", "weight", "format", "value_type"])?;
        let part = |k: &str| {
            let body = self.body.get(k).filter(|b| b.is_object()).ok_or_else(|| EsError::bad(format!("Could not find field name [{k}] in multiValuesSource")))?;
            self.check_in(body, &["field", "missing", "script", "time_zone"])?;
            let w = self.fields(body)?;
            if let Some(f) = w.fields.iter().flatten().find(|f| f.kind() == crate::mapping::Kind::Keyword) { return Err(EsError::bad(format!("Expected numeric type on field [{}], but got [{}]", f.path, f.type_name())).alone()) }
            Ok((self.columns(&w)?, w))
        };
        let ((values, w), (weights, _)) = (part("value")?, part("weight")?);
        let (mut sum, mut all, mut value, mut weight) = (Sum::default(), Sum::default(), vec![], vec![]);
        for ((v, w), docs) in values.iter().zip(&weights).zip(self.docs) {
            for d in docs {
                w.of_f64(d, &mut weight);
                if weight.is_empty() { continue }
                v.of_f64(d, &mut value);
                if value.is_empty() { continue }
                if weight.len() > 1 { return Err(EsError::bad("Encountered more than one weight for a single document. Use a script to combine multiple weights-per-doc into a single value.").alone()) }
                for v in &value { sum.add(v * weight[0]); all.add(weight[0]) }
            }
        }
        Ok(self.single((all.value != 0.0).then(|| sum.value / all.value), self.shown(&w, Lead::First)?.as_ref()))
    }

    pub fn string_stats(&self) -> Res<Value> {
        self.check_values(&["show_distribution"])?;
        let w = self.fields(self.body)?;
        if let Some(f) = w.fields.iter().flatten().find(|f| f.kind() != crate::mapping::Kind::Keyword || f.ty == crate::mapping::Type::Ip) { return Err(self.wrong(f)) }
        let (mut n, mut total, mut least, mut most, mut letters): (u64, u64, u64, u64, HashMap<char, u64>) = (0, 0, u64::MAX, 0, HashMap::new());
        let mut add = |t: &str, times: u64| {
            if times == 0 { return }
            let long = t.encode_utf16().count() as u64;
            (n, total, least, most) = (n + times, total + times * long, least.min(long), most.max(long));
            for c in t.chars() { *letters.entry(c).or_default() += times }
        };
        for (col, docs) in self.columns(&w)?.iter().zip(self.docs) {
            let mut without = 0;
            match &*col.col {
                Col::Text(c) => {
                    let mut by_ord = vec![0u64; c.len()];
                    every_word(c, docs, true, |_, o| match o { Some(o) => by_ord[o as usize] += 1, None => without += 1 });
                    c.each(by_ord.iter().enumerate().filter(|(_, n)| **n > 0).map(|(o, _)| o as u64), |o, t| add(t, by_ord[o as usize]))?;
                }
                Col::Same(One::Text(t)) => add(t, docs.len() as u64),
                _ => {}
            }
            if let Some(One::Text(t)) = &col.missing { add(t, without) }
        }
        let or_null = |v: f64| if n == 0 { Value::Null } else { json!(v) };
        let part = |count: &u64| *count as f64 / total as f64;
        let mut parts: Vec<(char, f64)> = letters.iter().map(|(c, n)| (*c, part(n))).collect();
        parts.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let entropy = -parts.iter().fold(0.0, |all, (_, p)| all + p * p.log2());
        let mut out = json!({"count": n, "min_length": if n == 0 { Value::Null } else { json!(least) }, "max_length": if n == 0 { Value::Null } else { json!(most) }, "avg_length": or_null(total as f64 / n as f64), "entropy": if n == 0 { 0.0 } else { entropy }});
        if self.yes("show_distribution")? { out["distribution"] = if parts.is_empty() { Value::Null } else { parts.into_iter().map(|(c, p)| (c.to_string(), json!(p))).collect::<Map<_, _>>().into() } }
        if let Some(s) = self.shown(&w, Lead::First)? && n > 0 { for k in ["min_length", "max_length", "avg_length", "entropy"] { out[format!("{k}_as_string")] = json!(s.text(out[k].as_f64().unwrap_or(0.0))) } }
        Ok(out)
    }

    pub fn matrix_stats(&self) -> Res<Value> {
        self.check(&["fields", "missing", "mode"])?;
        let names: Vec<&str> = match &self.body["fields"] { Value::String(s) => vec![s], Value::Array(a) if !a.is_empty() => a.iter().map(|f| f.as_str().ok_or_else(|| EsError::parse("[fields] must have the names of fields"))).collect::<Res<_>>()?, _ => return Err(EsError::bad("[fields] must be given in [matrix_stats]")) };
        let mode = match self.body.get("mode").map(|m| m.as_str().unwrap_or_default().to_lowercase()).as_deref() { None => "avg".to_string(), Some(m @ ("avg" | "min" | "max" | "sum" | "median")) => m.into(), Some(m) => return Err(EsError::bad(format!("Unknown MultiValueMode [{m}]"))) };
        let missing = self.body.get("missing").filter(|m| !m.is_null());
        if missing.is_some_and(|m| !m.is_object()) { return Err(EsError::parse("[missing] in [matrix_stats] must be an object with a value for each field")) }
        let mut cols = vec![];
        for n in names {
            let mut body = json!({"field": n});
            if let Some(m) = missing.and_then(|m| m.get(n)) { body["missing"] = m.clone() }
            let w = self.number_fields_of(&body)?;
            if w.0 { cols.push((n, w.1)) }
        }
        crate::score::java_order(&mut cols, 16, |c| c.0);
        // Only the records with every field.
        let mut rows: Vec<Vec<f64>> = vec![vec![]; cols.len()];
        let mut own = vec![];
        for (s, docs) in self.docs.iter().enumerate() {
            'record: for d in docs {
                for (i, (_, col)) in cols.iter().enumerate() {
                    col[s].of_f64(d, &mut own);
                    if own.is_empty() { for r in &mut rows[..i] { r.pop(); } continue 'record }
                    own.sort_by(f64::total_cmp);
                    rows[i].push(match mode.as_str() { "min" => own[0], "max" => own[own.len() - 1], "sum" => own.iter().sum(), "median" => quantile(&own, 0.5), _ => own.iter().sum::<f64>() / own.len() as f64 });
                }
            }
        }
        let count = rows.first().map_or(0, Vec::len);
        if count == 0 { return Ok(json!({"doc_count": 0})) }
        let n = count as f64;
        let means: Vec<f64> = rows.iter().map(|r| r.iter().sum::<f64>() / n).collect();
        let moment = |i: usize, p: i32| rows[i].iter().map(|v| (v - means[i]).powi(p)).sum::<f64>();
        let together = |i: usize, j: usize| rows[i].iter().zip(&rows[j]).map(|(a, b)| (a - means[i]) * (b - means[j])).sum::<f64>() / (n - 1.0);
        let spread: Vec<f64> = (0..rows.len()).map(|i| moment(i, 2) / (n - 1.0)).collect();
        let fields: Vec<Value> = cols.iter().enumerate().map(|(i, (name, _))| {
            let two = moment(i, 2);
            let by = |f: &dyn Fn(usize) -> f64| Value::Object(cols.iter().enumerate().map(|(j, (name, _))| (name.to_string(), or_name(f(j)))).collect());
            json!({"name": name, "count": count, "mean": or_name(means[i]), "variance": or_name(spread[i]), "skewness": or_name(n.sqrt() * moment(i, 3) / two.powf(1.5)), "kurtosis": or_name(n * moment(i, 4) / (two * two)),
                "covariance": by(&|j| if i == j { spread[i] } else { together(i, j) }), "correlation": by(&|j| if i == j { 1.0 } else { together(i, j) / (spread[i] * spread[j]).sqrt() })})
        }).collect();
        Ok(json!({"doc_count": count, "fields": fields}))
    }
    /// The values of a field that isn't the only one, and whether it's mapped anywhere.
    fn number_fields_of(&self, body: &Value) -> Res<(bool, Vec<values::Vals>)> {
        let of = Agg { over: self.over, name: self.name, kind: self.kind, body, subs: None, docs: self.docs, seen: self.seen, level: self.level, whole: self.whole, within: self.within, used: Cell::new(true), moment: self.moment, gap: Cell::new(false), says: Cell::new("") };
        let w = of.number_fields(body)?;
        Ok((w.fields.iter().any(Option::is_some), of.columns(&w)?))
    }

    /// How much there is for each day, month…, of the dates that a bucket is for.
    pub fn rate(&self) -> Res<Value> {
        self.check(&["field", "missing", "format", "value_type", "script", "unit", "mode"])?;
        let outside = || EsError::bad("The rate aggregation can only be used inside a date histogram aggregation or composite aggregation with one date histogram value source");
        let around = self.within.iter().rev().find(|a| a.kind == "date_histogram").ok_or_else(|| if self.within.iter().any(|a| a.kind == "composite") { EsError::unsupported("[rate] inside [composite]") } else { outside() })?;
        let unit = match self.body.get("unit").filter(|u| !u.is_null()) { None => None, Some(u) => Some(u.as_str().and_then(super::buckets::unit).ok_or_else(|| EsError::bad(format!("Unsupported unit {u}")))?) };
        let mode = match self.body.get("mode").and_then(Value::as_str).map(str::to_lowercase).as_deref() { None => None, Some(m @ ("sum" | "value_count")) => Some(m.to_string()), Some(m) => return Err(EsError::bad(format!("Unsupported mode {m}"))) };
        let named = self.body.get("field").or(self.body.get("script")).is_some();
        if mode.is_some() && !named { return Err(EsError::bad("The mode parameter is only supported with field or script")) }
        let value = if !named { len(self.docs) as f64 } else {
            let w = self.number_fields(self.body)?;
            let (mut sum, mut n) = (Sum::default(), 0u64);
            for (col, docs) in self.columns(&w)?.iter().zip(self.docs) { col.each_f64(docs, |_, v| { sum.add(v); n += 1 }) }
            if mode.as_deref() == Some("value_count") { n as f64 } else { sum.value }
        };
        let Some((periods, start)) = around.periods else { return Ok(json!({"value": 0.0})) };
        let months = |u: Unit| match u { Unit::Month => Some(1.0), Unit::Quarter => Some(3.0), Unit::Year => Some(12.0), _ => None };
        let units = match (unit, periods.step) {
            (None, _) => 1.0,
            (Some(u), Step::Unit(of)) if months(u).is_some() => match months(of) { Some(m) => m / months(u).unwrap_or(1.0), None => return Err(EsError::bad(format!("Cannot use month-based rate unit [{}] with non-month based calendar interval histogram [{}] only week, day, hour, minute and second are supported for this histogram", super::buckets::unit_name(u), super::buckets::unit_name(of)))) },
            (Some(u), Step::Fixed(_)) if months(u).is_some() => return Err(EsError::bad(format!("Cannot use month-based rate unit [{}] with fixed interval based histogram, only week, day, hour, minute and second are supported for this histogram", super::buckets::unit_name(u)))),
            (Some(u), _) => (periods.next(start).unwrap_or(start) - start) as f64 / u.add(0, 1).unwrap_or(1) as f64,
        };
        let shown = if named { self.shown(&self.fields(self.body)?, Lead::First)? } else { self.body["format"].as_str().map(|f| crate::numbers::Decimal::parse(f).map(Shown::Number)).transpose()? };
        Ok(self.single(Some(value / units), shown.as_ref()))
    }

    pub fn top_hits(&self) -> Res<Value> {
        let o = self.body.as_object().ok_or_else(|| EsError::parse("[top_hits] must be an object"))?;
        crate::search::top_hits(&self.over.of, o, self.name, self.docs, &self.over.spans, self.level, self.whole)
    }
    /// Fields of the records that come first by another one.
    pub fn top_metrics(&self) -> Res<Value> {
        self.check(&["metrics", "sort", "size"])?;
        let sort = self.body.get("sort").ok_or_else(|| EsError::bad("Required [sort]"))?;
        if sort.as_array().is_some_and(|a| a.len() != 1) || sort.as_object().is_some_and(|o| o.len() != 1) { return Err(EsError::parse("[sort] must contain exactly one sort")) }
        let size = self.whole_number("size", 1)?.unwrap_or(1);
        if size > 10 { return Err(EsError::bad(format!("[top_metrics.size] must not be more than [10] but was [{size}]. This limit can be set by changing the [index.top_metrics_max_size] index level setting."))) }
        let asked: Vec<&Value> = match &self.body["metrics"] { Value::Array(a) if !a.is_empty() => a.iter().collect(), o @ Value::Object(_) => vec![o], _ => return Err(EsError::bad("Required [metrics]")) };
        let mut metrics = vec![];
        for m in asked {
            self.check_in(m, &["field", "missing", "script"])?;
            let w = self.fields(m)?;
            if let Some(f) = w.fields.iter().flatten().find(|f| f.made.is_some() && f.kind() == crate::mapping::Kind::Keyword) { return Err(EsError::bad(format!("top_metrics can only collect bytes that have segment ordinals but Field [{}] of type [{}] does not", f.path, f.type_name()))) }
            metrics.push((m["field"].as_str().unwrap_or_default(), self.columns(&w)?, self.family(&w)?, self.shown(&w, Lead::First)?));
        }
        let best = crate::search::top_by(&self.over.of, sort, size, self.docs, &self.over.spans, self.level, self.whole)?;
        let mut own = vec![];
        let top: Vec<Value> = best.into_iter().map(|(segment, d, key)| {
            let mut values = Map::new();
            for (name, cols, family, shown) in &metrics {
                let v = match &*cols[segment].col {
                    Col::Text(c) => match c.of(d).min() { Some(o) => One::Text(c.text(o)?).json(*family), None => Value::Null },
                    Col::Same(one @ One::Text(_)) => one.json(*family),
                    // Of several values, it's the average.
                    Col::Int(c, scale) => {
                        let (n, sum) = c.of(d).fold((0, 0i64), |(n, sum), v| (n + 1, sum.wrapping_add(v)));
                        let v = if n > 1 { (sum as f64 / f64::from(n) + 0.5).floor() as i64 } else { sum };
                        match shown { _ if n == 0 => Value::Null, _ if *family == values::Family::Unsigned => json!(crate::mapping::signed(v).to_string()), Some(s) => json!(s.text(scale.float(v))), None => json!(scale.of(v)) }
                    }
                    _ => { cols[segment].of_f64(d, &mut own); let mean = own.iter().sum::<f64>() / own.len() as f64; match shown { _ if own.is_empty() => Value::Null, Some(s) => json!(s.text(mean)), None => json!(mean) } }
                };
                values.insert(name.to_string(), v);
            }
            Ok(json!({"sort": [key], "metrics": values}))
        }).collect::<Res<_>>()?;
        Ok(json!({"top": top}))
    }
}
