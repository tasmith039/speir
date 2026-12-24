//! What stays open between requests: a scroll, which goes on where the last page ended, and a point in time, which shows
//! an index as it was. Both hold on to the files of that moment, so each ends by itself when it isn't used for a while.
use crate::error::{EsError, Res};
use crate::index::Index;
use crate::keys::{self, Access};
use crate::search::{Frozen, Page};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// As in Elasticsearch: how many can be open, and how long one can stay open without being used.
const MOST: usize = 500;
const LONGEST: Duration = Duration::from_secs(86_400);
const ID_BYTES: usize = 24;

#[derive(Default)]
pub struct Contexts { open: Mutex<HashMap<String, Arc<Context>>> }

pub struct Context {
    /// The API key that opened it. No other key can use it.
    owner: Option<String>,
    /// `None` when the index wasn't there, and that was to be ignored.
    pub of: Option<Frozen>,
    until: Mutex<(Instant, Duration)>,
    pub scroll: Option<Mutex<Scroll>>,
    /// How many records the last search in a point in time found, so its next page doesn't count them again.
    pub counted: Mutex<Option<(String, u64)>>,
}
/// What to search for, and how far that got.
pub struct Scroll { pub body: Value, pub page: Page }

impl Context {
    /// Keep it open for as long again.
    pub fn used(&self, keep: Option<Duration>) { let mut u = self.until.lock().unwrap(); if let Some(k) = keep { u.1 = k } u.0 = Instant::now() + u.1 }
}

impl Contexts {
    fn all(&self) -> MutexGuard<'_, HashMap<String, Arc<Context>>> { self.open.lock().unwrap_or_else(|e| e.into_inner()) }

    pub fn open(&self, who: &Access, of: Option<Frozen>, keep: Duration, scroll: Option<Scroll>) -> Res<String> {
        let mut all = self.all();
        if all.len() >= MOST { return Err(EsError::new(429, "too_many_scroll_contexts_exception", format!("Trying to create too many scroll contexts or points in time. Must be less than or equal to: [{MOST}]. Close the ones that aren't used any more"))) }
        let id = keys::random(ID_BYTES)?;
        all.insert(id.clone(), Arc::new(Context { owner: who.key().map(str::to_string), of, until: Mutex::new((Instant::now() + keep, keep)), scroll: scroll.map(Mutex::new), counted: Mutex::new(None) }));
        Ok(id)
    }
    pub fn get(&self, who: &Access, id: &str, scroll: bool) -> Res<Arc<Context>> {
        check_id(id, scroll)?;
        self.all().get(id).filter(|c| c.scroll.is_some() == scroll && who.owns(&c.owner)).cloned().ok_or_else(|| EsError::new(404, "search_context_missing_exception", format!("No search context found for id [{id}]")))
    }
    /// Returns how many there were to close.
    pub fn close(&self, who: &Access, ids: &[&str], scroll: bool) -> Res<usize> {
        for id in ids { check_id(id, scroll)? }
        let mut all = self.all();
        Ok(ids.iter().filter(|id| all.get(**id).is_some_and(|c| c.scroll.is_some() == scroll && who.owns(&c.owner)) && all.remove(**id).is_some()).count())
    }
    pub fn close_scrolls(&self) -> usize { let mut all = self.all(); let before = all.len(); all.retain(|_, c| c.scroll.is_none()); before - all.len() }
    /// The index is gone or closed.
    pub fn forget(&self, index: &Arc<Index>) { self.all().retain(|_, c| c.of.as_ref().is_none_or(|f| !Arc::ptr_eq(&f.index, index))) }
    /// Runs every second. One that is being used right now stays.
    pub fn tick(&self) {
        let now = Instant::now();
        let mut all = self.all();
        let old: Vec<String> = all.iter().filter(|(_, c)| Arc::strong_count(c) == 1 && c.until.lock().unwrap().0 <= now).map(|(id, _)| id.clone()).collect();
        for id in old { all.remove(&id); }
        if all.is_empty() { all.shrink_to_fit() }
    }
}

fn check_id(id: &str, scroll: bool) -> Res<()> {
    use base64::Engine as _;
    if base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(id).is_ok_and(|b| b.len() == ID_BYTES) { return Ok(()) }
    Err(EsError::bad(if scroll { "Cannot parse scroll id".to_string() } else { format!("invalid id: [{id}]") }))
}

/// `1m` and the like, for the setting `name`.
pub fn time(name: &str, v: &str) -> Res<Duration> {
    let bad = |why: &str| EsError::bad(format!("failed to parse setting [{name}] with value [{v}] as a time value: {why}"));
    let s = v.trim().to_lowercase();
    if s == "0" || s == "-1" { return Ok(Duration::ZERO) }
    let (number, unit) = s.split_at(s.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(s.len()));
    let nanos: u64 = match unit { "nanos" => 1, "micros" => 1000, "ms" => 1_000_000, "s" => 1_000_000_000, "m" => 60_000_000_000, "h" => 3_600_000_000_000, "d" => 86_400_000_000_000, _ => return Err(bad("unit is missing or unrecognized")) };
    if number.trim().parse::<i64>().is_err() && number.trim().parse::<f64>().is_ok() { return Err(EsError::bad(format!("failed to parse [{v}], fractional time values are not supported"))) }
    number.trim().parse::<u64>().ok().and_then(|n| n.checked_mul(nanos)).map(Duration::from_nanos).ok_or_else(|| bad("it must be a whole number that isn't negative, and a unit"))
}
/// How long to keep something open.
pub fn keep(name: &str, v: &str) -> Res<Duration> {
    let d = time(name, v)?;
    if d > LONGEST { return Err(EsError::bad(format!("Keep alive for request ({v}) is too large. It must be less than (1d). This limit can be set by changing the [search.max_keep_alive] cluster level setting."))) }
    Ok(d)
}

/// `slice`: one of so many parts of the records, so several programs can each read one.
pub fn slice(v: &Value) -> Res<(u64, u64)> {
    let o = v.as_object().ok_or_else(|| EsError::parse("[slice] must be an object"))?;
    if let Some(k) = o.keys().find(|k| !["id", "max", "field"].contains(&k.as_str())) { return Err(EsError::parse(format!("[slice] unknown field [{k}]"))) }
    if o.get("field").is_some_and(|f| f != "_id" && f != "_seq_no") { return Err(EsError::unsupported("[field] in [slice]; it divides the records by the order they were written in")) }
    let number = |k: &str| o.get(k).map_or(Err(EsError::parse(format!("Required [{k}] in [slice]"))), |n| n.as_i64().or_else(|| n.as_str()?.parse().ok()).ok_or_else(|| EsError::parse(format!("[slice] failed to parse field [{k}]"))));
    let (id, max) = (number("id")?, number("max")?);
    if id < 0 { return Err(EsError::parse("id must be greater than or equal to 0")) }
    if max <= 1 { return Err(EsError::parse("max must be greater than 1")) }
    if id >= max { return Err(EsError::parse("max must be greater than id")) }
    if max > 1024 { return Err(EsError::bad(format!("The number of slices [{max}] is too large. It must be less than [1024]. This limit can be set by changing the [index.max_slices_per_scroll] index level setting."))) }
    Ok((id as u64, max as u64))
}

/// `Validation Failed`, with each reason numbered.
pub fn invalid(reasons: &[String]) -> Res<()> {
    if reasons.is_empty() { return Ok(()) }
    Err(EsError::new(400, "action_request_validation_exception", format!("Validation Failed: {}", reasons.iter().enumerate().map(|(i, r)| format!("{}: {r};", i + 1)).collect::<Vec<_>>().join(""))))
}

/// What a search says when there's nothing to search.
pub fn nothing(max_score: Value) -> Value { json!({"took": 0, "timed_out": false, "_shards": {"total": 0, "successful": 0, "skipped": 0, "failed": 0}, "hits": {"total": {"value": 0, "relation": "eq"}, "max_score": max_score, "hits": []}}) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn times() {
        assert_eq!(keep("scroll", "1m").ok(), Some(Duration::from_secs(60)));
        assert_eq!(keep("scroll", "1500ms").ok(), Some(Duration::from_millis(1500)));
        assert_eq!(keep("scroll", "-1").ok(), Some(Duration::ZERO));
        for bad in ["", "1", "x", "1.5h", "-2s", "2d", "1w", "99999999999999999999d"] { assert!(keep("scroll", bad).is_err(), "{bad}") }
    }
}
