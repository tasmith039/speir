//! Aggregations with a bucket for each value of a field: the most common ones, the rarest, and those that stand out.
use super::buckets::Numbered;
use super::composite::Tuples;
use super::tally::{Combo, First, KEPT, Part, each_counted, too_many};
use super::values::{Coded, Col, Family, Lead, One, Scale, Shown, Vals, Wanted, each_value, each_word, objects_of};
use super::*;
use crate::dates;
use crate::mapping::{Kind, Type, Typed};
use crate::painless::{Run, Thing, V};
use crate::regexp::{Flags, translate};
use crate::score::murmur3;
use std::cmp::Ordering;
use std::collections::HashSet;

/// What the values of a field are compared with, to see which stand out: how many records there are, and how many have each value.
/// That's not there when there are so many that they're better counted again each time, only for those that are asked for.
pub struct Background { size: u64, counts: Option<HashMap<One, u64>> }
/// So many are kept.
const COMPARED: usize = 250_000;

/// A number that stands for a value, for as long as it's of this family.
pub fn raw(one: &One, family: Family) -> u64 { match one { One::Int(n) if family == Family::Float => Coded::of(*n as f64).0, One::Int(n) => *n as u64, One::Float(c) => fraction(c.float(), family), One::Text(_) => 0 } }
/// Fractions among whole numbers are only told apart by their bits, as Elasticsearch does: 0 and 0.0 are the same, 1 and 1.0 aren't.
pub fn fraction(v: f64, family: Family) -> u64 { if family == Family::Float { Coded::of(v).0 } else { v.to_bits() } }
pub fn of_raw(raw: u64, family: Family) -> One { if family == Family::Float { One::Float(Coded(raw)) } else { One::Int(raw as i64) } }
pub fn whole(scale: Scale, family: Family) -> impl Fn(i64) -> u64 { move |v| if family == Family::Float { Coded::of(scale.float(v)).0 } else { scale.of(v) as u64 } }

/// Which values are wanted.
#[derive(Default)]
pub struct Only { include: Option<Rule>, exclude: Option<Rule>, part: Option<(u64, u64)> }
enum Rule { Like(regex::Regex), List(HashSet<One>) }
impl Rule { fn has(&self, one: &One) -> bool { match self { Rule::List(l) => l.contains(one), Rule::Like(r) => matches!(one, One::Text(t) if r.is_match(t)) } } }
impl Only {
    fn wants(&self, one: &One, family: Family) -> bool {
        if self.include.as_ref().is_some_and(|r| !r.has(one)) || self.exclude.as_ref().is_some_and(|r| r.has(one)) { return false }
        self.part.is_none_or(|(part, of)| match one {
            One::Text(t) if family == Family::Ip => i64::from(murmur3(&crate::ip::of_word(t).to_be_bytes(), 31) as i32).rem_euclid(of as i64) as u64 == part,
            One::Text(t) => i64::from(murmur3(t.as_bytes(), 31) as i32).rem_euclid(of as i64) as u64 == part,
            One::Int(n) => { let z = *n as u64; let z = (z ^ (z >> 32)).wrapping_mul(0x4cd6_944c_5cc2_0b6d); let z = (z ^ (z >> 29)).wrapping_mul(0xfc12_c5b1_9d32_59e9); ((z ^ (z >> 32)) as i64).rem_euclid(of as i64) as u64 == part }
            One::Float(_) => false,
        })
    }
}

/// What a value counts for that a record has more than once: words are stored once, numbers as often as they're there.
/// The words of nested objects are stored for each object.
#[derive(Clone, Copy, PartialEq)]
pub enum Often { Once, OnceOfObjects, Each }

/// How many are in both, in what's looked at, with the value, and in all.
struct Found { both: f64, some: f64, having: f64, all: f64 }
type Heuristic = Box<dyn Fn(&Found) -> Res<f64>>;
/// One of those as a script sees it: a number of a class of its own, that's counted on while the script stays.
struct Counted(Rc<Cell<i64>>);
impl Thing for Counted {
    fn class(&self) -> &'static str { "org.elasticsearch.search.aggregations.bucket.terms.heuristic.ScriptHeuristic.LongAccessor" }
    fn whole(&self) -> Option<i64> { Some(self.0.get()) }
    fn text(&self) -> String { self.0.get().to_string() }
    fn call(&self, name: &str, args: &[V]) -> Option<Run<V>> {
        let n = self.0.get();
        if !args.is_empty() { return None }
        Some(Ok(match name { "longValue" => V::Long(n), "intValue" => V::Int(n as i32), "doubleValue" => V::Double(n as f64), "floatValue" => V::Float(n as f32), "shortValue" => V::Short(n as i16), "byteValue" => V::Byte(n as i8), "toString" => V::text(self.text()), "hashCode" => V::Int(n as i32), _ => return None }))
    }
}

/// The best `most` of these, best first. Those that are as good as each other come in the order that Lucene's `PriorityQueue`
/// gives them, when it takes these in this order.
fn best<T>(all: impl Iterator<Item = T>, most: usize, worse: impl Fn(&T, &T) -> bool) -> Vec<T> {
    fn down<T>(heap: &mut [T], worse: &impl Fn(&T, &T) -> bool) {
        let mut i = 0;
        loop {
            let (left, right) = (2 * i + 1, 2 * i + 2);
            if left >= heap.len() { return }
            let next = if right < heap.len() && worse(&heap[right], &heap[left]) { right } else { left };
            if !worse(&heap[next], &heap[i]) { return }
            heap.swap(i, next);
            i = next;
        }
    }
    let mut heap: Vec<T> = vec![];
    for x in all {
        if heap.len() < most {
            heap.push(x);
            let mut i = heap.len() - 1;
            while i > 0 && worse(&heap[i], &heap[(i - 1) / 2]) { heap.swap(i, (i - 1) / 2); i = (i - 1) / 2 }
        } else if heap.first().is_some_and(|w| worse(w, &x)) { heap[0] = x; down(&mut heap, &worse) }
    }
    let mut out = vec![];
    while !heap.is_empty() { out.push(heap.swap_remove(0)); down(&mut heap, &worse) }
    out.reverse();
    out
}

/// `a>b.c` or `a>b[c]`: the aggregations to go through, and which of the last one's numbers.
fn path(p: &str) -> Res<(Vec<&str>, Option<&str>)> {
    let steps = pipeline::steps(p)?;
    if let Some(s) = steps.iter().enumerate().find(|(i, s)| s.of.is_some() || (s.key.is_some() && i + 1 < steps.len())) { return Err(EsError::bad(format!("Can't sort by a bucket of the aggregation [{}] in path [{p}]", s.1.name))) }
    Ok((steps.iter().map(|s| s.name).collect(), steps.last().and_then(|s| s.key)))
}
const ONE_BUCKET: [&str; 8] = ["filter", "nested", "reverse_nested", "missing", "global", "sampler", "diversified_sampler", "random_sampler"];
const ONE_NUMBER: [&str; 9] = ["avg", "min", "max", "sum", "value_count", "cardinality", "median_absolute_deviation", "weighted_avg", "rate"];
const STATS: [&str; 5] = ["count", "min", "max", "avg", "sum"];
/// The other numbers of [extended_stats], and where they are in its answer.
const MORE_STATS: [(&str, &str); 13] = [("sum_of_squares", ""), ("variance", ""), ("variance_population", ""), ("variance_sampling", ""), ("std_deviation", ""), ("std_deviation_population", ""), ("std_deviation_sampling", ""),
    ("std_upper", "upper"), ("std_lower", "lower"), ("std_upper_population", "upper_population"), ("std_lower_population", "lower_population"), ("std_upper_sampling", "upper_sampling"), ("std_lower_sampling", "lower_sampling")];

/// What to sort buckets by. The number of an aggregation can be missing, which is `NaN`.
type Order = Vec<(String, bool)>;
/// The number at the end of a path in a bucket, which is known to be right.
fn number_at(bucket: &Value, p: &str, subs: Option<&Value>) -> f64 {
    let Ok((names, metric)) = path(p) else { return f64::NAN };
    let (mut at, mut defs, mut kind) = (bucket, subs, "");
    for n in &names {
        at = &at[*n];
        let def = defs.and_then(|d| d.get(*n));
        kind = def.and_then(Value::as_object).and_then(|d| d.keys().find(|k| !["aggs", "aggregations", "meta"].contains(&k.as_str()))).map_or("", String::as_str);
        defs = def.and_then(|d| d.get("aggs").or(d.get("aggregations")));
    }
    let v = match (kind, metric) {
        (k, _) if ONE_BUCKET.contains(&k) => &at["doc_count"],
        ("percentiles" | "percentile_ranks", Some(m)) => { let m = m.parse::<f64>().unwrap_or(f64::NAN); match &at["values"] { Value::Array(a) => a.iter().find(|v| v["key"].as_f64() == Some(m)).map_or(&Value::Null, |v| &v["value"]), o => &o[crate::numbers::java_number(m)] } }
        ("top_metrics", Some(m)) => &at["top"][0]["metrics"][m],
        ("extended_stats", Some(m)) => match MORE_STATS.iter().find(|s| s.0 == m) { Some((_, b)) if !b.is_empty() => &at["std_deviation_bounds"][*b], _ => &at[m] },
        (_, Some(m)) if m != "value" => &at[m],
        _ => &at["value"],
    };
    let least = kind == "min" || metric == Some("min");
    let most = kind == "max" || metric == Some("max");
    match v { Value::String(s) if s == "Infinity" => f64::INFINITY, Value::String(s) if s == "-Infinity" => f64::NEG_INFINITY, Value::Null if least => f64::INFINITY, Value::Null if most => f64::NEG_INFINITY, v => v.as_f64().unwrap_or(f64::NAN) }
}
/// Those without a number come last, whichever way it goes.
/// A gap is more than any number.
fn by_number(a: f64, b: f64) -> Ordering { a.is_nan().cmp(&b.is_nan()).then_with(|| a.partial_cmp(&b).unwrap_or(Ordering::Equal)) }

/// A bucket that's still being chosen: its value or values, how many records it has, and the numbers to sort it by.
struct Candidate<K> { key: K, n: u64, by: Vec<f64> }

impl Agg<'_> {
    /// [min_doc_count].
    pub fn least(&self) -> Res<Option<u64>> {
        let n = self.number("min_doc_count")?;
        if let Some(n) = n.filter(|n| *n < 0.0) { return Err(EsError::parse(format!("[minDocCount] must be greater than or equal to 0. Found [{n}] in [{}]", self.name))) }
        Ok(n.map(|n| n as u64))
    }
    /// What the request wants the buckets sorted by.
    pub fn order(&self, default: &[(String, bool)]) -> Res<Order> {
        let Some(v) = self.body.get("order").filter(|v| !v.is_null()) else { return Ok(default.to_vec()) };
        let bad = || EsError::parse(format!("Must specify at least one field for [order], as an object or a list of objects, in [{}]", self.name));
        let list: Vec<&Value> = match v { Value::Array(a) => a.iter().collect(), one => vec![one] };
        if list.is_empty() { return Err(bad()) }
        list.into_iter().map(|o| {
            let o = o.as_object().ok_or_else(bad)?;
            // Of several in one object, the last one counts.
            let (k, d) = o.iter().last().ok_or_else(bad)?;
            let desc = match d.as_str().map(str::to_lowercase).as_deref() { Some("asc") => false, Some("desc") => true, _ => return Err(EsError::parse(format!("Unknown order direction [{}]", d.as_str().unwrap_or_default()))) };
            if k != "_count" && k != "_key" { self.check_path(k)? }
            Ok((k.clone(), desc))
        }).collect()
    }
    /// Whether buckets can be sorted by this.
    fn check_path(&self, p: &str) -> Res<()> {
        let bad = |why: String| EsError::new(400, "invalid_path", format!("Invalid aggregation order path [{p}]. {why}"));
        let (names, metric) = path(p)?;
        let mut defs = self.subs;
        for (i, n) in names.iter().enumerate() {
            let def = defs.and_then(|d| d.get(*n)).map(|d| definition(n, d)).transpose()?.filter(|d| !pipeline::is(d.kind)).ok_or_else(|| bad(format!("The provided aggregation [{n}] either does not exist, or is a pipeline aggregation and cannot be used to sort the buckets.")))?;
            let shape = || bad("Buckets can only be sorted on a sub-aggregator path that is built out of zero or more single-bucket aggregations within the path and a final single-bucket or a metrics aggregation at the path end.".into());
            defs = def.subs;
            if i + 1 < names.len() { if ONE_BUCKET.contains(&def.kind) { continue } return Err(shape()) }
            let known = |m: &str| match def.kind {
                "stats" => STATS.contains(&m),
                "extended_stats" => STATS.contains(&m) || MORE_STATS.iter().any(|s| s.0 == m),
                "percentiles" | "percentile_ranks" => { let (k, usual) = if def.kind == "percentiles" { ("percents", &[1.0, 5.0, 25.0, 50.0, 75.0, 95.0, 99.0][..]) } else { ("values", &[][..]) }; m.parse::<f64>().is_ok_and(|m| match def.body.get(k) { None => usual.contains(&m), Some(Value::Array(a)) => a.iter().any(|v| values::number(v) == Some(m)), Some(v) => values::number(v) == Some(m) }) }
                "top_metrics" => match &def.body["metrics"] { Value::Array(a) => a.iter().any(|f| f["field"] == m), o => o["field"] == m },
                "boxplot" => ["min", "max", "q1", "q2", "q3", "lower", "upper"].contains(&m),
                "string_stats" => ["count", "min_length", "max_length", "avg_length", "entropy"].contains(&m),
                _ => m == "value",
            };
            if ONE_BUCKET.contains(&def.kind) { if metric.is_some_and(|m| m != "doc_count") { return Err(shape()) } continue }
            if ONE_NUMBER.contains(&def.kind) { if let Some(m) = metric.filter(|m| !known(m)) { return Err(bad(format!("Unknown metric name [{m}] on single-value metrics aggregation [{n}]"))) } continue }
            if !["stats", "extended_stats", "percentiles", "percentile_ranks", "top_metrics", "boxplot", "string_stats"].contains(&def.kind) { return Err(shape()) }
            match metric { None => return Err(bad("When ordering on a multi-value metrics aggregation a metric name must be specified.".into())), Some(m) if !known(m) => return Err(bad(format!("Unknown metric name [{m}] on multi-value metrics aggregation [{n}]"))), _ => {} }
        }
        Ok(())
    }
    /// Put finished buckets in order.
    pub fn sorted(&self, mut buckets: Vec<(String, Value)>, order: &Order) -> Res<Vec<(String, Value)>> {
        if matches!(order.as_slice(), [(k, false)] if k == "_key") { return Ok(buckets) }
        let at = |b: &Value, k: &str| match k { "_count" => b["doc_count"].as_f64().unwrap_or(0.0), "_key" => b["key"].as_f64().unwrap_or(0.0), p => number_at(b, p, self.subs) };
        buckets.sort_by(|(_, a), (_, b)| order.iter().map(|(k, desc)| { let o = by_number(at(a, k), at(b, k)); if *desc { o.reverse() } else { o } }).find(|o| o.is_ne()).unwrap_or(Ordering::Equal));
        Ok(buckets)
    }

    /// The numbers to sort these groups by, for each part of the order that needs one.
    fn numbers_for(&self, groups: &[Matches], order: &Order) -> Res<Vec<Vec<f64>>> {
        let mut spec = Map::new();
        for (k, _) in order { if k != "_count" && k != "_key" { let n = path(k)?.0[0]; if let Some(d) = self.subs.and_then(|s| s.get(n)) { spec.insert(n.into(), d.clone()); } } }
        let (spec, before) = (Value::Object(spec), self.over.buckets.get());
        let around = self.around(None);
        let out = groups.iter().map(|g| {
            let having = self.over.having(g);
            let made = all(&Place { over: self.over, seen: if having.contains(&true) { &having } else { self.seen }, level: self.level, whole: self.whole, within: &around, moment: self.moment }, &spec, g)?;
            // They aren't part of the answer.
            self.over.buckets.set(before);
            Ok(order.iter().map(|(k, _)| if k == "_count" || k == "_key" { 0.0 } else { number_at(&made, k, self.subs) }).collect())
        }).collect();
        out
    }
    /// Choose the first [size] of what `feed` gives, which is each value once. Only those that can still be among them are kept, so
    /// it doesn't matter how many there are. Returns how many records are in the rest too, and whether some of those can't be told.
    fn choose<K: Ord + Clone>(&self, feed: impl FnOnce(&mut dyn FnMut(&K, u64) -> Res<()>) -> Res<()>, order: &Order, min: u64, groups: impl Fn(&[Candidate<K>]) -> Res<Vec<Matches>>) -> Res<(Vec<Candidate<K>>, u64, bool)> {
        let size = self.whole_number("size", 1)?.unwrap_or(10);
        // A gap comes last while a shard chooses, and is more than any number once the answers are put together.
        let compare = |a: &Candidate<K>, b: &Candidate<K>, last: bool| {
            for (i, (k, desc)) in order.iter().enumerate() {
                let o = match k.as_str() { "_count" => a.n.cmp(&b.n), "_key" => a.key.cmp(&b.key), _ if last && a.by[i].is_nan() != b.by[i].is_nan() => return a.by[i].is_nan().cmp(&b.by[i].is_nan()), _ => by_number(a.by[i], b.by[i]) };
                if o.is_ne() { return if *desc { o.reverse() } else { o } }
            }
            a.key.cmp(&b.key)
        };
        // Elasticsearch's shards each send their best [shard_size] values, and it drops what's below [min_doc_count] after
        // that. With one index the answer is the same as there; over several, it stays exact.
        let by_key = order[0].0 == "_key";
        let several = self.over.several();
        let sent = self.whole_number("shard_size", 1)?.unwrap_or(if by_key { size } else { size + size / 2 + 10 }).max(size);
        let mut first = First::new(if several { size } else { sent }, |a: &Candidate<K>, b: &Candidate<K>| compare(a, b, !several));
        let (mut different, mut records) = (0usize, 0u64);
        let numbered = order.iter().any(|(k, _)| k != "_count" && k != "_key");
        let mut waiting = vec![];
        let settle = |waiting: &mut Vec<Candidate<K>>, first: &mut First<_, _>| -> Res<()> {
            let by = self.numbers_for(&groups(waiting)?, order)?;
            for (c, by) in waiting.drain(..).zip(by) { first.add(Candidate { by, ..c }) }
            Ok(())
        };
        feed(&mut |key, n| {
            if several && n < min { return Ok(()) }
            (different, records) = (different + 1, records + n);
            // It's no use to go on when all of them would be in the answer.
            if size > most_buckets() && different > most_buckets() && min <= 1 { self.over.count_buckets(different)? }
            let c = Candidate { key: key.clone(), n, by: vec![] };
            if !numbered { first.add(c); return Ok(()) }
            waiting.push(c);
            // A part at a time, so there's never a list of records for all of them.
            if waiting.len() == 1000 { settle(&mut waiting, &mut first)? }
            Ok(())
        })?;
        if !waiting.is_empty() { settle(&mut waiting, &mut first)? }
        let mut all = first.done();
        let unsure = !several && different >= sent && !by_key && order[0] != ("_count".into(), true);
        let mut others = records - all.iter().map(|c| c.n).sum::<u64>();
        all.retain(|c| c.n >= min);
        all.sort_by(|a, b| compare(a, b, false));
        others += all.iter().skip(size).map(|t| t.n).sum::<u64>();
        all.truncate(size);
        // With something inside, bucket() counts each one, but this many wouldn't get that far.
        if self.subs.is_none() || all.len() > most_buckets() { self.over.count_buckets(all.len())? }
        Ok((all, others, unsure))
    }

    /// How many of the records have each value that's wanted, or nothing when there are more than `most` of those.
    fn tally(&self, cols: &[Vals], docs: &Matches, family: Family, often: Often, most: usize, wanted: impl Fn(&One, u64) -> bool) -> Res<Option<HashMap<One, u64>>> {
        let (mut counts, mut over) = (HashMap::new(), false);
        let done = each_counted(&[Part { cols, docs, counts: true }], family, often, &mut |one, n| {
            if !wanted(one, n) { return Ok(()) }
            if counts.len() == most { over = true; return Err(too_many(self.kind)) }
            counts.insert(one.clone(), n);
            Ok(())
        });
        if over { return Ok(None) }
        done.map(|()| Some(counts))
    }
    /// The records that have each of these values.
    pub fn having_each(&self, w: &Wanted, cols: &[Vals], keys: &[&One], family: Family) -> Res<Vec<Matches>> {
        let mut groups = vec![nothing_like(self.docs); keys.len()];
        let mut numbered = Numbered::new();
        // Values and words are numbered from 0, so finding a bucket is looking in a list.
        let mut bucket_of = vec![];
        for (b, k) in keys.iter().enumerate() { if !matches!(k, One::Text(_)) { let n = numbered.of(raw(k, family)); if n == bucket_of.len() { bucket_of.push(b) } } }
        let known: HashMap<u64, usize> = numbered.values.iter().copied().zip(bucket_of).collect();
        let field_of: Vec<_> = w.fields.iter().zip(&self.over.spans).flat_map(|(f, s)| s.clone().map(move |_| f)).collect();
        let place = |one: &One| keys.iter().position(|k| *k == one);
        for (s, (col, docs)) in cols.iter().zip(self.docs).enumerate() {
            let mut put = |b: Option<usize>, d: u32| if let Some(b) = b { groups[b][s].push(d) };
            let missing = col.missing.as_ref().map(|m| raw(m, family));
            let mut recent = Recent::new(&known);
            match &*col.col {
                Col::Text(c) => {
                    let mut bucket_of = vec![u32::MAX; c.len()];
                    for (b, k) in keys.iter().enumerate() { if let (One::Text(t), Some(f)) = (k, field_of[s]) && let Ok(o) = c.find(f, t)? { bucket_of[o as usize] = b as u32 } }
                    let without = col.missing.as_ref().and_then(place);
                    each_word(c, docs, col.missing.is_some(), |d, o| put(match o { Some(o) => Some(bucket_of[o as usize]).filter(|b| *b != u32::MAX).map(|b| b as usize), None => without }, d));
                }
                Col::Int(c, scale) => each_value(c, docs, missing, whole(*scale, family), |d, v| put(recent.of(v), d)),
                Col::Float(c) => each_value(c, docs, missing, |v| Coded::of(v).0, |d, v| put(recent.of(v), d)),
                Col::Same(one) => { let b = if let One::Text(_) = one { place(one) } else { recent.of(raw(one, family)) }; for d in docs { put(b, d) } }
                Col::Spans(_) | Col::Empty => {}
            }
        }
        Ok(groups)
    }

    /// Which values are wanted, by [include] and [exclude].
    fn only(&self, w: &Wanted, family: Family) -> Res<Only> {
        let mut only = Only::default();
        let f = w.fields.iter().flatten().next();
        let of = |k: &str, v: &Value| -> Res<Rule> {
            match v {
                Value::String(p) => {
                    if family != Family::Text { return Err(EsError::bad(format!("Aggregation [{}] cannot support regular expression style include/exclude settings as they can only be applied to string fields. Use an array of {}", self.name, if family == Family::Ip { "values for include/exclude clauses" } else { "numeric values for include/exclude clauses used to filter numeric fields" }))) }
                    Ok(Rule::Like(regex::Regex::new(&format!("^(?:{})$", translate(p, Flags::ALL, false)?)).map_err(|e| EsError::bad(format!("[{k}] in [{}]: {e}", self.name)))?))
                }
                Value::Array(a) => Ok(Rule::List(a.iter().map(|v| Ok(match f {
                    _ if family == Family::Ip => One::Text(crate::ip::word(crate::ip::parse(&crate::mapping::plain_text(v).unwrap_or_default()).map_err(EsError::alone)?)),
                    _ if family == Family::Text => One::Text(crate::mapping::plain_text(v).ok_or_else(|| EsError::parse(format!("[{k}] in [{}] must have single values", self.name)))?),
                    Some(f) if f.date().is_some() && v.is_string() && family == Family::Int => { let formats = match self.shown(w, Lead::FirstMapped)? { Some(Shown::Date(f, _)) => f, _ => vec![] }; One::Int(dates::parse_math(v.as_str().unwrap_or_default(), &formats, self.over.ctxs[0].now, false).map_err(EsError::alone)?.ms) }
                    Some(f) if f.ty == Type::Bool => match self.over.ctxs[0].mapping.convert(f, v) { Ok(Some(Typed::Int(n))) => One::Int(n), _ => return Err(EsError::bad(format!("Cannot parse boolean [{}], expected either [true] or [false]", v.as_str().map_or_else(|| v.to_string(), str::to_string))).alone()) },
                    Some(f) if f.ty == Type::Unsigned => One::Int(crate::mapping::unsigned(v.as_u64().or_else(|| v.as_str()?.parse().ok()).ok_or_else(|| EsError::bad(format!("bad value {v} in [{k}]")))?)),
                    _ => { let n = values::number(v).ok_or_else(|| EsError::new(400, "number_format_exception", format!("For input string: {v}")).alone())?; if family == Family::Float { One::float(n) } else { One::Int(v.as_i64().unwrap_or(n as i64)) } }
                })).collect::<Res<_>>()?)),
                _ => Err(EsError::parse(format!("[{}] failed to parse field [{k}]", self.kind))),
            }
        };
        if let Some(e) = self.body.get("exclude").filter(|e| !e.is_null()) { only.exclude = Some(of("exclude", e)?) }
        match self.body.get("include") {
            None | Some(Value::Null) => {}
            Some(Value::Object(o)) => {
                if let Some(k) = o.keys().find(|k| !["partition", "num_partitions"].contains(&k.as_str())) { return Err(EsError::parse(format!("Unknown parameter in Include/Exclude clause: {k}"))) }
                let get = |k: &str| o.get(k).and_then(Value::as_u64).ok_or_else(|| EsError::parse(format!("Missing [{k}] parameter for partition-based include")));
                let (part, all) = (get("partition")?, get("num_partitions")?);
                if part >= all { return Err(EsError::parse(format!("Partition must be >=0 and < numPartition which is {all}"))) }
                if only.exclude.is_some() { return Err(EsError::bad("Cannot specify any excludes when using a partition-based include")) }
                if family == Family::Float { return Err(EsError::unsupported("[partition] in [include] on fractions")) }
                only.part = Some((part, all));
            }
            Some(i) => only.include = Some(of("include", i)?),
        }
        Ok(only)
    }
    fn check_hints(&self) -> Res<()> {
        if let Some(h) = self.body.get("execution_hint").filter(|h| !["map", "global_ordinals"].iter().any(|k| h == k) && !h.is_null()) { return Err(EsError::bad(format!("Unknown `execution_hint`: [{}], expected any of [map, global_ordinals]", h.as_str().unwrap_or_default()))) }
        if let Some(h) = self.body.get("collect_mode").filter(|h| !["depth_first", "breadth_first"].iter().any(|k| h == k) && !h.is_null()) { return Err(EsError::parse(format!("no [collect_mode] found for value [{}]", h.as_str().unwrap_or_default()))) }
        self.number("shard_min_doc_count").map(|_| ())
    }
    fn say(&self, kinds: [&'static str; 5], family: Family, mapped: bool) { self.says.set(if !mapped { kinds[4] } else { match family { Family::Text | Family::Ip => kinds[0], Family::Int => kinds[1], Family::Unsigned => kinds[2], Family::Float => kinds[3] } }) }
    /// A value with its text beside it, if it has one.
    fn head(&self, one: &One, family: Family, shown: Option<&Shown>) -> Value {
        let mut head = json!({"key": one.json(family)});
        if let (Some(s), false) = (shown, matches!(one, One::Text(_))) && !matches!(s, Shown::Plain) { head["key_as_string"] = json!(s.text(one.as_f64())) }
        head
    }

    pub fn terms(&self) -> Res<Value> {
        self.check(&["field", "size", "order", "min_doc_count", "shard_size", "show_term_doc_count_error", "format", "missing", "value_type", "script", "include", "exclude", "execution_hint", "collect_mode", "shard_min_doc_count"])?;
        self.check_hints()?;
        self.whole_number("size", 1)?;
        let (order, min) = (self.order(&[("_count".into(), true)])?, self.least()?.unwrap_or(1));
        let w = self.fields(self.body)?;
        let family = self.family(&w)?;
        let mapped = w.fields.iter().any(Option::is_some) || self.of_index(self.body) || w.missing.is_some();
        self.say(["sterms", "lterms", "ulterms", "dterms", "umterms"], family, mapped);
        if !mapped { return Ok(json!({"doc_count_error_upper_bound": 0, "sum_other_doc_count": 0, "buckets": []})) }
        let (cols, shown, only) = (self.columns(&w)?, self.shown(&w, Lead::FirstMapped)?, self.only(&w, family)?);
        let every = if min == 0 { Some(self.background_docs()?) } else { None };
        // What scripts make is only there for the records it was made for.
        let made = w.worked.is_some() || w.fields.iter().flatten().any(|f| f.made.is_some());
        let more = match &every { Some(every) if made => Some(self.of_records(every).columns(&w)?), _ => None };
        let mut parts = vec![Part { cols: &cols, docs: self.docs, counts: true }];
        if let Some(every) = &every { parts.push(Part { cols: more.as_ref().unwrap_or(&cols), docs: every, counts: false }) }
        let groups = |of: &[Candidate<One>]| self.having_each(&w, &cols, &of.iter().map(|c| &c.key).collect::<Vec<_>>(), family);
        let (top, others, unsure) = self.choose(|f| each_counted(&parts, family, Often::Once, &mut |one, n| if only.wants(one, family) { f(one, n) } else { Ok(()) }), &order, min, groups)?;
        let error = if unsure { -1 } else { 0 };
        let groups = if self.subs.is_some() { groups(&top)? } else { vec![] };
        let show_error = self.yes("show_term_doc_count_error")?;
        let mut buckets = vec![];
        for (i, c) in top.iter().enumerate() {
            let mut head = self.head(&c.key, family, shown.as_ref());
            if show_error { head["doc_count_error_upper_bound"] = json!(error) }
            buckets.push((String::new(), if self.subs.is_some() { self.bucket_of(head, &groups[i])? } else { head["doc_count"] = json!(c.n); head }));
        }
        self.list(json!({"doc_count_error_upper_bound": error, "sum_other_doc_count": others}), buckets, false)
    }
    /// Every record that may be seen, as what's being counted here.
    fn background_docs(&self) -> Res<Rc<Matches>> {
        let every = self.over.everything(false)?;
        Ok(match self.level { Level::Records => every, Level::Objects { first, .. } => Rc::new(objects_of(&every, first)) })
    }

    pub fn rare_terms(&self) -> Res<Value> {
        self.check(&["field", "max_doc_count", "precision", "include", "exclude", "missing", "format", "value_type", "script"])?;
        let most = self.whole_number("max_doc_count", 1)?.unwrap_or(1) as u64;
        if most > 100 { return Err(EsError::parse(format!("[max_doc_count] must be smaller than 100 in [{}]", self.name))) }
        let w = self.fields(self.body)?;
        let family = self.family(&w)?;
        if family == Family::Float { return Err(EsError::bad("RareTerms aggregation does not support floating point fields.").alone()) }
        let mapped = w.fields.iter().any(Option::is_some) || w.missing.is_some();
        self.say(["srareterms", "lrareterms", "lrareterms", "", "umrareterms"], family, mapped);
        if !mapped { return Ok(json!({"buckets": []})) }
        let (cols, shown, only) = (self.columns(&w)?, self.shown(&w, Lead::FirstMapped)?, self.only(&w, family)?);
        let mut all: Vec<(u64, One)> = vec![];
        each_counted(&[Part { cols: &cols, docs: self.docs, counts: true }], family, Often::Each, &mut |one, n| {
            if n <= most && only.wants(one, family) { all.push((n, one.clone())); if all.len() > most_buckets() { self.over.count_buckets(all.len())? } }
            Ok(())
        })?;
        all.sort();
        let groups = self.having_each(&w, &cols, &all.iter().map(|a| &a.1).collect::<Vec<_>>(), family)?;
        // Elasticsearch counts a record twice in all that's inside, too.
        if self.subs.is_some() && all.iter().zip(&groups).any(|((n, _), g)| *n != len(g)) { return Err(EsError::unsupported(format!("aggregations inside [rare_terms] when a record has the same number twice, as in [{}]", self.name))) }
        let buckets = all.iter().zip(groups).map(|((n, k), g)| { let mut b = self.bucket_of(self.head(k, family, shown.as_ref()), &g)?; b["doc_count"] = json!(n); Ok((String::new(), b)) }).collect::<Res<_>>()?;
        self.list(json!({}), buckets, false)
    }

    pub fn multi_terms(&self) -> Res<Value> {
        self.check(&["terms", "size", "order", "min_doc_count", "shard_size", "show_term_doc_count_error", "collect_mode", "shard_min_doc_count"])?;
        self.check_hints()?;
        let list = self.body.get("terms").and_then(Value::as_array).filter(|t| t.len() > 1).ok_or_else(|| EsError::parse(format!("The [terms] parameter in the aggregation [{}] must be present and have at least 2 fields or scripts. For a single field user terms aggregation.", self.name)))?;
        let (order, min) = (self.order(&[("_count".into(), true)])?, self.least()?.unwrap_or(1).max(1));
        let mut parts = vec![];
        for t in list {
            self.check_in(t, &["field", "missing", "value_type", "script", "format"])?;
            let of = Agg { over: self.over, name: self.name, kind: self.kind, body: t, subs: None, docs: self.docs, seen: self.seen, level: self.level, whole: self.whole, within: self.within, used: Cell::new(true), moment: self.moment, gap: Cell::new(false), says: Cell::new("") };
            let w = of.fields(t)?;
            let family = of.family(&w)?;
            let shown = of.shown(&w, Lead::FirstMapped)?;
            parts.push((of.columns(&w)?, family, shown));
        }
        let tuples = Tuples::new(parts.iter().map(|(c, f, _)| (&c[..], *f)), self.docs)?;
        match parts.len() { 2 => self.multi::<[u64; 2]>(&tuples, &parts, &order, min), 3 => self.multi::<[u64; 3]>(&tuples, &parts, &order, min), 4 => self.multi::<[u64; 4]>(&tuples, &parts, &order, min), _ => self.multi::<Box<[u64]>>(&tuples, &parts, &order, min) }
    }
    fn multi<K: Combo>(&self, tuples: &Tuples, parts: &[(Vec<Vals>, Family, Option<Shown>)], order: &Order, min: u64) -> Res<Value> {
        let groups = |of: &[Candidate<K>]| -> Res<Vec<Matches>> {
            let mut out = vec![nothing_like(self.docs); of.len()];
            let place: HashMap<&K, usize> = of.iter().enumerate().map(|(i, c)| (&c.key, i)).collect();
            tuples.each(|file, d, t| if let Some(i) = place.get(&K::of(t)) { out[*i][file].push(d) });
            Ok(out)
        };
        let (top, others, unsure) = self.choose(|f| tuples.counted(f), order, min, groups)?;
        let keys = tuples.values(&top.iter().map(|c| &c.key).collect::<Vec<_>>())?;
        let error = if unsure { -1 } else { 0 };
        let groups = if self.subs.is_some() { groups(&top)? } else { vec![] };
        let show_error = self.yes("show_term_doc_count_error")?;
        let mut buckets = vec![];
        for (i, c) in top.iter().enumerate() {
            let shown: Vec<Value> = keys[i].iter().zip(parts).map(|(k, (_, family, shown))| match shown { Some(Shown::Bool) => json!(k.as_f64() != 0.0), Some(s @ (Shown::Date(..) | Shown::Number(_))) => json!(s.text(k.as_f64())), _ if *family == Family::Unsigned => json!(k.json(*family).to_string()), _ => k.json(*family) }).collect();
            let text: Vec<String> = shown.iter().map(|v| match v { Value::String(s) => s.clone(), Value::Number(n) if n.is_f64() => crate::numbers::java_number(n.as_f64().unwrap_or(0.0)), v => v.to_string() }).collect();
            let mut head = json!({"key": shown, "key_as_string": text.join("|")});
            if show_error { head["doc_count_error_upper_bound"] = json!(error) }
            buckets.push((String::new(), if self.subs.is_some() { self.bucket_of(head, &groups[i])? } else { head["doc_count"] = json!(c.n); head }));
        }
        self.list(json!({"doc_count_error_upper_bound": error, "sum_other_doc_count": others}), buckets, false)
    }

    /// How to tell which values stand out.
    fn heuristic(&self) -> Res<Heuristic> {
        const ALL: [&str; 6] = ["jlh", "chi_square", "mutual_information", "gnd", "percentage", "script_heuristic"];
        let asked: Vec<&str> = ALL.iter().copied().filter(|k| self.body.get(k).is_some()).collect();
        let name = match asked[..] { [] => "jlh", [one] => one, _ => return Err(EsError::parse(format!("[{}] can only have one of [{}]", self.name, ALL.join(", ")))) };
        let o = self.body.get(name).cloned().unwrap_or(json!({}));
        self.check_in(&o, match name { "chi_square" | "mutual_information" => &["include_negatives", "background_is_superset"], "gnd" => &["background_is_superset"], "script_heuristic" => &["script"], _ => &[] })?;
        let yes = |k: &str, d: bool| o.get(k).map_or(Ok(d), |v| v.as_bool().ok_or_else(|| EsError::parse(format!("[{k}] must be true or false"))));
        let (negatives, superset) = (yes("include_negatives", false)?, yes("background_is_superset", true)?);
        // Those with and without the value, inside and outside of what's looked at.
        let check = move |f: &Found| {
            let not = |a: &str, b: &str| Err(EsError::bad(format!("{a} > {b}, does your background filter not include all documents in the bucket? If so and it is intentional, set \"background_is_superset\": false")));
            if !superset { Ok(()) } else if f.both > f.having { not("subsetFreq", "supersetFreq") } else if f.some > f.all { not("subsetSize", "supersetSize") } else if f.having - f.both > f.all - f.some { not("supersetFreq - subsetFreq", "supersetSize - subsetSize") } else { Ok(()) }
        };
        let table = move |f: &Found| if superset { [f.both, f.some - f.both, f.having - f.both, f.all - f.having - (f.some - f.both)] } else { [f.both, f.some - f.both, f.having, f.all - f.having] };
        let sides = |[a, b, c, d]: [f64; 4]| (a + c, b + d, a + b, c + d, a + b + c + d);
        Ok(match name {
            "jlh" => Box::new(|f| { if f.some == 0.0 || f.all == 0.0 { return Ok(0.0) } let (here, there) = (f.both / f.some, f.having.max(1.0) / f.all); Ok(if here <= there { 0.0 } else { (here - there) * (here / there) }) }),
            "percentage" => Box::new(|f| Ok(if f.having == 0.0 { 0.0 } else { f.both / f.having })),
            "chi_square" => Box::new(move |f| {
                check(f)?;
                let t = table(f);
                let (with, without, inside, outside, n) = sides(t);
                if !negatives && t[0] / inside < t[2] / outside { return Ok(f64::NEG_INFINITY) }
                Ok(n * (t[0] * t[3] - t[1] * t[2]).powi(2) / (inside * with * without * outside))
            }),
            "mutual_information" => Box::new(move |f| {
                check(f)?;
                let t = table(f);
                let (with, without, inside, outside, n) = sides(t);
                if !negatives && t[0] / inside < t[2] / outside { return Ok(f64::NEG_INFINITY) }
                let part = |x: f64, a: f64, b: f64| { let (over, under, share) = ((n * x).abs(), (a * b).abs(), (x / n).abs()); if over < 1e-7 && share < 1e-7 { 0.0 } else { share * (over / under).ln() } };
                let s = (part(t[3], without, outside) + part(t[1], without, inside) + part(t[2], with, outside) + part(t[0], with, inside)) / 2f64.ln();
                Ok(if s.is_nan() { f64::NEG_INFINITY } else { s })
            }),
            "gnd" => Box::new(move |f| {
                check(f)?;
                let t = table(f);
                let (with, _, inside, _, n) = sides(t);
                if t[0] == 0.0 { return Ok(0.0) }
                if with == inside && with == t[0] { return Ok(1.0) }
                Ok((-(with.ln().max(inside.ln()) - t[0].ln()) / (n.ln() - with.ln().min(inside.ln()))).exp())
            }),
            _ => {
                let script = match o.get("script") { None => return Err(EsError::bad("Required [script]")), Some(v @ (Value::String(_) | Value::Object(_))) => crate::scripts::Script::parse(v, crate::scripts::Context::Heuristic)?, Some(v) => return Err(EsError::new(400, "x_content_parse_exception", format!("[script_heuristic] script doesn't support values of type: {}", crate::error::token(v)))) };
                let by = crate::scripts::Runner::new(&script, None);
                let all: Vec<Rc<Cell<i64>>> = ["_subset_freq", "_subset_size", "_superset_freq", "_superset_size"].into_iter().map(|n| { let c = Rc::new(Cell::new(0)); by.give(n, V::thing(Counted(c.clone()))); c }).collect();
                Box::new(move |f| {
                    for (c, n) in all.iter().zip([f.both, f.some, f.having, f.all]) { c.set(n as i64) }
                    by.run(0.0, &[])?.double().map_err(|t| EsError::bad(t.why))
                })
            }
        })
    }
    /// This one, about these records. Not about their objects, even when it's in a nested field.
    fn of_records<'b>(&'b self, docs: &'b Matches) -> Agg<'b> { Agg { over: self.over, name: self.name, kind: self.kind, body: self.body, subs: None, docs, seen: self.seen, level: &Level::Records, whole: true, within: self.within, used: Cell::new(true), says: Cell::new(""), moment: self.moment, gap: Cell::new(false) } }
    /// The records that the values here are compared with: those that match [background_filter], or all of them.
    fn compared_with(&self) -> Res<(u64, Rc<Matches>)> {
        let every = self.over.everything(true)?;
        let Some(f) = self.body.get("background_filter").filter(|f| !f.is_null()) else { return Ok((len(&every), every)) };
        let (n, docs) = self.of_records(&every).matching(&[f], true)?.remove(0);
        Ok((n, Rc::new(docs)))
    }
    /// The values that stand out, best first, given how many records have each here and in all.
    fn standing_out(&self, here: HashMap<One, u64>, family: Family, only: &Only, size: u64, mut background: impl FnMut(&[One]) -> Res<Vec<u64>>) -> Res<Vec<(One, u64, u64, f64)>> {
        let (min, heuristic) = (self.least()?.unwrap_or(3), self.heuristic()?);
        let most = self.whole_number("size", 1)?.unwrap_or(10);
        let some = len(self.docs);
        let (mut keys, mut counts) = (vec![], vec![]);
        for (k, n) in here { if n >= min && only.wants(&k, family) { keys.push(k); counts.push(n) } }
        let having = background(&keys)?;
        let mut all: Vec<(One, u64, u64, f64)> = keys.into_iter().zip(counts).zip(having).map(|((k, n), of)| { let s = heuristic(&Found { both: n as f64, some: some as f64, having: of as f64, all: size as f64 })?; Ok((k, n, of, s)) }).filter(|r| r.as_ref().map_or(true, |(.., s)| *s > 0.0)).collect::<Res<_>>()?;
        all.sort_by(|a, b| a.0.cmp(&b.0));
        // Which of those with the same score comes first is up to how Elasticsearch goes through them.
        let mut all: Vec<(String, (One, u64, u64, f64))> = all.into_iter().map(|x| (match &x.0 { One::Text(s) => s.to_string(), One::Int(n) => n.to_string(), One::Float(n) => n.float().to_string() }, x)).collect();
        all = best(all.into_iter(), most + most / 2 + 10, |a, b| a.1.3 < b.1.3);
        crate::score::java_order(&mut all, 16, |x| &x.0);
        Ok(best(all.into_iter().map(|x| x.1), most, |a, b| a.3 < b.3))
    }
    fn significant(&self, w: Option<&Wanted>, family: Family, found: Vec<(One, u64, u64, f64)>, size: u64, groups: Vec<Matches>) -> Res<Value> {
        let shown = w.map(|w| self.shown(w, Lead::FirstMapped)).transpose()?.flatten();
        let mut buckets = vec![];
        for (i, (k, n, of, score)) in found.into_iter().enumerate() {
            let mut b = self.head(&k, family, shown.as_ref());
            if self.subs.is_some() { b = self.bucket_of(b, &groups[i])? } else { self.over.count_buckets(1)?; b["doc_count"] = json!(n) }
            b["score"] = json!(score);
            b["bg_count"] = json!(of);
            buckets.push((String::new(), b));
        }
        self.list(json!({"doc_count": len(self.docs), "bg_count": size}), buckets, false)
    }
    pub fn significant_terms(&self) -> Res<Value> {
        self.check(&["field", "size", "shard_size", "min_doc_count", "shard_min_doc_count", "background_filter", "include", "exclude", "execution_hint", "format", "missing", "value_type", "script", "jlh", "chi_square", "mutual_information", "gnd", "percentage", "script_heuristic"])?;
        self.check_hints()?;
        let w = self.fields(self.body)?;
        let family = self.family(&w)?;
        if family == Family::Float { return Err(EsError::bad(format!("Aggregation [{}] does not support floating point values", self.name)).alone()) }
        if self.of_index(self.body) { return Err(EsError::unsupported("[significant_terms] on [_index]")) }
        if let Some(f) = w.fields.iter().flatten().find(|f| f.key.is_some()) { return Err(EsError::unsupported(format!("[significant_terms] of [{}], one key of a flattened field: Elasticsearch finds its words nowhere else", f.path))) }
        let mapped = w.fields.iter().any(Option::is_some);
        self.say(["sigsterms", "siglterms", "siglterms", "", "umsigterms"], family, mapped);
        if !mapped { return Ok(json!({"buckets": []})) }
        let (cols, only) = (self.columns(&w)?, self.only(&w, family)?);
        let min = self.least()?.unwrap_or(3);
        let here = self.tally(&cols, self.docs, family, Often::Once, KEPT, |one, n| n >= min && only.wants(one, family))?.ok_or_else(|| too_many(self.kind))?;
        // What's rarer than that among all records can't be here either.
        let least = if self.body.get("background_filter").is_none_or(Value::is_null) && self.level.path().is_none() { min } else { 0 };
        // The same for every bucket this is in.
        let known = format!("{:?} {least} {}", self.level.path(), ["field", "background_filter", "missing", "value_type", "script"].map(|k| self.body.get(k).map_or(String::new(), Value::to_string)).join(" "));
        let before = self.over.backgrounds.borrow().get(&known).cloned();
        let often = if self.level.path().is_some() { Often::OnceOfObjects } else { Often::Once };
        let background = match before { Some(b) => b, None if here.is_empty() => Rc::new(Background { size: self.compared_with()?.0, counts: Some(HashMap::new()) }), None => {
            let (size, docs) = self.compared_with()?;
            let records = self.of_records(&docs);
            let b = Rc::new(Background { size, counts: records.tally(&records.columns_in(&w, self.level.path())?, &docs, family, often, COMPARED, |_, n| n >= least)? });
            self.over.backgrounds.borrow_mut().insert(known, b.clone());
            b
        } };
        let found = self.standing_out(here, family, &only, background.size, |keys| {
            let own;
            let counts = match &background.counts { Some(c) => c, None => {
                let (asked, (_, docs)) = (keys.iter().collect::<HashSet<_>>(), self.compared_with()?);
                let records = self.of_records(&docs);
                own = records.tally(&records.columns_in(&w, self.level.path())?, &docs, family, often, KEPT, |one, _| asked.contains(one))?.ok_or_else(|| too_many(self.kind))?;
                &own
            } };
            Ok(keys.iter().map(|k| counts.get(k).copied().unwrap_or(0)).collect())
        })?;
        let groups = if self.subs.is_some() { self.having_each(&w, &cols, &found.iter().map(|f| &f.0).collect::<Vec<_>>(), family)? } else { vec![] };
        self.significant(Some(&w), family, found, background.size, groups)
    }
    /// The same for the words of a text field, which are read from each record again.
    pub fn significant_text(&self) -> Res<Value> {
        self.check(&["field", "size", "shard_size", "min_doc_count", "shard_min_doc_count", "background_filter", "include", "exclude", "source_fields", "jlh", "chi_square", "mutual_information", "gnd", "percentage", "script_heuristic", "filter_duplicate_text"])?;
        if self.yes("filter_duplicate_text")? { return Err(EsError::unsupported("[filter_duplicate_text] in [significant_text]")) }
        if self.body.get("source_fields").is_some_and(|s| !s.is_null()) { return Err(EsError::unsupported("[source_fields] in [significant_text]")) }
        if self.level.path().is_some() { return Err(EsError::unsupported("[significant_text] inside [nested]")) }
        let name = self.body.get("field").and_then(Value::as_str).ok_or_else(|| EsError::bad("Required [field]"))?;
        self.says.set("sigsterms");
        let fields = self.over.each(|c| { let f = c.mapping.field(name).ok_or_else(|| EsError::bad(format!("Field [{name}] does not exist, SignificantText requires an analyzed field")).alone())?; if f.kind() == Kind::Text { Ok(f) } else { Err(EsError::unsupported(format!("[significant_text] on [{name}], which isn't a text field"))) } })?;
        let mut words: Vec<(String, u64)> = vec![];
        let mut place: HashMap<String, usize> = HashMap::new();
        let mut groups: Vec<Matches> = vec![];
        for ((c, f), span) in self.over.ctxs.iter().zip(&fields).zip(&self.over.spans) {
            let Type::Text { analyzer, .. } = &f.ty else { continue };
            let analyzer = c.mapping.analyzers.get(analyzer)?;
            for (ord, s) in span.clone().enumerate() {
                for d in &self.docs[s] {
                    let source = c.index.source(&c.mapping, c.searcher, tantivy::DocAddress::new(ord as u32, d), &|_| false)?.1;
                    let source = if c.mapping.keeps_all() { source } else { c.mapping.kept(&source).unwrap_or(json!({})) };
                    let mut own: HashSet<String> = HashSet::new();
                    for t in c.mapping.texts(f, &source)? { own.extend(crate::analysis::tokens(&analyzer, &t).into_iter().map(|t| t.text)) }
                    for w in own {
                        let i = *place.entry(w).or_insert_with_key(|w| { words.push((w.clone(), 0)); if self.subs.is_some() { groups.push(nothing_like(self.docs)) } words.len() - 1 });
                        words[i].1 += 1;
                        if self.subs.is_some() { groups[i][s].push(d) }
                    }
                }
            }
        }
        let unmapped = Wanted::none(self.body, self.over.ctxs.len());
        let only = self.only(&unmapped, Family::Text)?;
        let (size, docs) = self.compared_with()?;
        let every = self.of_records(&docs);
        let found = self.standing_out(words.into_iter().map(|(w, n)| (One::Text(w), n)).collect(), Family::Text, &only, size, |keys| {
            let queries: Vec<Value> = keys.iter().map(|k| json!({"term": {name: k.json(Family::Text)}})).collect();
            Ok(every.matching(&queries.iter().collect::<Vec<_>>(), false)?.into_iter().map(|f| f.0).collect())
        })?;
        let groups = if self.subs.is_some() { found.iter().map(|(k, ..)| match k { One::Text(t) => std::mem::take(&mut groups[place[t]]), _ => vec![] }).collect() } else { vec![] };
        self.significant(None, Family::Text, found, size, groups)
    }
}

/// Finds the bucket of a value. Quick when the same few keep coming back.
struct Recent<'k> { all: &'k HashMap<u64, usize>, last: [(u64, Option<usize>, bool); 256] }
impl<'k> Recent<'k> {
    fn new(all: &'k HashMap<u64, usize>) -> Self { Recent { all, last: [(0, None, false); 256] } }
    fn of(&mut self, v: u64) -> Option<usize> {
        let last = &mut self.last[(v.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) as usize];
        if last.0 != v || !last.2 { *last = (v, self.all.get(&v).copied(), true) }
        last.1
    }
}
