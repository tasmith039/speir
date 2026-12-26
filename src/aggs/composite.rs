//! `composite`: a bucket for each combination of values, a page at a time. Also has the combinations of `multi_terms`.
use super::places::Cells;
use super::tally::{Combo, Ranks, combinations};
use super::values::{Coded, Col, Family, One, Shown, Vals};
use super::*;
use crate::dates;
use crate::mapping::Type;
use crate::numbers::java_number;
use crate::zones::Periods;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::sync::Arc;

/// The combinations of values that records have, as numbers in the order of those values.
pub struct Tuples<'a> { parts: Vec<(&'a [Vals], Family, Option<Ranks>)>, docs: &'a Matches }
impl<'a> Tuples<'a> {
    pub fn new(parts: impl Iterator<Item = (&'a [Vals], Family)>, docs: &'a Matches) -> Res<Self> {
        Ok(Tuples { parts: parts.map(|(cols, family)| Ok((cols, family, if matches!(family, Family::Text | Family::Ip) { Some(Ranks::new(cols, docs)?) } else { None }))).collect::<Res<_>>()?, docs })
    }
    /// The different values that a record has of each part.
    fn codes(&self, file: usize, d: u32, lists: &mut [Vec<u64>]) {
        for ((cols, family, ranks), out) in self.parts.iter().zip(lists) {
            out.clear();
            let (float, col) = (*family == Family::Float, &cols[file]);
            let of = |one: &One| match one { One::Text(t) => ranks.as_ref().map_or(0, |r| r.other(t)), One::Int(n) if float => Coded::of(*n as f64).0, One::Int(n) => int_code(*n), One::Float(c) => c.0 };
            match &*col.col {
                Col::Text(c) => if let Some(r) = ranks { out.extend(c.of(d).map(|o| r.word(file, o))) },
                Col::Int(c, scale) => out.extend(c.of(d).map(|v| if float { Coded::of(scale.float(v)).0 } else { int_code(scale.of(v)) })),
                Col::Float(c) => out.extend(c.of(d).map(|v| Coded::of(v).0)),
                Col::Same(one) => out.push(of(one)),
                Col::Spans(_) | Col::Empty => {}
            }
            if out.is_empty() && let Some(m) = &col.missing { out.push(of(m)) }
            if out.len() > 1 { let mut n = 0; while n < out.len() { if out[..n].contains(&out[n]) { out.remove(n); } else { n += 1 } } }
        }
    }
    /// Every combination of each record.
    pub fn each(&self, mut f: impl FnMut(usize, u32, &[u64])) {
        let (mut lists, mut one) = (vec![vec![]; self.parts.len()], vec![0; self.parts.len()]);
        for (file, docs) in self.docs.iter().enumerate() {
            for d in docs {
                self.codes(file, d, &mut lists);
                if lists.iter().all(|l| l.len() == 1) { for (to, l) in one.iter_mut().zip(&lists) { *to = l[0] } f(file, d, &one) } else { each_of(&lists, &mut |t| f(file, d, t)) }
            }
        }
    }
    pub fn counted<K: Combo>(&self, f: &mut dyn FnMut(&K, u64) -> Res<()>) -> Res<()> { combinations(|add| self.each(|_, _, t| add(t)), f) }
    /// The values that these stand for.
    pub fn values<K: Combo>(&self, all: &[&K]) -> Res<Vec<Vec<One>>> {
        let mut out = vec![vec![]; all.len()];
        for (i, (cols, family, ranks)) in self.parts.iter().enumerate() {
            let texts = ranks.as_ref().map(|r| r.texts(cols, all.iter().map(|k| k.all()[i]))).transpose()?;
            for (k, out) in all.iter().zip(&mut out) { let v = k.all()[i]; out.push(match &texts { Some(t) => One::Text(t.get(&v).cloned().unwrap_or_default()), None if *family == Family::Float => One::Float(Coded(v)), None => One::Int(int_of(v)) }) }
        }
        Ok(out)
    }
}
/// Every way to take one from each list.
fn each_of<T: Copy>(lists: &[Vec<T>], f: &mut impl FnMut(&[T])) {
    fn go<T: Copy>(lists: &[Vec<T>], at: &mut Vec<T>, f: &mut impl FnMut(&[T])) {
        let Some(list) = lists.get(at.len()) else { return f(at) };
        for v in list { at.push(*v); go(lists, at, f); at.pop(); }
    }
    go(lists, &mut Vec::with_capacity(lists.len()), f)
}

enum What { Terms, Even(f64), Dates(Periods), Tiles(Arc<Cells>) }
struct Source<'a> { name: &'a str, cols: Vec<Vals>, family: Family, what: What, desc: bool,
    /// Where records without a value come, if they are wanted: before the others or after them.
    without: Option<u8>,
    shown: Option<Shown>, fields: Vec<Option<std::sync::Arc<crate::mapping::FieldDef>>>,
}
/// The value of one source, in the order that's asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Place { rank: u8, one: Option<One>, desc: bool }
impl PartialOrd for Place { fn partial_cmp(&self, o: &Self) -> Option<Ordering> { Some(self.cmp(o)) } }
impl Ord for Place { fn cmp(&self, o: &Self) -> Ordering { self.rank.cmp(&o.rank).then_with(|| if self.desc { o.one.cmp(&self.one) } else { self.one.cmp(&o.one) }) } }

/// The same within a segment, as a number.
fn code(rank: u8, value: u64, desc: bool) -> u128 { u128::from(rank) << 64 | u128::from(if desc { !value } else { value }) }
fn int_code(v: i64) -> u64 { v as u64 ^ (1 << 63) }
fn int_of(code: u64) -> i64 { (code ^ (1 << 63)) as i64 }

impl Source<'_> {
    fn of_int(&self, v: f64, whole: i64) -> u64 { match &self.what { What::Terms if self.family == Family::Float => Coded::of(v).0, What::Terms => int_code(whole), What::Even(step) => Coded::of((v / step).floor() * step).0, What::Dates(p) => int_code(p.floor(whole)), What::Tiles(_) => int_code(whole) } }
    fn codes(&self, segment: usize, d: u32, out: &mut Vec<u128>) {
        out.clear();
        let mut beyond = false;
        let mut add = |v: u64| out.push(code(1, v, self.desc));
        match &*self.cols[segment].col {
            Col::Text(c) => c.of(d).for_each(|o| add(o * 2 + 1)),
            Col::Int(c, _) if let What::Tiles(cells) = &self.what => { let many = c.many(); c.of(d).for_each(|v| if cells.wants(v) { add(int_code(v)) } else { beyond = many }) }
            Col::Int(c, scale) => c.of(d).for_each(|v| add(self.of_int(scale.float(v), scale.of(v)))),
            Col::Float(c) => c.of(d).for_each(|v| add(self.of_int(v, v as i64))),
            Col::Same(_) => add(3),
            Col::Spans(_) | Col::Empty => {}
        }
        // One that's there twice counts once.
        if out.len() > 1 { out.sort_unstable(); out.dedup() }
        // (Outside the bounds is only without a value for Elasticsearch when no record has several.)
        if out.is_empty() && !beyond && let Some(rank) = self.without { out.push(code(rank, 0, false)) }
    }
    fn place(&self, segment: usize, c: u128) -> Res<Place> {
        let (rank, v) = ((c >> 64) as u8, if self.desc { !(c as u64) } else { c as u64 });
        let one = if rank != 1 { None } else { Some(match &*self.cols[segment].col {
            Col::Text(c) => One::Text(c.text(v / 2)?),
            Col::Same(one) => one.clone(),
            _ if matches!(self.what, What::Even(_)) || matches!(self.what, What::Terms) && self.family == Family::Float => One::Float(Coded(v)),
            _ => One::Int((v ^ (1 << 63)) as i64),
        }) };
        Ok(Place { rank, one, desc: self.desc })
    }
    /// Where a page ended, in this segment's terms. A word this segment lacks falls between two numbers.
    fn after(&self, segment: usize, field: usize, p: &Place) -> Res<u128> {
        let v = match (&p.one, &*self.cols[segment].col, &self.fields[field]) {
            (None, ..) => return Ok(code(p.rank, 0, false)),
            (Some(One::Text(t)), Col::Text(c), Some(f)) => match c.find(f, t)? { Ok(o) => o * 2 + 1, Err(o) => o * 2 },
            (Some(One::Text(t)), Col::Same(One::Text(s)), _) => match t.cmp(s) { Ordering::Less => 2, Ordering::Equal => 3, Ordering::Greater => 4 },
            (Some(One::Int(n)), ..) => int_code(*n),
            (Some(One::Float(c)), ..) => c.0,
            _ => 0,
        };
        Ok(code(1, v, self.desc))
    }
    fn json(&self, p: &Place) -> Res<Value> {
        // The next page starts from what's written here, so it has to say everything.
        if let (Some(One::Int(n)), Some(Shown::Date(formats, zone))) = (&p.one, &self.shown) {
            let text = Shown::Date(formats.clone(), zone.clone()).text(*n as f64);
            if dates::parse_math_in(&text, formats, 0, false, zone.as_deref()).map_or(true, |d| d.ms != *n) { return Err(EsError::bad(format!("Format created output it couldn't parse for value [{n}] of [{}]. formatted value: [{text}]", self.name))) }
        }
        Ok(match (&p.one, &self.shown) {
            (None, _) => Value::Null,
            (Some(One::Int(n)), _) if let What::Tiles(cells) = &self.what => json!(cells.name(*n)),
            (Some(one), Some(s)) if !matches!(one, One::Text(_)) => match s { Shown::Bool => json!(one.as_f64() != 0.0), s => json!(s.text(one.as_f64())) },
            (Some(one), _) => one.json(self.family),
        })
    }
    /// A value of [after], as in the answer that it's from.
    fn read(&self, v: &Value, agg: &str, at: usize) -> Res<Place> {
        let bad = |why: String| EsError::parse(format!("Cannot set after key in the composite aggregation [{agg}] - incompatible value in the position {at}: {why}")).alone();
        if v.is_null() {
            let rank = self.without.ok_or_else(|| bad("null".into()))?;
            return Ok(Place { rank, one: None, desc: self.desc })
        }
        let text = || v.as_str().map_or_else(|| v.to_string(), str::to_string);
        let number = || values::number(v).ok_or_else(|| bad(format!("For input string: \"{}\"", text())));
        let one = match &self.what {
            What::Tiles(cells) => One::Int(cells.read(&text()).map_err(|e| bad(e.reason))?),
            _ if self.family == Family::Ip => One::Text(crate::ip::word(crate::ip::parse(&text()).map_err(|e| bad(e.reason))?)),
            _ if self.family == Family::Text => One::Text(v.as_str().ok_or_else(|| bad(format!("invalid value, expected string, got {v}")))?.into()),
            What::Even(step) => One::float((number()? / step).floor() * step),
            _ => match &self.shown {
                Some(Shown::Date(formats, zone)) => One::Int(dates::parse_math_in(&text(), formats, 0, false, zone.as_deref()).map_err(|e| bad(e.reason))?.ms),
                Some(Shown::Bool) => One::Int(match text().as_str() { "true" => 1, "false" => 0, t => return Err(bad(format!("Cannot parse boolean [{t}], expected either [true] or [false]"))) }),
                _ if self.family == Family::Float => One::float(number()?),
                _ if self.family == Family::Unsigned => One::Int(crate::mapping::unsigned(text().parse().map_err(|_| bad(format!("For input string: \"{}\"", text())))?)),
                _ => One::Int(match v.as_i64().or_else(|| v.as_str()?.parse().ok()) { Some(n) => n, None => number()? as i64 }),
            },
        };
        Ok(Place { rank: 1, one: Some(one), desc: self.desc })
    }
}

impl Agg<'_> {
    fn source<'b>(&'b self, one: &'b Value) -> Res<Source<'b>> {
        let bad = || EsError::parse(format!("each of the [sources] of [{}] needs a name and one type", self.name));
        let only = |v: &'b Value| v.as_object().filter(|o| o.len() == 1).and_then(|o| o.iter().next()).ok_or_else(bad);
        let (name, def) = only(one)?;
        let (kind, body) = only(def)?;
        let of = Agg { over: self.over, name: self.name, kind: match kind.as_str() { "terms" => "terms", "histogram" => "histogram", "date_histogram" => "date_histogram", "geotile_grid" => "geotile_grid", _ => return Err(EsError::parse(format!("invalid source type: {kind}"))) }, body, subs: None, docs: self.docs, seen: self.seen, level: self.level, whole: self.whole, within: self.within, used: Cell::new(true), moment: self.moment, gap: Cell::new(false), says: Cell::new("") };
        const ANY: [&str; 6] = ["field", "missing_bucket", "missing_order", "order", "script", "value_type"];
        let o = body.as_object().ok_or_else(bad)?;
        let more: &[&str] = match of.kind { "histogram" => &["interval"], "date_histogram" => &["calendar_interval", "fixed_interval", "format", "time_zone", "offset"], "geotile_grid" => &["precision", "bounds"], _ => &[] };
        if let Some(k) = o.keys().find(|k| !ANY.contains(&k.as_str()) && !more.contains(&k.as_str())) { return Err(EsError::parse(format!("[{kind}] unknown field [{k}]"))) }
        let desc = match o.get("order").map(|d| d.as_str().unwrap_or_default().to_lowercase()).as_deref() { None | Some("asc") => false, Some("desc") => true, Some(d) => return Err(EsError::parse(format!("Unknown order direction [{d}]"))) };
        let wanted = of.yes("missing_bucket")?;
        let place = match o.get("missing_order").map(|d| d.as_str().unwrap_or_default().to_lowercase()).as_deref() { None | Some("default") => if desc { 2 } else { 0 }, Some("first") => 0, Some("last") => 2, Some(d) => return Err(EsError::parse(format!("Unknown missing order [{d}]"))) };
        if o.contains_key("missing_order") && !wanted && o["missing_order"] != "default" { return Err(EsError::bad("missingOrder can only be set if missingBucket is true")) }
        let w = if ["terms", "geotile_grid"].contains(&of.kind) { of.fields(body)? } else { of.number_fields(body)? };
        if let Some(f) = w.fields.iter().flatten().find(|f| matches!(f.ty, Type::Range(_))) && of.kind != "terms" { return Err(of.wrong(f)) }
        let family = of.family(&w)?;
        if w.worked.is_none() && w.fields.iter().flatten().any(|f| (f.kind() == crate::mapping::Kind::Float) != (family == Family::Float)) { return Err(EsError::unsupported(format!("[composite] on [{}], which has whole numbers in one index and fractions in another", body["field"].as_str().unwrap_or_default()))) }
        let what = match of.kind {
            "terms" => What::Terms,
            "geotile_grid" => What::Tiles(Arc::new(Cells::parse(true, body)?)),
            "histogram" => What::Even(of.number("interval")?.filter(|i| *i > 0.0).ok_or_else(|| EsError::bad(format!("[interval] must be greater than 0 for [histogram] source [{name}]")))?),
            _ => What::Dates(of.periods(body)?),
        };
        let shown = if w.fields.iter().flatten().any(|f| f.ty == Type::Bool) { Some(Shown::Bool) } else if o.get("format").is_some_and(|f| !f.is_null()) { of.shown(&w, values::Lead::FirstMapped)? } else { None };
        let mut cols = of.columns(&w)?;
        // Elasticsearch counts the record as often as that, and what's inside too.
        for (col, docs) in cols.iter().zip(self.docs) { if let Col::Text(c) = &*col.col && c.again && docs.iter().any(|d| { let mut before = None; c.of(d).any(|o| before.replace(o) == Some(o)) }) { return Err(EsError::unsupported(format!("[composite] of a script that gives the same word twice, in [{name}]"))) } }
        if let What::Tiles(cells) = &what { cols = cells.columns(cols) }
        Ok(Source { name, cols, family, what, desc, without: wanted.then_some(place), shown, fields: w.fields })
    }
    pub fn composite(&self) -> Res<Value> {
        self.check(&["sources", "size", "after"])?;
        if let Some(a) = self.within.iter().rev().find(|a| !["filter", "nested", "reverse_nested", "random_sampler"].contains(&a.kind)) {
            let class: String = a.kind.split('_').map(|w| w[..1].to_uppercase() + &w[1..]).collect();
            return Err(EsError::bad(format!("[composite] aggregation cannot be used with a parent aggregation of type: [{class}AggregatorFactory]")))
        }
        let list = self.body.get("sources").and_then(|s| s.as_array().cloned().or_else(|| s.as_object().map(|o| o.iter().map(|(k, v)| json!({k: v})).collect()))).ok_or_else(|| EsError::bad("Required [sources]"))?;
        if list.is_empty() { return Err(EsError::parse("Composite [sources] cannot be null or empty")) }
        let size = self.whole_number("size", 1)?.unwrap_or(10);
        if size > most_buckets() { return Err(EsError::new(400, "too_many_buckets_exception", format!("Trying to create too many buckets. Must be less than or equal to: [{}] but was [{size}]. This limit can be set by changing the [search.max_buckets] cluster level setting.", most_buckets()))) }
        let sources: Vec<Source> = list.iter().map(|s| self.source(s)).collect::<Res<_>>()?;
        for (i, s) in sources.iter().enumerate() { if sources[..i].iter().any(|o| o.name == s.name) { return Err(EsError::parse(format!("Composite source names must be unique, found duplicates: [{}]", s.name))) } }
        let after = match self.body.get("after").filter(|a| !a.is_null()) {
            None => None,
            Some(a) => {
                let a = a.as_object().ok_or_else(|| EsError::parse("[after] must be an object"))?;
                if a.len() != sources.len() { return Err(EsError::bad(format!("[after] has {} value(s) but [sources] has {}", a.len(), sources.len()))) }
                Some(sources.iter().enumerate().map(|(i, s)| s.read(a.get(s.name).ok_or_else(|| EsError::bad(format!("Missing value for [after.{}]", s.name)))?, self.name, i)).collect::<Res<Vec<Place>>>()?)
            }
        };
        let keep = self.subs.is_some();
        let mut all: BTreeMap<Vec<Place>, (u64, Matches)> = BTreeMap::new();
        let mut lists = vec![vec![]; sources.len()];
        for (field, span) in self.over.spans.iter().enumerate() {
            for segment in span.clone() {
                let docs = &self.docs[segment];
                let after = after.as_ref().map(|a| a.iter().zip(&sources).map(|(p, s)| s.after(segment, field, p)).collect::<Res<Vec<u128>>>()).transpose()?;
                let mut found: BTreeMap<Vec<u128>, (u64, Docs)> = BTreeMap::new();
                for d in docs {
                    for (s, l) in sources.iter().zip(&mut lists) { s.codes(segment, d, l) }
                    each_of(&lists, &mut |t| {
                        if after.as_ref().is_some_and(|a| t <= a.as_slice()) { return }
                        if let Some((n, own)) = found.get_mut(t) { *n += 1; if keep { own.push(d) } return }
                        if found.len() == size { if found.last_key_value().is_some_and(|(last, _)| t > last.as_slice()) { return } found.pop_last(); }
                        let mut own = docs.empty_like();
                        if keep { own.push(d) }
                        found.insert(t.to_vec(), (1, own));
                    });
                }
                for (t, (n, own)) in found {
                    let key = t.iter().zip(&sources).map(|(c, s)| s.place(segment, *c)).collect::<Res<Vec<Place>>>()?;
                    let b = all.entry(key).or_insert_with(|| (0, if keep { nothing_like(self.docs) } else { vec![] }));
                    b.0 += n;
                    if keep { b.1[segment] = own }
                }
                while all.len() > size { all.pop_last(); }
            }
        }
        let mut buckets = vec![];
        for (key, (n, docs)) in &all {
            let key: Map<String, Value> = key.iter().zip(&sources).map(|(p, s)| Ok((s.name.to_string(), s.json(p)?))).collect::<Res<_>>()?;
            let name = key.values().map(|v| v.as_str().map_or_else(|| v.as_f64().map_or_else(|| v.to_string(), java_number), str::to_string)).collect::<Vec<_>>().join("|");
            let head = json!({"key": key});
            buckets.push((name, if keep { let mut b = self.bucket_of(head, docs)?; b["doc_count"] = json!(n); b } else { self.over.count_buckets(1)?; let mut b = head; b["doc_count"] = json!(n); b }));
        }
        let mut out = json!({});
        if let Some((_, b)) = buckets.last() { out["after_key"] = b["key"].clone() }
        self.list(out, buckets, false)
    }
}
