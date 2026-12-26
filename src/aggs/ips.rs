//! Aggregations of IP addresses, by ranges and by networks.
use super::values::{One, Wanted};
use super::*;
use crate::ip;
use crate::mapping::{FieldDef, Type};
use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::sync::Arc;

/// A range in a request: its name, and its first address and the first one after it.
struct Span { key: String, from: Option<u128>, to: Option<u128> }

impl Agg<'_> {
    /// The field, which has to be one of addresses. One that isn't mapped is taken for one.
    fn ip_field(&self) -> Res<Wanted<'_>> {
        let mut w = self.fields(self.body)?;
        let mut of = w.fields.iter();
        self.over.each(|_| match of.next().and_then(Option::as_ref) { Some(f) if f.ty != Type::Ip => Err(self.wrong(f)), _ => Ok(()) })?;
        for f in &mut w.fields { f.get_or_insert_with(|| Arc::new(FieldDef::unmapped("", Type::Ip))); }
        Ok(w)
    }
    /// The records of each bucket. `of` says which ones an address is in.
    fn by_address<K: Ord + Copy + std::hash::Hash>(&self, w: &Wanted, of: impl Fn(u128) -> Vec<K>) -> Res<BTreeMap<K, Matches>> {
        let (mut numbers, mut groups): (HashMap<K, usize>, Vec<(K, Matches)>) = (HashMap::new(), vec![]);
        let mut number = |groups: &mut Vec<(K, Matches)>, keys: Vec<K>| -> Vec<usize> { keys.into_iter().map(|k| *numbers.entry(k).or_insert_with(|| { groups.push((k, nothing_like(self.docs))); groups.len() - 1 })).collect() };
        for (s, (col, docs)) in self.columns(w)?.iter().zip(self.docs).enumerate() {
            let missing = match &col.missing { Some(One::Text(t)) => number(&mut groups, of(ip::of_word(t))), _ => vec![] };
            let add = |groups: &mut Vec<(K, Matches)>, d: u32, into: &[usize]| for i in into { groups[*i].1[s].push(d) };
            match &*col.col {
                Col::Text(words) => {
                    // Each address that's there, read once and in order: where its records go, as a number in `into`.
                    let mut at = vec![u32::MAX; words.len()];
                    values::each_word(words, docs, false, |_, o| if let Some(o) = o { at[o as usize] = 0 });
                    let mut into: Vec<Vec<usize>> = vec![];
                    let there: Vec<u64> = (0..).zip(&at).filter(|(_, n)| **n == 0).map(|(o, _)| o).collect();
                    words.each(there.iter().copied(), |o, t| {
                        let to = number(&mut groups, of(ip::of_word(t)));
                        if into.last() != Some(&to) { into.push(to) }
                        at[o as usize] = into.len() as u32 - 1;
                    })?;
                    values::each_word(words, docs, col.missing.is_some(), |d, o| add(&mut groups, d, o.map_or(&missing[..], |o| &into[at[o as usize] as usize])));
                }
                Col::Same(One::Text(t)) => { let keys = number(&mut groups, of(ip::of_word(t))); for d in docs { add(&mut groups, d, &keys) } }
                _ => {}
            }
        }
        Ok(groups.into_iter().filter(|(_, docs)| len(docs) > 0).collect())
    }

    pub fn ip_range(&self) -> Res<Value> {
        self.check(&["field", "ranges", "keyed", "missing", "script"])?;
        let wrong = |e: EsError| EsError::new(400, "x_content_parse_exception", format!("[ip_range] failed to parse field [ranges]: {}", e.reason));
        let mut spans = vec![];
        for r in self.body.get("ranges").map_or(Ok(&[][..]), |r| r.as_array().map(Vec::as_slice).ok_or_else(|| EsError::parse("[ip_range] needs [ranges], a list")))? {
            let r = r.as_object().ok_or_else(|| EsError::parse(format!("[ranges] must contain objects, but hit a {}", crate::error::token(r))))?;
            if let Some(k) = r.keys().find(|k| !["from", "to", "mask", "key"].contains(&k.as_str())) { return Err(EsError::parse(format!("Unexpected ip range parameter: [{k}]"))) }
            let text = |k: &str| match r.get(k) { None | Some(Value::Null) => Ok(None), Some(v) => crate::mapping::plain_text(v).map(Some).ok_or_else(|| EsError::parse(format!("Unexpected ip range parameter: [{k}]"))) };
            let (key, mask) = (text("key")?, text("mask")?);
            spans.push(match mask {
                Some(m) => { let (low, high) = ip::network(&m).map_err(wrong)?; Span { key: key.unwrap_or(m), from: Some(low).filter(|a| *a > 0), to: high.checked_add(1) } }
                None => {
                    let (from, to) = (text("from")?, text("to")?);
                    let edge = |s: &Option<String>| s.as_deref().map(ip::parse).transpose().map_err(wrong);
                    let (from, to) = (edge(&from)?, edge(&to)?);
                    let show = |a: Option<u128>| a.map_or("*".into(), ip::show);
                    Span { key: key.unwrap_or_else(|| format!("{}-{}", show(from), show(to))), from, to }
                }
            });
        }
        if spans.is_empty() { return Err(EsError::bad(format!("No [ranges] specified for the [{}] aggregation", self.name))) }
        let keyed = self.yes("keyed")?;
        let w = self.ip_field()?;
        spans.sort_by_key(|s| (s.from, s.to.is_none(), s.to));
        let mut found = self.by_address(&w, |a| (0..spans.len()).filter(|i| spans[*i].from.is_none_or(|f| a >= f) && spans[*i].to.is_none_or(|t| a < t)).collect())?;
        let buckets = spans.iter().enumerate().map(|(i, span)| {
            let mut head = if keyed { json!({}) } else { json!({"key": span.key}) };
            for (k, a) in [("from", span.from), ("to", span.to)] { if let Some(a) = a { head[k] = json!(ip::show(a)) } }
            Ok((span.key.clone(), self.bucket(head, &found.remove(&i).unwrap_or_else(|| nothing_like(self.docs)), self.seen)?))
        }).collect::<Res<_>>()?;
        self.list(json!({}), buckets, keyed)
    }

    pub fn ip_prefix(&self) -> Res<Value> {
        self.check(&["field", "prefix_length", "is_ipv6", "append_prefix_length", "keyed", "min_doc_count", "missing", "script"])?;
        let whole = |k: &str| self.number(k).map(|n| n.map(|n| n as i64));
        let bad = |k: &str, low: i64, high: i64, n: i64| EsError::bad(format!("[{k}] must be in range [{low}, {high}] while value is [{n}]"));
        let (v6, append, keyed) = (self.yes("is_ipv6")?, self.yes("append_prefix_length")?, self.yes("keyed")?);
        let least = whole("min_doc_count")?.unwrap_or(1);
        if least < 1 { return Err(EsError::new(400, "x_content_parse_exception", bad("min_doc_count", 1, i32::MAX.into(), least).reason)) }
        let bits = whole("prefix_length")?.ok_or_else(|| EsError::bad("Required [prefix_length]"))?;
        let all = if v6 { 128 } else { 32 };
        if !(0..=all).contains(&bits) { return Err(bad("prefix_length", 0, all, bits)) }
        let w = self.ip_field()?;
        let mask = |a: u128| if v6 { a & !u128::MAX.checked_shr(bits as u32).unwrap_or(0) } else { u128::from(a as u32 & !u32::MAX.checked_shr(bits as u32).unwrap_or(0)) };
        let mut buckets = vec![];
        let groups = self.by_address(&w, |a| vec![mask(a)])?;
        if groups.len() > most_buckets() { self.over.count_buckets(groups.len())? }
        for (a, docs) in groups {
            if len(&docs) < least as u64 { continue }
            let mut key = if v6 { ip::show(a) } else { Ipv4Addr::from(a as u32).to_string() };
            if append { key = format!("{key}/{bits}") }
            let mut head = if keyed { json!({}) } else { json!({"key": key}) };
            if !v6 { head["netmask"] = json!(Ipv4Addr::from(!u32::MAX.checked_shr(bits as u32).unwrap_or(0)).to_string()) }
            head["doc_count"] = json!(0);
            head["is_ipv6"] = json!(v6);
            head["prefix_length"] = json!(bits);
            buckets.push((key, self.bucket_of(head, &docs)?));
        }
        self.list(json!({}), buckets, keyed)
    }
}
