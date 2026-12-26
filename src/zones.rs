//! Time zones: what the clock says somewhere, and the start of a day, month or hour there.
use crate::dates::Unit;
use jiff::{Timestamp, tz::TimeZone};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

const HOUR: i64 = 3_600_000;

/// How far ahead of UTC a place is, from each moment on that it changes. In milliseconds.
#[derive(Debug, PartialEq)]
pub struct Zone { from: Vec<(i64, i64)>, /** What Java calls it, when it's more than an offset. */ name: Option<String> }

/// The zones that were asked for before. Working one out takes a moment.
static KNOWN: LazyLock<Mutex<HashMap<String, Arc<Zone>>>> = LazyLock::new(Default::default);

/// 400 years, and the end of what's listed of a zone: the year 2450.
const CYCLE: i64 = 146_097 * 24 * HOUR;
const LAST: i64 = 15_147_388_800_000;
/// How much to take from a moment after that for one that's listed, on the same day of the week and of the year.
fn beyond(ms: i64) -> i64 { if ms < LAST { 0 } else { ((ms - LAST) / CYCLE + 1) * CYCLE } }
impl Zone {
    pub fn fixed(offset: i64) -> Self { Zone { from: vec![(i64::MIN, offset)], name: None } }
    /// `Europe/Paris`, `+02:00`, `UTC+2`, `Z`…, as Java reads them.
    pub fn named(name: &str) -> Option<Arc<Zone>> {
        if let Some(z) = KNOWN.lock().unwrap().get(name) { return Some(z.clone()) }
        let mut zone = match offset(name) { Some(o) => Zone::fixed(o), None => Zone::listed(name)? };
        if name != "Z" && !name.starts_with(['+', '-']) {
            let o = zone.offset(0) / 60_000;
            zone.name = Some(match ["UTC", "GMT", "UT"].iter().find(|p| name.strip_prefix(**p).is_some_and(|r| r.starts_with(['+', '-']))) {
                Some(p) if o != 0 => format!("{p}{}{:02}:{:02}", if o < 0 { '-' } else { '+' }, o.abs() / 60, o.abs() % 60), Some(p) => p.to_string(), None => name.into(),
            });
        }
        let zone = Arc::new(zone);
        KNOWN.lock().unwrap().insert(name.into(), zone.clone());
        Some(zone)
    }
    fn listed(name: &str) -> Option<Zone> {
        let tz = TimeZone::get(name).ok()?;
        if tz.iana_name() != Some(name) { return None }
        let ahead = |t| i64::from(tz.to_offset(t).seconds()) * 1000;
        let mut from = vec![(i64::MIN, ahead(Timestamp::MIN))];
        // Rules for summer time go on forever. This is far enough, as the calendar is the same again after 400 years.
        let end = Timestamp::from_millisecond(LAST).ok()?;
        for t in tz.following(Timestamp::MIN).map(|t| t.timestamp()).take_while(|t| *t < end) {
            let o = ahead(t);
            if from.last().is_some_and(|(_, last)| *last != o) { from.push((t.as_millisecond(), o)) }
        }
        Some(Zone { from, name: None })
    }
    fn place(&self, ms: i64) -> usize { if self.from.len() == 1 { 0 } else { self.from.partition_point(|(from, _)| *from <= ms) - 1 } }
    pub fn name(&self) -> Option<&str> { self.name.as_deref() }
    pub fn offset(&self, ms: i64) -> i64 { self.from[self.place(ms - beyond(ms))].1 }
    /// What the clock says there, as if it were UTC.
    pub fn local(&self, ms: i64) -> i64 { ms.saturating_add(self.offset(ms)) }
    /// The moments the clock says this: one, two when it's set back, and none when it skips it.
    fn moments(&self, local: i64) -> impl DoubleEndedIterator<Item = i64> {
        let around = self.place(local.saturating_sub(26 * HOUR))..=self.place(local.saturating_add(26 * HOUR));
        around.filter_map(move |i| { let ms = local.saturating_sub(self.from[i].1); (self.place(ms) == i).then_some(ms) })
    }
    /// The change of the clock that skips this time.
    fn skips(&self, local: i64) -> Option<(i64, i64)> {
        let around = self.place(local.saturating_sub(26 * HOUR)).max(1)..=self.place(local.saturating_add(26 * HOUR));
        around.filter(|i| *i < self.from.len()).map(|i| (self.from[i].0, self.from[i - 1].1, self.from[i].1)).find(|(at, old, new)| local >= at + old && local < at + new).map(|(at, old, new)| (at, new - old))
    }
    /// The moment for a time without a zone: the first one, or as much later as the clock skips.
    pub fn utc(&self, local: i64) -> i64 {
        if let [(_, offset)] = self.from[..] { return local.saturating_sub(offset) }
        let (by, local) = (beyond(local), local - beyond(local));
        by + self.moments(local).next().unwrap_or_else(|| { let (_, by) = self.skips(local).unwrap_or_default(); self.moments(local + by).next().unwrap_or(local) })
    }
    /// The first moment of a day, or of any longer period.
    fn first(&self, local: i64) -> i64 {
        if let [(_, offset)] = self.from[..] { return local.saturating_sub(offset) }
        self.moments(local).next().unwrap_or_else(|| self.skips(local).map_or(local, |(at, _)| at))
    }
    /// The latest start of a period that's no later than this moment, for periods shorter than a day or that don't start with one.
    fn latest(&self, mut ms: i64, floor: impl Fn(i64) -> i64) -> i64 {
        loop {
            let i = self.place(ms);
            let start = floor(ms.saturating_add(self.from[i].1));
            let changed = self.from[i].0;
            match self.moments(start).rev().find(|m| *m <= ms) {
                Some(m) if m >= changed || i == 0 => return m,
                // The clock changed in between: what counts is what it said before that.
                Some(_) => ms = changed - 1,
                None => match self.skips(start) { Some((at, _)) => return at, None if i > 0 => ms = changed - 1, None => return start },
            }
        }
    }
}

/// `+5`, `-0330`, `+05:30`, `UTC+2`, `Z`.
fn offset(name: &str) -> Option<i64> {
    if ["Z", "UTC", "GMT", "UT"].contains(&name) { return Some(0) }
    let rest = ["UTC", "GMT", "UT"].iter().find_map(|p| name.strip_prefix(p)).unwrap_or(name);
    let sign = match rest.chars().next()? { '+' => 1, '-' => -1, _ => return None };
    let rest = &rest[1..];
    let parts: Vec<&str> = if rest.contains(':') { rest.split(':').collect() } else if rest.len() <= 2 { vec![rest] } else if rest.is_ascii() && rest.len() % 2 == 0 && rest.len() <= 6 { (0..rest.len() / 2).map(|i| &rest[2 * i..2 * i + 2]).collect() } else { return None };
    if parts.len() > 3 || parts.iter().enumerate().any(|(i, p)| !p.bytes().all(|b| b.is_ascii_digit()) || p.len() != 2 && !(i == 0 && parts.len() == 1 && p.len() == 1)) { return None }
    let n: Vec<i64> = parts.iter().map(|p| p.parse().ok()).collect::<Option<_>>()?;
    if n[0] > 18 || n[1..].iter().any(|n| *n > 59) || n[0] == 18 && n[1..].iter().any(|n| *n > 0) { return None }
    Some(sign * (n[0] * HOUR + n.get(1).unwrap_or(&0) * 60_000 + n.get(2).unwrap_or(&0) * 1000))
}

/// Periods to count records by: calendar units or a fixed length, in a time zone, and moved by an offset.
#[derive(Clone, Debug)]
pub struct Periods { pub step: Step, pub zone: Arc<Zone>, pub offset: i64 }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step { Unit(Unit), Fixed(i64) }
impl Periods {
    /// The start of the period this is in.
    #[inline]
    pub fn floor(&self, ms: i64) -> i64 { self.whole(ms.saturating_sub(self.offset)).saturating_add(self.offset) }
    fn whole(&self, ms: i64) -> i64 {
        let floor = |local: i64| match self.step { Step::Unit(u) => u.floor(local), Step::Fixed(n) => local.div_euclid(n) * n };
        if let [(_, offset)] = self.zone.from[..] { return floor(ms.saturating_add(offset)).saturating_sub(offset) }
        match self.step { Step::Unit(u) if !matches!(u, Unit::Hour | Unit::Minute | Unit::Second | Unit::Milli) => self.zone.first(floor(self.zone.local(ms))), _ => self.zone.latest(ms, floor) }
    }
    /// The start of the next period, given the start of one.
    pub fn next(&self, start: i64) -> Option<i64> {
        let from = start.checked_sub(self.offset)?;
        let step = |local: i64| match self.step { Step::Unit(u) => u.add(local, 1), Step::Fixed(n) => local.checked_add(n) };
        let next = if let [(_, offset)] = self.zone.from[..] { step(from.checked_add(offset)?)?.checked_sub(offset)? } else {
            match self.step {
                Step::Unit(u) if !matches!(u, Unit::Hour | Unit::Minute | Unit::Second | Unit::Milli) => self.zone.first(step(u.floor(self.zone.local(from)))?),
                _ => {
                    let length = step(0)?;
                    let mut by = length;
                    let mut next = self.whole(from.checked_add(by)?);
                    // After the clock is set back, an hour later can be in the same period.
                    while next <= from { by = by.checked_add(length)?; next = self.whole(from.checked_add(by)?) }
                    next
                }
            }
        };
        next.checked_add(self.offset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::parse_iso;
    fn at(s: &str) -> i64 { parse_iso(s).unwrap().ms }
    #[test]
    fn names() {
        for (name, hours) in [("+5", 5.0), ("-03:30", -3.5), ("UTC+2", 2.0), ("Z", 0.0), ("+0530", 5.5), ("GMT", 0.0)] { assert_eq!(Zone::named(name).unwrap().offset(0), (hours * HOUR as f64) as i64, "{name}") }
        for bad in ["", "bogus", "+19", "+5:30", "+123", "europe/paris", "+aa"] { assert!(Zone::named(bad).is_none(), "{bad}") }
        let paris = Zone::named("Europe/Paris").unwrap();
        assert_eq!((paris.offset(at("2024-01-15")), paris.offset(at("2024-07-15")), paris.offset(at("2099-07-15"))), (HOUR, 2 * HOUR, 2 * HOUR));
    }
    #[test]
    fn periods_where_the_clock_changes() {
        let of = |step, zone: &str| Periods { step, zone: Zone::named(zone).unwrap(), offset: 0 };
        let day = of(Step::Unit(Unit::Day), "America/New_York");
        assert_eq!(day.floor(at("2024-03-10T15:00:00Z")), at("2024-03-10T05:00:00Z"));
        assert_eq!(day.next(at("2024-03-10T05:00:00Z")), Some(at("2024-03-11T04:00:00Z")));
        // 1:00 to 2:00 comes twice.
        let hour = of(Step::Unit(Unit::Hour), "America/New_York");
        assert_eq!((hour.floor(at("2024-11-03T05:30:00Z")), hour.floor(at("2024-11-03T06:30:00Z"))), (at("2024-11-03T05:00:00Z"), at("2024-11-03T06:00:00Z")));
        assert_eq!(hour.next(at("2024-11-03T05:00:00Z")), Some(at("2024-11-03T06:00:00Z")));
        // Days that start at 1:00, as midnight is skipped.
        let beirut = of(Step::Unit(Unit::Day), "Asia/Beirut");
        assert_eq!(beirut.floor(at("2024-03-31T10:00:00Z")), at("2024-03-30T22:00:00Z"));
    }
}
