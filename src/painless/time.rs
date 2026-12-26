//! Java's dates and times, as scripts use them.
use super::library::method as call;
use super::run::Machine;
use super::value::*;
use crate::dates::{self, Format, Piece};
use crate::zones::Zone;
use chrono::{Datelike, Days, Months, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, Timelike};
use serde_json::Value;
use std::cmp::Ordering;
use std::sync::{Arc, LazyLock};

const DAY: i64 = 86_400;
const NANOS: i64 = 1_000_000_000;

/// What Java says of an offset it can't read.
pub fn no_offset(s: &str) -> String {
    let mut c: Vec<char> = s.chars().collect();
    if c.len() == 2 { c.insert(1, '0') }
    let s: String = c.iter().collect();
    let wrong = |why: &str| format!("Invalid ID for ZoneOffset, {why}: {s}");
    let places: &[(usize, bool)] = match c.len() { 3 => &[(1, false)], 5 => &[(1, false), (3, false)], 6 => &[(1, false), (4, true)], 7 => &[(1, false), (3, false), (5, false)], 9 => &[(1, false), (4, true), (7, true)], _ => return wrong("invalid format") };
    let mut n = vec![];
    for (at, colon) in places {
        if *colon && c[at - 1] != ':' { return wrong("colon not found when expected") }
        match (c[*at].to_digit(10), c[at + 1].to_digit(10)) { (Some(a), Some(b)) => n.push(a * 10 + b), _ => return wrong("non numeric characters found") }
    }
    if !['+', '-'].contains(&c[0]) { return wrong("plus/minus not found when expected") }
    let sign = if c[0] == '-' { "-" } else { "" };
    let range = |what: &str, v: u32, most: u32| format!("Zone offset {what} not in valid range: value {sign}{v} is not in the range -{most} to {most}");
    if n[0] > 18 { return range("hours", n[0], 18) }
    for (v, what) in n[1..].iter().zip(["minutes", "seconds"]) { if *v > 59 { return range(what, *v, 59) } }
    "Zone offset not in valid range: -18:00 to +18:00".into()
}
/// Whether it could be the name of a region: that starts with a letter, and has more than one.
pub fn region(s: &str) -> bool { s.len() > 1 && s.starts_with(|c: char| c.is_ascii_alphabetic()) }
/// A time zone, with its name. Those that are no more than an offset are of another class.
#[derive(Clone)]
pub struct Place { name: Arc<str>, zone: Arc<Zone>, plain: bool }
impl Place {
    fn ahead(seconds: i64) -> Place { Place { name: written(seconds).into(), zone: Arc::new(Zone::fixed(seconds * 1000)), plain: true } }
    fn named(s: &str) -> Run<Place> {
        let Some(zone) = Zone::named(s) else {
            return thrown("DateTimeException", if s.chars().count() == 1 { no_offset(s) } else if !region(s) || s.contains(|c: char| !c.is_ascii_alphanumeric() && !"/_+-:.~".contains(c)) { format!("Invalid ID for region-based ZoneId, invalid format: {s}") } else if s.starts_with(['+', '-']) { format!("Invalid ID for ZoneOffset, invalid format: {s}") } else { format!("Unknown time-zone ID: {s}") });
        };
        let ahead = || written(zone.offset(0) / 1000);
        Ok(if s == "Z" || s.starts_with(['+', '-']) { Place::ahead(zone.offset(0) / 1000) } else {
            let name = match ["UTC", "GMT", "UT"].iter().find(|p| s.starts_with(**p) && s.len() > p.len() && s[p.len()..].starts_with(['+', '-'])) { Some(p) => if zone.offset(0) == 0 { p.to_string() } else { format!("{p}{}", ahead()) }, None => s.into() };
            Place { name: name.into(), zone, plain: false }
        })
    }
    fn seconds(&self, at: NaiveDateTime) -> i64 { self.zone.offset(at.and_utc().timestamp_millis()) / 1000 }
}
/// `+02:00`, or `Z`.
fn written(s: i64) -> String { if s == 0 { return "Z".into() } let a = s.abs(); let mut out = format!("{}{:02}:{:02}", if s < 0 { '-' } else { '+' }, a / 3600, a / 60 % 60); if a % 60 > 0 { out += &format!(":{:02}", a % 60) } out }

/// A moment and where it's looked at from.
#[derive(Clone)]
pub struct Zoned { at: NaiveDateTime, place: Place }
impl Zoned {
    pub fn millis(&self) -> i64 { millis(self.at) }
    fn local(&self) -> NaiveDateTime { self.at + TimeDelta::seconds(self.place.seconds(self.at)) }
    /// The time on the clock there. It's `before` that says which one, when there are two.
    fn of(local: NaiveDateTime, place: &Place, before: Option<i64>) -> Zoned {
        if let Some(s) = before { let at = local - TimeDelta::seconds(s); if place.seconds(at) == s { return Zoned { at, place: place.clone() } } }
        let ms = local.and_utc().timestamp_millis();
        Zoned { at: local + TimeDelta::milliseconds(place.zone.utc(ms) - ms), place: place.clone() }
    }
    fn with(&self, local: NaiveDateTime) -> Zoned { Zoned::of(local, &self.place, Some(self.place.seconds(self.at))) }
}

pub enum Time {
    Zoned(Zoned), Instant(NaiveDateTime), Date(NaiveDate), Clock(NaiveDateTime), Hour(NaiveTime), Duration(i64, u32), Period(i32, i32, i32), Zone(Place),
    Day(u32), Month(u32), Unit(usize), Field(&'static str), Shape(Shape, Option<Place>), Style(&'static str), Locale(String), Turn(&'static str, i32, u32),
}
/// How a formatter writes: a pattern, or one of the ISO ways with a date, a time and an offset.
#[derive(Clone)]
pub enum Shape { Pattern(Arc<Vec<Format>>, String), Iso { date: bool, time: bool, zone: u8 }, Instant, Basic, Ordinal, Week, Rfc }

const MONTHS: [&str; 12] = ["JANUARY", "FEBRUARY", "MARCH", "APRIL", "MAY", "JUNE", "JULY", "AUGUST", "SEPTEMBER", "OCTOBER", "NOVEMBER", "DECEMBER"];
const DAYS: [&str; 7] = ["MONDAY", "TUESDAY", "WEDNESDAY", "THURSDAY", "FRIDAY", "SATURDAY", "SUNDAY"];
/// The units, with how many nanoseconds they last, or how many months.
const UNITS: [(&str, &str, i64, i32); 15] = [("NANOS", "Nanos", 1, 0), ("MICROS", "Micros", 1000, 0), ("MILLIS", "Millis", 1_000_000, 0), ("SECONDS", "Seconds", NANOS, 0), ("MINUTES", "Minutes", 60 * NANOS, 0), ("HOURS", "Hours", 3600 * NANOS, 0), ("HALF_DAYS", "HalfDays", DAY / 2 * NANOS, 0), ("DAYS", "Days", DAY * NANOS, 0), ("WEEKS", "Weeks", 7 * DAY * NANOS, 0),
    ("MONTHS", "Months", 0, 1), ("YEARS", "Years", 0, 12), ("DECADES", "Decades", 0, 120), ("CENTURIES", "Centuries", 0, 1200), ("MILLENNIA", "Millennia", 0, 12_000), ("QUARTER_YEARS", "QuarterYears", 0, 3)];
const FIELDS: [(&str, &str); 26] = [("NANO_OF_SECOND", "NanoOfSecond"), ("NANO_OF_DAY", "NanoOfDay"), ("MICRO_OF_SECOND", "MicroOfSecond"), ("MICRO_OF_DAY", "MicroOfDay"), ("MILLI_OF_SECOND", "MilliOfSecond"), ("MILLI_OF_DAY", "MilliOfDay"), ("SECOND_OF_MINUTE", "SecondOfMinute"), ("SECOND_OF_DAY", "SecondOfDay"), ("MINUTE_OF_HOUR", "MinuteOfHour"), ("MINUTE_OF_DAY", "MinuteOfDay"), ("HOUR_OF_AMPM", "HourOfAmPm"), ("CLOCK_HOUR_OF_AMPM", "ClockHourOfAmPm"), ("HOUR_OF_DAY", "HourOfDay"), ("CLOCK_HOUR_OF_DAY", "ClockHourOfDay"), ("AMPM_OF_DAY", "AmPmOfDay"),
    ("DAY_OF_WEEK", "DayOfWeek"), ("ALIGNED_DAY_OF_WEEK_IN_MONTH", "AlignedDayOfWeekInMonth"), ("DAY_OF_MONTH", "DayOfMonth"), ("DAY_OF_YEAR", "DayOfYear"), ("EPOCH_DAY", "EpochDay"), ("ALIGNED_WEEK_OF_MONTH", "AlignedWeekOfMonth"), ("MONTH_OF_YEAR", "MonthOfYear"), ("PROLEPTIC_MONTH", "ProlepticMonth"), ("YEAR", "Year"), ("INSTANT_SECONDS", "InstantSeconds"), ("OFFSET_SECONDS", "OffsetSeconds")];
const STYLES: [&str; 6] = ["FULL", "FULL_STANDALONE", "SHORT", "SHORT_STANDALONE", "NARROW", "NARROW_STANDALONE"];
/// The fields that only Java's ISO calendar has.
const ISO: [&str; 4] = ["QUARTER_OF_YEAR", "DAY_OF_QUARTER", "WEEK_OF_WEEK_BASED_YEAR", "WEEK_BASED_YEAR"];
const LOCALES: [(&str, &str); 14] = [("ROOT", ""), ("ENGLISH", "en"), ("US", "en_US"), ("UK", "en_GB"), ("CANADA", "en_CA"), ("FRENCH", "fr"), ("FRANCE", "fr_FR"), ("GERMAN", "de"), ("GERMANY", "de_DE"), ("ITALIAN", "it"), ("ITALY", "it_IT"), ("JAPAN", "ja_JP"), ("KOREA", "ko_KR"), ("CHINA", "zh_CN")];
const EPOCH: NaiveDateTime = chrono::DateTime::UNIX_EPOCH.naive_utc();

pub fn utc() -> &'static Place { static UTC: LazyLock<Place> = LazyLock::new(|| Place::ahead(0)); &UTC }
/// A date of a record, in UTC as scripts see it.
pub fn moment(ms: i64, nanos: u32) -> V { V::time(Time::Zoned(Zoned { at: at(ms, nanos), place: utc().clone() })) }
fn at(ms: i64, nanos: u32) -> NaiveDateTime { chrono::DateTime::from_timestamp_millis(ms).map_or(EPOCH, |d| d.naive_utc()) + TimeDelta::nanoseconds(nanos.into()) }
fn millis(t: NaiveDateTime) -> i64 { t.and_utc().timestamp_millis() }
/// The seconds and the rest of it, as the start of the second and what comes after it.
fn split(d: TimeDelta) -> (i64, u32) { let (s, n) = (d.num_seconds(), d.subsec_nanos()); if n < 0 { (s - 1, (i64::from(n) + NANOS) as u32) } else { (s, n as u32) } }
fn far<T>() -> Run<T> { thrown("DateTimeException", "a date that's too far away") }

/// `10:00`, with seconds and what's less when there are any.
fn hour(t: NaiveTime) -> String {
    let (s, n) = (t.second(), t.nanosecond() % NANOS as u32);
    let mut out = format!("{:02}:{:02}", t.hour(), t.minute());
    if s > 0 || n > 0 { out += &format!(":{s:02}{}", part(n)) }
    out
}
fn part(n: u32) -> String { if n == 0 { String::new() } else if n % 1_000_000 == 0 { format!(".{:03}", n / 1_000_000) } else if n % 1000 == 0 { format!(".{:06}", n / 1000) } else { format!(".{n:09}") } }
fn date(d: NaiveDate) -> String { let y = d.year(); if y > 9999 { format!("+{y}-{:02}-{:02}", d.month(), d.day()) } else if y < 0 { format!("-{:04}-{:02}-{:02}", -y, d.month(), d.day()) } else { format!("{y:04}-{:02}-{:02}", d.month(), d.day()) } }

impl Time {
    pub fn class(&self) -> &'static str {
        match self {
            Time::Zoned(_) => "java.time.ZonedDateTime", Time::Instant(_) => "java.time.Instant", Time::Date(_) => "java.time.LocalDate", Time::Clock(_) => "java.time.LocalDateTime", Time::Hour(_) => "java.time.LocalTime", Time::Duration(..) => "java.time.Duration", Time::Period(..) => "java.time.Period", Time::Zone(z) => if z.plain { "java.time.ZoneOffset" } else { "java.time.ZoneId" },
            Time::Day(_) => "java.time.DayOfWeek", Time::Month(_) => "java.time.Month", Time::Unit(_) => "java.time.temporal.ChronoUnit", Time::Field(_) => "java.time.temporal.ChronoField", Time::Shape(..) => "java.time.format.DateTimeFormatter", Time::Style(_) => "java.time.format.TextStyle", Time::Locale(_) => "java.util.Locale", Time::Turn(..) => "java.time.temporal.TemporalAdjuster",
        }
    }
    pub fn text(&self) -> String {
        match self {
            Time::Zoned(z) => { let (l, s) = (z.local(), written(z.place.seconds(z.at))); format!("{}T{}{s}{}", date(l.date()), hour(l.time()), if z.place.plain { String::new() } else { format!("[{}]", z.place.name) }) }
            Time::Instant(t) => format!("{}T{:02}:{:02}:{:02}{}Z", date(t.date()), t.hour(), t.minute(), t.second(), part(t.nanosecond())),
            Time::Date(d) => date(*d), Time::Clock(t) => format!("{}T{}", date(t.date()), hour(t.time())), Time::Hour(t) => hour(*t),
            Time::Duration(s, n) => {
                if *s == 0 && *n == 0 { return "PT0S".into() }
                let total = if *s < 0 && *n > 0 { s + 1 } else { *s };
                let (h, m, left) = (total / 3600, total % 3600 / 60, total % 60);
                let mut out = String::from("PT");
                if h != 0 { out += &format!("{h}H") }
                if m != 0 { out += &format!("{m}M") }
                if left == 0 && *n == 0 && out.len() > 2 { return out }
                let rest = if *s < 0 && *n > 0 { NANOS as u32 - n } else { *n };
                out += &if *s < 0 && *n > 0 && left == 0 { "-0".into() } else { left.to_string() };
                if rest > 0 { out += &format!(".{}", format!("{rest:09}").trim_end_matches('0')) }
                out + "S"
            }
            Time::Period(y, m, d) => if (*y, *m, *d) == (0, 0, 0) { "P0D".into() } else { let one = |n: i32, c| if n == 0 { String::new() } else { format!("{n}{c}") }; format!("P{}{}{}", one(*y, 'Y'), one(*m, 'M'), one(*d, 'D')) },
            Time::Zone(z) => z.name.to_string(), Time::Day(d) => DAYS[*d as usize - 1].into(), Time::Month(m) => MONTHS[*m as usize - 1].into(), Time::Unit(u) => UNITS[*u].1.into(), Time::Field(f) => FIELDS.iter().find(|x| x.0 == *f).map_or(*f, |x| x.1).into(),
            Time::Shape(Shape::Pattern(_, p), _) => p.clone(), Time::Shape(..) => "DateTimeFormatter".into(), Time::Style(s) => (*s).into(), Time::Locale(l) => l.clone(), Time::Turn(..) => "TemporalAdjuster".into(),
        }
    }
    /// Whether it has a form in answers.
    pub fn written(&self) -> bool { !matches!(self, Time::Zone(_) | Time::Unit(_) | Time::Field(_) | Time::Shape(..) | Time::Style(_) | Time::Locale(_) | Time::Turn(..)) }
    pub fn json(&self) -> Value {
        let show = |t: NaiveDateTime, zone: Option<&Zone>| { let ms = millis(t); Value::String(dates::show_in(ms, (t - at(ms, 0)).num_nanoseconds().unwrap_or(0) as u32, &dates::nanos_formats(), zone)) };
        match self { Time::Zoned(z) => show(z.at, Some(&z.place.zone)), Time::Instant(t) => show(*t, None), Time::Clock(t) => show(*t, None), Time::Hour(t) => Value::String(if t.nanosecond() % 1_000_000 == 0 { t.format("%H:%M:%S%.3f") } else { t.format("%H:%M:%S%.9f") }.to_string()), t => Value::String(t.text()) }
    }
    pub fn equals(&self, o: &Time) -> bool {
        match (self, o) {
            (Time::Zoned(a), Time::Zoned(b)) => a.at == b.at && a.place.name == b.place.name, (Time::Shape(..), _) | (_, Time::Shape(..)) => false,
            (a, b) => a.class() == b.class() && a.text() == b.text(),
        }
    }
    pub fn compare(&self, o: &Time) -> Option<Ordering> {
        Some(match (self, o) {
            (Time::Zoned(a), Time::Zoned(b)) => a.at.cmp(&b.at).then_with(|| a.local().cmp(&b.local())).then_with(|| a.place.name.cmp(&b.place.name)), (Time::Instant(a), Time::Instant(b)) | (Time::Clock(a), Time::Clock(b)) => a.cmp(b), (Time::Date(a), Time::Date(b)) => a.cmp(b), (Time::Hour(a), Time::Hour(b)) => a.cmp(b),
            (Time::Duration(a, b), Time::Duration(c, d)) => (a, b).cmp(&(c, d)), (Time::Day(a), Time::Day(b)) | (Time::Month(a), Time::Month(b)) => a.cmp(b), (Time::Unit(a), Time::Unit(b)) => a.cmp(b), _ => return None,
        })
    }
    /// The time on the clock, if it has a date.
    fn local(&self) -> Option<NaiveDateTime> { Some(match self { Time::Zoned(z) => z.local(), Time::Instant(t) | Time::Clock(t) => *t, Time::Date(d) => d.and_time(NaiveTime::MIN), Time::Hour(t) => EPOCH.date().and_time(*t), _ => return None }) }
    /// The same kind with another time on the clock.
    fn with(&self, t: NaiveDateTime) -> Time { match self { Time::Zoned(z) => Time::Zoned(z.with(t)), Time::Instant(_) => Time::Instant(t), Time::Date(_) => Time::Date(t.date()), Time::Hour(_) => Time::Hour(t.time()), _ => Time::Clock(t) } }
    /// How exact it is: with a date, with a time.
    fn has(&self) -> (bool, bool) { match self { Time::Date(_) => (true, false), Time::Hour(_) => (false, true), _ => (true, true) } }
    fn plus(&self, n: i64, unit: usize) -> Run<Time> {
        let (name, shown, nanos, months) = UNITS[unit];
        let Some(local) = self.local() else { return argument("not a time") };
        let (day, clock) = self.has();
        if !clock && months == 0 && nanos < DAY * NANOS || !day && (months > 0 || nanos >= DAY * NANOS) || matches!(self, Time::Instant(_)) && (months > 0 || name == "WEEKS") { return thrown("UnsupportedTemporalTypeException", format!("Unsupported unit: {shown}")) }
        let moved = |t: NaiveDateTime| -> Option<NaiveDateTime> {
            if months > 0 { let n = n.checked_mul(months.into())?; let by = Months::new(u32::try_from(n.unsigned_abs()).ok()?); return if n < 0 { t.checked_sub_months(by) } else { t.checked_add_months(by) } }
            if nanos >= DAY * NANOS { let n = n.checked_mul(nanos / NANOS / DAY)?; let by = Days::new(n.unsigned_abs()); return if n < 0 { t.checked_sub_days(by) } else { t.checked_add_days(by) } }
            let all = i128::from(n) * i128::from(nanos);
            t.checked_add_signed(TimeDelta::new(i64::try_from(all.div_euclid(NANOS.into())).ok()?, all.rem_euclid(NANOS.into()) as u32)?)
        };
        Ok(match self {
            // Hours are as long wherever the clock changes, days aren't.
            Time::Zoned(z) if months == 0 && nanos < DAY * NANOS => Time::Zoned(Zoned { at: moved(z.at).map_or_else(far, Ok)?, place: z.place.clone() }),
            Time::Hour(t) => { let by = i128::from(n) * i128::from(nanos); Time::Hour(t.overflowing_add_signed(TimeDelta::nanoseconds(by.rem_euclid(i128::from(DAY * NANOS)) as i64)).0) }
            _ => self.with(moved(local).map_or_else(far, Ok)?),
        })
    }
    fn plus_all(&self, by: &V, sign: i64) -> Run<Time> {
        match by {
            V::Obj(o) if let Obj::Time(Time::Duration(s, n)) = &**o => self.plus(sign * s, 3)?.plus(sign * i64::from(*n), 0),
            V::Obj(o) if let Obj::Time(Time::Period(y, m, d)) = &**o => self.plus(sign * (i64::from(*y) * 12 + i64::from(*m)), 9)?.plus(sign * i64::from(*d), 7),
            v => v.wrong("java.time.temporal.TemporalAmount"),
        }
    }
    /// Whole units from this until then.
    fn until(&self, to: &Time, unit: usize) -> Run<i64> {
        let (_, _, nanos, months) = UNITS[unit];
        let (Some(mut a), Some(mut b)) = (self.local(), to.local()) else { return argument("not times") };
        match (self, to) {
            (Time::Zoned(x), Time::Zoned(y)) => if months == 0 && nanos < DAY * NANOS { (a, b) = (x.at, y.at) } else { b = Zoned { at: y.at, place: x.place.clone() }.local() },
            (a, b) if a.class() != b.class() => return thrown("DateTimeException", format!("Unable to obtain {} from TemporalAccessor: {} of type {}", a.class().rsplit('.').next().unwrap_or_default(), b.text(), b.class())),
            _ => {}
        }
        if months > 0 {
            let whole = |t: NaiveDateTime| i64::from(t.year()) * 12 + i64::from(t.month0());
            let (n, rest) = (whole(b) - whole(a), (b.day(), b.time()).cmp(&(a.day(), a.time())));
            return Ok((n - i64::from(n > 0 && rest == Ordering::Less) + i64::from(n < 0 && rest == Ordering::Greater)) / i64::from(months))
        }
        let (s, n) = split(b - a);
        Ok(((i128::from(s) * i128::from(NANOS) + i128::from(n)) / i128::from(nanos)) as i64)
    }
    fn field(&self, name: &str) -> Run<i64> {
        let wrong = || thrown("UnsupportedTemporalTypeException", format!("Unsupported field: {}", FIELDS.iter().find(|f| f.0 == name).map_or(name, |f| f.1)));
        match self { Time::Day(d) => return if name == "DAY_OF_WEEK" { Ok(i64::from(*d)) } else { wrong() }, Time::Month(m) => return if name == "MONTH_OF_YEAR" { Ok(i64::from(*m)) } else { wrong() }, _ => {} }
        let (Some(t), (day, clock)) = (self.local(), self.has()) else { return wrong() };
        let of_day = i64::from(t.num_seconds_from_midnight()) * NANOS + i64::from(t.nanosecond());
        if matches!(self, Time::Instant(_)) && !["INSTANT_SECONDS", "NANO_OF_SECOND", "MICRO_OF_SECOND", "MILLI_OF_SECOND"].contains(&name) { return wrong() }
        let of = match name {
            "NANO_OF_SECOND" => i64::from(t.nanosecond()), "NANO_OF_DAY" => of_day, "MICRO_OF_SECOND" => i64::from(t.nanosecond()) / 1000, "MICRO_OF_DAY" => of_day / 1000, "MILLI_OF_SECOND" => i64::from(t.nanosecond()) / 1_000_000, "MILLI_OF_DAY" => of_day / 1_000_000, "SECOND_OF_MINUTE" => t.second().into(), "SECOND_OF_DAY" => of_day / NANOS,
            "MINUTE_OF_HOUR" => t.minute().into(), "MINUTE_OF_DAY" => of_day / NANOS / 60, "HOUR_OF_AMPM" => i64::from(t.hour() % 12), "CLOCK_HOUR_OF_AMPM" => i64::from((t.hour() + 11) % 12 + 1), "HOUR_OF_DAY" => t.hour().into(), "CLOCK_HOUR_OF_DAY" => i64::from((t.hour() + 23) % 24 + 1), "AMPM_OF_DAY" => i64::from(t.hour() / 12), _ => -1,
        };
        if of >= 0 { return if clock { Ok(of) } else { wrong() } }
        if !day { return wrong() }
        let week = t.iso_week();
        Ok(match name {
            "DAY_OF_WEEK" => t.weekday().number_from_monday().into(), "ALIGNED_DAY_OF_WEEK_IN_MONTH" => i64::from(t.day0() % 7 + 1), "DAY_OF_MONTH" => t.day().into(), "DAY_OF_YEAR" => t.ordinal().into(), "EPOCH_DAY" => t.date().signed_duration_since(EPOCH.date()).num_days(), "ALIGNED_WEEK_OF_MONTH" => i64::from(t.day0() / 7 + 1), "MONTH_OF_YEAR" => t.month().into(), "PROLEPTIC_MONTH" => i64::from(t.year()) * 12 + i64::from(t.month0()), "YEAR" => t.year().into(),
            "QUARTER_OF_YEAR" => i64::from(t.month0() / 3 + 1), "DAY_OF_QUARTER" => t.date().signed_duration_since(NaiveDate::from_ymd_opt(t.year(), t.month0() / 3 * 3 + 1, 1).unwrap_or_default()).num_days() + 1, "WEEK_OF_WEEK_BASED_YEAR" => week.week().into(), "WEEK_BASED_YEAR" => week.year().into(),
            "INSTANT_SECONDS" => match self { Time::Zoned(z) => z.at.and_utc().timestamp(), Time::Instant(t) => t.and_utc().timestamp(), _ => return wrong() }, "OFFSET_SECONDS" => match self { Time::Zoned(z) => z.place.seconds(z.at), _ => return wrong() }, _ => return wrong(),
        })
    }
    /// With another day, month, hour and so on. A day that a month doesn't have becomes its last.
    fn changed(&self, name: &str, n: i64) -> Run<Time> {
        let Some(t) = self.local() else { return argument("not a time") };
        let small = u32::try_from(n).unwrap_or(u32::MAX);
        let invalid = |what: &str, range: &str| thrown("DateTimeException", format!("Invalid value for {what} (valid values {range}): {n}"));
        let last = |y: i32, m: u32| length(y, m);
        let new = match name {
            "DAY_OF_MONTH" => { if !(1..=31).contains(&n) { return invalid("DayOfMonth", "1 - 28/31") } let Some(t) = t.with_day(small) else { return thrown("DateTimeException", format!("Invalid date '{} {n}'", MONTHS[t.month0() as usize])) }; t }
            "DAY_OF_YEAR" => match t.with_ordinal(small) { Some(t) => t, None => return if n == 366 { thrown("DateTimeException", format!("Invalid date 'DayOfYear 366' as '{}' is not a leap year", t.year())) } else { invalid("DayOfYear", "1 - 365/366") } },
            "MONTH_OF_YEAR" => { if !(1..=12).contains(&n) { return invalid("MonthOfYear", "1 - 12") } NaiveDate::from_ymd_opt(t.year(), small, t.day().min(last(t.year(), small))).unwrap_or_default().and_time(t.time()) }
            "YEAR" => { let y = n as i32; let Some(d) = NaiveDate::from_ymd_opt(y, t.month(), t.day().min(last(y, t.month()))) else { return far() }; d.and_time(t.time()) }
            "DAY_OF_WEEK" => { if !(1..=7).contains(&n) { return invalid("DayOfWeek", "1 - 7") } t + TimeDelta::days(n - i64::from(t.weekday().number_from_monday())) }
            "HOUR_OF_DAY" => match t.with_hour(small) { Some(t) => t, None => return invalid("HourOfDay", "0 - 23") }, "MINUTE_OF_HOUR" => match t.with_minute(small) { Some(t) => t, None => return invalid("MinuteOfHour", "0 - 59") }, "SECOND_OF_MINUTE" => match t.with_second(small) { Some(t) => t, None => return invalid("SecondOfMinute", "0 - 59") },
            "NANO_OF_SECOND" => match t.with_nanosecond(small).filter(|_| n < NANOS) { Some(t) => t, None => return invalid("NanoOfSecond", "0 - 999999999") }, "MILLI_OF_SECOND" if (0..1000).contains(&n) => t.with_nanosecond(small * 1_000_000).unwrap_or(t),
            "MILLI_OF_DAY" | "SECOND_OF_DAY" | "NANO_OF_DAY" | "MINUTE_OF_DAY" if n >= 0 => { let each = match name { "MILLI_OF_DAY" => 1_000_000, "SECOND_OF_DAY" => NANOS, "MINUTE_OF_DAY" => 60 * NANOS, _ => 1 }; t.date().and_time(NaiveTime::MIN) + TimeDelta::nanoseconds(n.saturating_mul(each).min(DAY * NANOS - 1)) }
            "EPOCH_DAY" => EPOCH.date().checked_add_signed(TimeDelta::days(n)).map_or_else(far, Ok)?.and_time(t.time()),
            _ => return unsupported(format!("changing [{name}] of a time")),
        };
        Ok(self.with(new))
    }
    fn truncated(&self, unit: usize) -> Run<Time> {
        let (_, _, nanos, months) = UNITS[unit];
        let Some(t) = self.local() else { return argument("not a time") };
        if months > 0 || nanos > DAY * NANOS { return thrown("UnsupportedTemporalTypeException", "Unit is too large to be used for truncation") }
        let of = i64::from(t.num_seconds_from_midnight()) * NANOS + i64::from(t.nanosecond());
        Ok(self.with(t.date().and_time(NaiveTime::MIN) + TimeDelta::nanoseconds(of / nanos * nanos)))
    }
}
fn length(year: i32, month: u32) -> u32 { match month { 2 => if leap(year) { 29 } else { 28 }, 4 | 6 | 9 | 11 => 30, _ => 31 } }
fn leap(y: i32) -> bool { y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) }

// ---- reading and writing ---------------------------------------------------------------------------------------------------
fn unreadable<T>(s: &str) -> Run<T> { thrown("DateTimeParseException", format!("Text '{s}' could not be parsed at index 0")) }
/// What a formatter reads: a date and a time as far as it has them, the offset and the zone.
#[derive(Default)]
struct Read { date: Option<NaiveDate>, time: Option<NaiveTime>, offset: Option<i64>, zone: Option<Place> }
fn offset_at_end(s: &str) -> Option<(usize, i64)> {
    if s.ends_with('Z') { return Some((s.len() - 1, 0)) }
    let at = s.rfind(['+', '-'])?;
    let p = Place::named(&s[at..]).ok()?;
    Some((at, p.seconds(EPOCH)))
}
fn iso(s: &str, date: bool, time: bool, zone: u8) -> Option<Read> {
    let (mut s, mut out) = (s, Read::default());
    if zone == 2 && let Some(at) = s.find('[') { out.zone = Some(Place::named(s[at + 1..].strip_suffix(']')?).ok()?); s = &s[..at] }
    if date {
        let len = s.find('T').filter(|_| time).or_else(|| if time { None } else { s[1..].rfind(['+', 'Z']).map(|i| i + 1) }).unwrap_or(s.len().min(if zone > 0 && !time { 10 } else { s.len() }));
        let d = &s[..len];
        let b = d.as_bytes();
        if d.len() < 10 || !(b[0].is_ascii_digit() && d.len() == 10 || b[0] == b'+' && d.len() > 11 || b[0] == b'-') { return None }
        out.date = Some(NaiveDate::parse_from_str(d, "%Y-%m-%d").ok().filter(|_| b[d.len() - 3] == b'-' && b[d.len() - 6] == b'-')?);
        s = &s[len..];
        if time { s = s.strip_prefix('T')? }
    }
    if zone > 0 && let Some((at, ahead)) = offset_at_end(s) { out.offset = Some(ahead); s = &s[..at] }
    if time {
        let (h, frac) = s.split_once('.').unwrap_or((s, ""));
        if s.ends_with('.') || frac.len() > 9 || !frac.bytes().all(|b| b.is_ascii_digit()) || !frac.is_empty() && h.len() != 8 { return None }
        let p: Vec<u32> = h.split(':').map(|p| p.parse().ok().filter(|_| p.len() == 2 && p.as_bytes()[0].is_ascii_digit())).collect::<Option<_>>()?;
        out.time = Some(NaiveTime::from_hms_nano_opt(*p.first()?, *p.get(1)?, p.get(2).copied().unwrap_or(0), if frac.is_empty() { 0 } else { format!("{frac:0<9}").parse().ok()? }).filter(|_| p.len() < 4)?);
    } else if !s.is_empty() { return None }
    Some(out)
}
impl Shape {
    fn read(&self, s: &str) -> Option<Read> {
        match self {
            Shape::Iso { date, time, zone } => iso(s, *date, *time, *zone),
            Shape::Instant => iso(s, true, true, 1).filter(|r| r.offset.is_some()),
            Shape::Basic => Some(Read { date: NaiveDate::parse_from_str(s, "%Y%m%d").ok().filter(|_| s.len() == 8), ..Default::default() }).filter(|r| r.date.is_some()),
            Shape::Ordinal => Some(Read { date: NaiveDate::parse_from_str(s, "%Y-%j").ok().filter(|_| s.len() == 8), ..Default::default() }).filter(|r| r.date.is_some()),
            Shape::Week => Some(Read { date: NaiveDate::parse_from_str(s, "%G-W%V-%u").ok(), ..Default::default() }).filter(|r| r.date.is_some()),
            Shape::Rfc => { let d = chrono::DateTime::parse_from_rfc2822(s).ok()?; Some(Read { date: Some(d.naive_local().date()), time: Some(d.time()), offset: Some(d.offset().local_minus_utc().into()), zone: None }) }
            Shape::Pattern(formats, _) => {
                let m = dates::parse(s, formats)?;
                let has = |of: &str| matches!(&formats[..], [Format::Pattern(p)] if p.iter().any(|p| matches!(p, Piece::Part(c, _) if of.contains(*c))));
                let offset = if m.zoned { Some(offset_at_end(s)?.1) } else { None };
                let t = at(m.ms, m.nanos) + TimeDelta::seconds(offset.unwrap_or(0));
                Some(Read { date: Some(t.date()).filter(|_| has("yu") && has("MLD") && has("dD")), time: Some(t.time()).filter(|_| has("Hk") || has("hK") && has("a")), offset, zone: None })
            }
        }
    }
    fn show(&self, t: &Time, place: Option<&Place>) -> Run<String> {
        let t = match (t, place) { (Time::Zoned(z), Some(p)) => &Time::Zoned(Zoned { at: z.at, place: p.clone() }), (Time::Instant(at), Some(p)) => &Time::Zoned(Zoned { at: *at, place: p.clone() }), (t, _) => t };
        let ((day, clock), Some(l)) = (t.has(), t.local()) else { return t.missing("YearOfEra") };
        let ahead = match t { Time::Zoned(z) => Some(z.place.seconds(z.at)), _ => None };
        let full = |t: NaiveTime| { let n = t.nanosecond(); format!("{:02}:{:02}:{:02}{}", t.hour(), t.minute(), t.second(), if n == 0 { String::new() } else { format!(".{}", format!("{n:09}").trim_end_matches('0')) }) };
        if matches!(t, Time::Instant(_)) && !matches!(self, Shape::Instant) { return t.missing("YearOfEra") }
        Ok(match self {
            Shape::Instant => match t { Time::Zoned(z) => Time::Instant(z.at).text(), Time::Instant(_) => t.text(), t => return t.missing("InstantSeconds") },
            Shape::Iso { date: d, time: c, zone } => {
                if *d && !day { return t.missing("Year") }
                if *c && !clock { return t.missing("HourOfDay") }
                if *zone == 1 && ahead.is_none() && !matches!((d, c), (true, false) | (false, true)) { return t.missing("OffsetSeconds") }
                let mut out = String::new();
                if *d { out += &date(l.date()) }
                if *d && *c { out.push('T') }
                if *c { out += &full(l.time()) }
                if *zone > 0 && let Some(s) = ahead { out += &written(s) }
                if *zone == 2 && *c && *d && let Time::Zoned(z) = t && !z.place.plain { out += &format!("[{}]", z.place.name) }
                out
            }
            Shape::Basic => format!("{:04}{:02}{:02}{}", l.year(), l.month(), l.day(), ahead.map_or_else(String::new, |s| written(s).replace(':', ""))), Shape::Ordinal => format!("{:04}-{:03}{}", l.year(), l.ordinal(), ahead.map_or_else(String::new, written)), Shape::Week => format!("{:04}-W{:02}-{}{}", l.iso_week().year(), l.iso_week().week(), l.weekday().number_from_monday(), ahead.map_or_else(String::new, written)),
            Shape::Rfc => { let Some(s) = ahead else { return t.missing("OffsetSeconds") }; format!("{}, {} {} {:04} {:02}:{:02}:{:02} {}", capital(DAYS[l.weekday().num_days_from_monday() as usize], 3), l.day(), capital(MONTHS[l.month0() as usize], 3), l.year(), l.hour(), l.minute(), l.second(), if s == 0 { "GMT".into() } else { written(s).replace(':', "") }) }
            Shape::Pattern(formats, _) => {
                for p in match &formats[..] { [Format::Pattern(p)] => &p[..], _ => &[] } {
                    let Piece::Part(c, _) = p else { continue };
                    let (is_day, is_zone) = ("yuMLdDE".contains(*c), "XxZ".contains(*c));
                    if is_zone && ahead.is_none() { return t.missing("OffsetSeconds") }
                    if is_day && !day || !is_day && !is_zone && !clock { return t.missing(match c { 'y' => "YearOfEra", 'u' => "Year", 'M' | 'L' => "MonthOfYear", 'd' => "DayOfMonth", 'D' => "DayOfYear", 'E' => "DayOfWeek", 'H' => "HourOfDay", 'h' => "ClockHourOfAmPm", 'm' => "MinuteOfHour", 's' => "SecondOfMinute", 'S' => "NanoOfSecond", _ => "AmPmOfDay" }) }
                }
                let utc = l - TimeDelta::seconds(ahead.unwrap_or(0));
                let ms = millis(utc);
                dates::show_in(ms, (utc - at(ms, 0)).num_nanoseconds().unwrap_or(0) as u32, formats, Some(&Zone::fixed(ahead.unwrap_or(0) * 1000)))
            }
        })
    }
}
impl Time { fn missing<T>(&self, field: &str) -> Run<T> { thrown("UnsupportedTemporalTypeException", format!("Unsupported field: {field}")) } }
fn capital(name: &str, letters: usize) -> String { name[..1].to_string() + &name[1..letters.min(name.len())].to_lowercase() }
fn pattern(p: &str, short: bool) -> Run<Time> {
    let formats = dates::pattern(p).or_else(|e| argument(e.reason))?;
    if matches!(&formats[..], [Format::Pattern(p)] if p.iter().any(|p| matches!(p, Piece::Maybe(_)))) { return unsupported(format!("[ in the date pattern [{p}] of a script")) }
    Ok(Time::Shape(Shape::Pattern(Arc::new(if short { dates::plain(formats) } else { formats }), p.into()), None))
}

// ---- for the interpreter --------------------------------------------------------------------------------------------------
fn known<'v>(v: &'v V, what: &str) -> Run<&'v Time> { match v { V::Obj(o) if let Obj::Time(t) = &**o => Ok(t), V::Null => nothing(what), v => v.wrong(what) } }
macro_rules! take { ($name:ident, $kind:ident, $to:ty, $class:literal) => { fn $name(v: &V) -> Run<$to> { match known(v, $class)? { Time::$kind(x) => Ok(x.clone()), _ => v.wrong($class) } } } }
take!(place, Zone, Place, "java.time.ZoneId");
take!(unit, Unit, usize, "java.time.temporal.TemporalUnit");
take!(field, Field, &'static str, "java.time.temporal.TemporalField");
take!(day, Day, u32, "java.time.DayOfWeek");
take!(plain, Date, NaiveDate, "java.time.LocalDate");
take!(clock, Hour, NaiveTime, "java.time.LocalTime");
take!(both, Clock, NaiveDateTime, "java.time.LocalDateTime");
take!(instant, Instant, NaiveDateTime, "java.time.Instant");

pub fn constant(class: &str, name: &str) -> Option<V> {
    let shape = |date, time, zone| Time::Shape(Shape::Iso { date, time, zone }, None);
    let at = |all: &[&str]| all.iter().position(|n| *n == name).map(|i| i as u32 + 1);
    Some(V::time(match (class, name) {
        ("DayOfWeek", _) => Time::Day(at(&DAYS)?), ("Month", _) => Time::Month(at(&MONTHS)?), ("ChronoUnit", n) if n != "QUARTER_YEARS" => Time::Unit(UNITS.iter().position(|u| u.0 == n)?), ("ChronoField", _) => Time::Field(FIELDS.iter().find(|f| f.0 == name)?.0), ("TextStyle", _) => Time::Style(STYLES.iter().find(|s| **s == name)?),
        ("IsoFields", "QUARTER_YEARS") => Time::Unit(14), ("IsoFields", _) => Time::Field(ISO.iter().find(|f| **f == name)?),
        ("Locale", _) => Time::Locale(LOCALES.iter().find(|l| l.0 == name)?.1.into()),
        ("Instant", "EPOCH") => Time::Instant(EPOCH), ("Duration", "ZERO") => Time::Duration(0, 0), ("Period", "ZERO") => Time::Period(0, 0, 0), ("LocalTime", "MIDNIGHT" | "MIN") => Time::Hour(NaiveTime::MIN), ("LocalTime", "NOON") => Time::Hour(NaiveTime::from_hms_opt(12, 0, 0)?), ("LocalTime", "MAX") => Time::Hour(NaiveTime::from_hms_nano_opt(23, 59, 59, 999_999_999)?),
        ("ZoneOffset", "UTC") => Time::Zone(Place::ahead(0)), ("ZoneOffset", "MAX") => Time::Zone(Place::ahead(18 * 3600)), ("ZoneOffset", "MIN") => Time::Zone(Place::ahead(-18 * 3600)),
        ("DateTimeFormatter", n) => match n { "ISO_LOCAL_DATE" => shape(true, false, 0), "ISO_LOCAL_TIME" => shape(false, true, 0), "ISO_LOCAL_DATE_TIME" => shape(true, true, 0), "ISO_OFFSET_DATE_TIME" => shape(true, true, 1), "ISO_ZONED_DATE_TIME" | "ISO_DATE_TIME" => shape(true, true, 2), "ISO_DATE" | "ISO_OFFSET_DATE" => shape(true, false, 1), "ISO_TIME" | "ISO_OFFSET_TIME" => shape(false, true, 1), "ISO_INSTANT" => Time::Shape(Shape::Instant, None), "BASIC_ISO_DATE" => Time::Shape(Shape::Basic, None), "ISO_ORDINAL_DATE" => Time::Shape(Shape::Ordinal, None), "ISO_WEEK_DATE" => Time::Shape(Shape::Week, None), "RFC_1123_DATE_TIME" => Time::Shape(Shape::Rfc, None), _ => return None },
        _ => return None,
    }))
}
const STATIC: [(&str, &[(&str, &[usize])]); 15] = [
    ("ZonedDateTime", &[("of", &[2, 3, 8]), ("ofInstant", &[2]), ("ofLocal", &[3]), ("parse", &[1, 2]), ("from", &[1])]), ("Instant", &[("ofEpochMilli", &[1]), ("ofEpochSecond", &[1, 2]), ("parse", &[1]), ("from", &[1])]),
    ("LocalDate", &[("of", &[3]), ("ofEpochDay", &[1]), ("ofYearDay", &[2]), ("parse", &[1, 2]), ("from", &[1])]), ("LocalDateTime", &[("of", &[2, 5, 6, 7]), ("ofInstant", &[2]), ("ofEpochSecond", &[3]), ("parse", &[1, 2]), ("from", &[1])]), ("LocalTime", &[("of", &[2, 3, 4]), ("ofNanoOfDay", &[1]), ("ofSecondOfDay", &[1]), ("parse", &[1, 2]), ("from", &[1])]),
    ("Duration", &[("between", &[2]), ("of", &[2]), ("ofDays", &[1]), ("ofHours", &[1]), ("ofMinutes", &[1]), ("ofSeconds", &[1, 2]), ("ofMillis", &[1]), ("ofNanos", &[1]), ("parse", &[1])]), ("Period", &[("between", &[2]), ("of", &[3]), ("ofDays", &[1]), ("ofWeeks", &[1]), ("ofMonths", &[1]), ("ofYears", &[1]), ("parse", &[1])]),
    ("ZoneId", &[("of", &[1]), ("systemDefault", &[0])]), ("ZoneOffset", &[("of", &[1]), ("ofHours", &[1]), ("ofHoursMinutes", &[2]), ("ofTotalSeconds", &[1])]), ("DayOfWeek", &[("of", &[1]), ("valueOf", &[1]), ("values", &[0]), ("from", &[1])]), ("Month", &[("of", &[1]), ("valueOf", &[1]), ("values", &[0]), ("from", &[1])]), ("ChronoUnit", &[("valueOf", &[1]), ("values", &[0])]),
    ("DateTimeFormatter", &[("ofPattern", &[1, 2])]), ("Locale", &[("forLanguageTag", &[1]), ("getDefault", &[0])]),
    ("TemporalAdjusters", &[("firstDayOfMonth", &[0]), ("lastDayOfMonth", &[0]), ("firstDayOfNextMonth", &[0]), ("firstDayOfYear", &[0]), ("lastDayOfYear", &[0]), ("firstDayOfNextYear", &[0]), ("next", &[1]), ("nextOrSame", &[1]), ("previous", &[1]), ("previousOrSame", &[1]), ("firstInMonth", &[1]), ("lastInMonth", &[1]), ("dayOfWeekInMonth", &[2])]),
];
/// The static methods here. That other classes have none is for the library to say.
pub fn has_static(class: &str, name: &str, n: usize) -> bool { STATIC.iter().find(|c| c.0 == class).is_some_and(|c| c.1.iter().any(|m| m.0 == name && m.1.contains(&n))) }

pub fn fixed(class: &str, name: &str, args: Vec<V>) -> Run<V> {
    let a = |i: usize| &args[i];
    let int = |i: usize| a(i).int();
    let long = |i: usize| a(i).long();
    let made = |y: i32, mo: i32, d: i32| -> Run<NaiveDate> {
        if !(1..=12).contains(&mo) { return thrown("DateTimeException", format!("Invalid value for MonthOfYear (valid values 1 - 12): {mo}")) }
        if !(1..=31).contains(&d) { return thrown("DateTimeException", format!("Invalid value for DayOfMonth (valid values 1 - 28/31): {d}")) }
        NaiveDate::from_ymd_opt(y, mo as u32, d as u32).ok_or(()).or_else(|()| thrown("DateTimeException", if mo == 2 && d == 29 { format!("Invalid date 'February 29' as '{y}' is not a leap year") } else { format!("Invalid date '{} {d}'", MONTHS[mo as usize - 1]) }))
    };
    let told = |from: usize| -> Run<NaiveTime> {
        let part = |i: usize, max: i64, what: &str| -> Run<u32> { let n = if from + i < args.len() { int(from + i)? } else { 0 }; if n < 0 || i64::from(n) > max { return thrown("DateTimeException", format!("Invalid value for {what} (valid values 0 - {max}): {n}")) } Ok(n as u32) };
        Ok(NaiveTime::from_hms_nano_opt(part(0, 23, "HourOfDay")?, part(1, 59, "MinuteOfHour")?, part(2, 59, "SecondOfMinute")?, part(3, NANOS - 1, "NanoOfSecond")?).unwrap_or_default())
    };
    let whole = |s: i128, n: i128| -> Run<Time> { let all = s * i128::from(NANOS) + n; Ok(Time::Duration(i64::try_from(all.div_euclid(NANOS.into())).or_else(|_| thrown("ArithmeticException", "long overflow"))?, all.rem_euclid(NANOS.into()) as u32)) };
    // Either in the ISO way of this class, or with a formatter.
    let read = |usual: Shape| -> Run<Read> {
        let s = a(0).str()?;
        let shape = match args.get(1) { Some(f) => match known(f, "java.time.format.DateTimeFormatter")? { Time::Shape(s, p) => { let mut r = shape_read(s, &a(0).str()?)?; if r.zone.is_none() && r.offset.is_none() { r.zone = p.clone() } return Ok(r) } _ => return f.wrong("java.time.format.DateTimeFormatter") }, None => usual };
        shape.read(&s).map_or_else(|| unreadable(&s), Ok)
    };
    let unable = |what: &str| thrown("DateTimeParseException", format!("Text '{}' could not be parsed: Unable to obtain {what} from TemporalAccessor", args[0]));
    let now = |ms: i64, n: i64| -> Run<NaiveDateTime> { chrono::DateTime::from_timestamp_millis(ms).map_or_else(far, |d| Ok(d.naive_utc() + TimeDelta::nanoseconds(n))) };
    let first = |all: &[&str], n: i64, what: &str| -> Run<u32> { if n < 1 || n as usize > all.len() { thrown("DateTimeException", format!("Invalid value for {what}: {n}")) } else { Ok(n as u32) } };
    Ok(V::time(match (class, name) {
        ("ZonedDateTime", "parse") => {
            let r = read(Shape::Iso { date: true, time: true, zone: 2 })?;
            let (Some(d), Some(t)) = (r.date, r.time) else { return unable("ZonedDateTime") };
            let l = d.and_time(t);
            Time::Zoned(match (r.offset, r.zone) { (Some(s), None) => Zoned { at: l - TimeDelta::seconds(s), place: Place::ahead(s) }, (s, Some(p)) => Zoned::of(l, &p, s), (None, None) => return if args.len() == 1 { unreadable(&args[0].str()?) } else { unable("ZonedDateTime") } })
        }
        ("ZonedDateTime", "of") => Time::Zoned(match args.len() { 2 => Zoned::of(both(a(0))?, &place(a(1))?, None), 3 => Zoned::of(plain(a(0))?.and_time(clock(a(1))?), &place(a(2))?, None), _ => { let t = NaiveTime::from_hms_nano_opt(int(3)? as u32, int(4)? as u32, int(5)? as u32, int(6)? as u32).map_or_else(|| told(3), Ok)?; Zoned::of(made(int(0)?, int(1)?, int(2)?)?.and_time(t), &place(a(7))?, None) } }),
        ("ZonedDateTime", "ofInstant") => Time::Zoned(Zoned { at: instant(a(0))?, place: place(a(1))? }), ("ZonedDateTime", "ofLocal") => Time::Zoned(Zoned::of(both(a(0))?, &place(a(1))?, if a(2).is_null() { None } else { Some(place(a(2))?.seconds(EPOCH)) })),
        ("ZonedDateTime", "from") => match known(a(0), "java.time.ZonedDateTime")? { Time::Zoned(z) => Time::Zoned(z.clone()), t => return thrown("DateTimeException", format!("Unable to obtain ZonedDateTime from TemporalAccessor: {} of type {}", t.text(), t.class())) },
        ("Instant", "ofEpochMilli") => Time::Instant(now(long(0)?, 0)?), ("Instant", "ofEpochSecond") => Time::Instant(now(long(0)?.checked_mul(1000).map_or_else(far, Ok)?, if args.len() > 1 { long(1)? } else { 0 })?),
        ("Instant", "parse") => { let r = read(Shape::Instant)?; let (Some(d), Some(t), Some(s)) = (r.date, r.time, r.offset) else { return unreadable(&a(0).str()?) }; Time::Instant(d.and_time(t) - TimeDelta::seconds(s)) }
        ("Instant", "from") => match known(a(0), "java.time.Instant")? { Time::Zoned(z) => Time::Instant(z.at), Time::Instant(t) => Time::Instant(*t), t => return thrown("DateTimeException", format!("Unable to obtain Instant from TemporalAccessor: {} of type {}", t.text(), t.class())) },
        ("LocalDate", "of") => Time::Date(made(int(0)?, match a(1) { V::Obj(o) if let Obj::Time(Time::Month(m)) = &**o => *m as i32, _ => int(1)? }, int(2)?)?), ("LocalDate", "ofEpochDay") => Time::Date(EPOCH.date().checked_add_signed(TimeDelta::days(long(0)?.clamp(-1 << 40, 1 << 40))).map_or_else(far, Ok)?), ("LocalDate", "ofYearDay") => Time::Date(made(int(0)?, 1, 1)?).changed("DAY_OF_YEAR", long(1)?)?,
        ("LocalDate", "parse") => match read(Shape::Iso { date: true, time: false, zone: 0 })?.date { Some(d) => Time::Date(d), None => return unable("LocalDate") },
        ("LocalDate" | "LocalDateTime" | "LocalTime", "from") => { let t = known(a(0), "java.time.temporal.TemporalAccessor")?; let ((d, c), Some(l)) = (t.has(), t.local().filter(|_| !matches!(t, Time::Instant(_)))) else { return thrown("DateTimeException", format!("Unable to obtain {class} from TemporalAccessor: {} of type {}", t.text(), t.class())) }; match class { "LocalDate" if d => Time::Date(l.date()), "LocalTime" if c => Time::Hour(l.time()), "LocalDateTime" if d && c => Time::Clock(l), _ => return thrown("DateTimeException", format!("Unable to obtain {class} from TemporalAccessor: {} of type {}", t.text(), t.class())) } }
        ("LocalDateTime", "of") => Time::Clock(if args.len() == 2 { plain(a(0))?.and_time(clock(a(1))?) } else { made(int(0)?, int(1)?, int(2)?)?.and_time(told(3)?) }), ("LocalDateTime", "ofInstant") => Time::Clock(Zoned { at: instant(a(0))?, place: place(a(1))? }.local()), ("LocalDateTime", "ofEpochSecond") => Time::Clock(now(long(0)? * 1000, long(1)?)? + TimeDelta::seconds(place(a(2))?.seconds(EPOCH))),
        ("LocalDateTime", "parse") => { let r = read(Shape::Iso { date: true, time: true, zone: 0 })?; let (Some(d), Some(t)) = (r.date, r.time) else { return unable("LocalDateTime") }; Time::Clock(d.and_time(t)) }
        ("LocalTime", "of") => Time::Hour(told(0)?), ("LocalTime", "parse") => match read(Shape::Iso { date: false, time: true, zone: 0 })?.time { Some(t) => Time::Hour(t), None => return unable("LocalTime") }, ("LocalTime", _) => { let n = long(0)?.checked_mul(if name == "ofSecondOfDay" { NANOS } else { 1 }).filter(|n| (0..DAY * NANOS).contains(n)); match n { Some(n) => Time::Hour(NaiveTime::MIN + TimeDelta::nanoseconds(n)), None => return thrown("DateTimeException", "Invalid value for a time of the day") } }
        ("Duration", "between") => {
            let (x, y) = (known(a(0), "java.time.temporal.Temporal")?, known(a(1), "java.time.temporal.Temporal")?);
            let of = |t: &Time| match t { Time::Zoned(z) => Some(z.at), Time::Date(_) => None, t => t.local() };
            let (Some(p), Some(q)) = (of(x), of(y)) else { return thrown("UnsupportedTemporalTypeException", "Unsupported unit: Seconds") };
            let (s, n) = split(q - p);
            Time::Duration(s, n)
        }
        ("Duration", "of") => { let u = UNITS[unit(a(1))?]; if u.3 > 0 || u.0 == "WEEKS" { return thrown("UnsupportedTemporalTypeException", "Unit must not have an estimated duration") } whole(0, i128::from(long(0)?) * i128::from(u.2))? }
        ("Duration", "ofSeconds") => whole(long(0)?.into(), if args.len() > 1 { long(1)?.into() } else { 0 })?, ("Duration", "ofDays" | "ofHours" | "ofMinutes" | "ofMillis" | "ofNanos") => whole(0, i128::from(long(0)?) * i128::from(match name { "ofDays" => DAY * NANOS, "ofHours" => 3600 * NANOS, "ofMinutes" => 60 * NANOS, "ofMillis" => 1_000_000, _ => 1 }))?,
        ("Duration", _) => { let s = a(0).str()?; let (s1, n) = length_of(&s).ok_or(()).or_else(|()| thrown("DateTimeParseException", "Text cannot be parsed to a Duration"))?; whole(s1, n)? }
        ("Period", "between") => { let (x, y) = (plain(a(0))?, plain(a(1))?); between(x, y) }
        ("Period", "parse") => { let s = a(0).str()?; period_of(&s).ok_or(()).or_else(|()| thrown("DateTimeParseException", "Text cannot be parsed to a Period"))? }
        ("Period", "of") => Time::Period(int(0)?, int(1)?, int(2)?), ("Period", "ofYears") => Time::Period(int(0)?, 0, 0), ("Period", "ofMonths") => Time::Period(0, int(0)?, 0), ("Period", "ofWeeks") => Time::Period(0, 0, int(0)?.wrapping_mul(7)), ("Period", _) => Time::Period(0, 0, int(0)?),
        ("ZoneId", "of") => Time::Zone(Place::named(&a(0).str()?)?), ("ZoneId", _) => Time::Zone(Place::ahead(0)),
        ("ZoneOffset", "of") => { let p = Place::named(&a(0).str()?)?; if !p.plain { return thrown("DateTimeException", format!("Invalid ID for ZoneOffset, invalid format: {}", a(0))) } Time::Zone(p) } ("ZoneOffset", _) => { let s = match name { "ofHours" => int(0)? * 3600, "ofHoursMinutes" => int(0)? * 3600 + int(1)? * 60, _ => int(0)? }; if s.abs() > 64_800 { return thrown("DateTimeException", "Zone offset not in valid range: -18:00 to +18:00") } Time::Zone(Place::ahead(s.into())) }
        ("DayOfWeek", "of") => Time::Day(first(&DAYS, long(0)?, "DayOfWeek")?), ("Month", "of") => Time::Month(first(&MONTHS, long(0)?, "MonthOfYear")?), ("DayOfWeek", "from") => Time::Day(known(a(0), "java.time.temporal.TemporalAccessor")?.field("DAY_OF_WEEK")? as u32), ("Month", "from") => Time::Month(known(a(0), "java.time.temporal.TemporalAccessor")?.field("MONTH_OF_YEAR")? as u32),
        (_, "valueOf") => { let n = a(0).str()?; return constant(class, &n).ok_or(()).or_else(|()| argument(format!("No enum constant {}.{n}", super::full_name(class)))) }
        ("DayOfWeek", _) => return Ok(List::array(super::Ty::Def, (1..8).map(|d| V::time(Time::Day(d))).collect())), ("Month", _) => return Ok(List::array(super::Ty::Def, (1..13).map(|d| V::time(Time::Month(d))).collect())), ("ChronoUnit", _) => return Ok(List::array(super::Ty::Def, (0..14).map(|d| V::time(Time::Unit(d))).collect())),
        ("DateTimeFormatter", _) => { let short = args.get(1).map_or(Ok(false), short_names)?; pattern(&a(0).str()?, short)? }
        ("Locale", "forLanguageTag") => Time::Locale(a(0).str()?.replace('-', "_")), ("Locale", _) => Time::Locale("en".into()),
        ("TemporalAdjusters", _) => { let (n, d) = match args.len() { 0 => (0, 1), 1 => (0, day(a(0))?), _ => (int(0)?, day(a(1))?) }; Time::Turn(STATIC[14].1.iter().find(|x| x.0 == name).map_or("", |x| x.0), n, d) }
        _ => return argument(format!("static method [{class}, {name}/{}] not found", args.len())),
    }))
}
fn shape_read(shape: &Shape, s: &str) -> Run<Read> { shape.read(s).map_or_else(|| unreadable(s), Ok) }
/// Names of days and months are only known in English, and in no language at all, where they're all short.
fn short_names(l: &V) -> Run<bool> { match known(l, "java.util.Locale")? { Time::Locale(l) if l.is_empty() || l == "en" || l == "en_US" => Ok(l.is_empty()), Time::Locale(l) => unsupported(format!("dates in the language [{l}]")), _ => l.wrong("java.util.Locale") } }
fn between(a: NaiveDate, b: NaiveDate) -> Time {
    let whole = |t: NaiveDate| i64::from(t.year()) * 12 + i64::from(t.month0());
    let (mut n, mut days) = (whole(b) - whole(a), i64::from(b.day()) - i64::from(a.day()));
    if n > 0 && days < 0 { n -= 1; days = (b - (a.checked_add_months(Months::new(n as u32)).unwrap_or(a))).num_days() } else if n < 0 && days > 0 { n += 1; days -= i64::from(length(b.year(), b.month())) }
    Time::Period((n / 12) as i32, (n % 12) as i32, days as i32)
}
/// `P1DT2H3.5S`, as seconds and nanoseconds.
fn length_of(s: &str) -> Option<(i128, i128)> {
    let up = s.to_uppercase();
    let (sign, mut rest) = match up.strip_prefix('-') { Some(r) => (-1, r), None => (1, up.strip_prefix('+').unwrap_or(&up)) };
    rest = rest.strip_prefix('P')?;
    let (mut seconds, mut nanos, mut timed, mut any) = (0i128, 0i128, false, false);
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix('T') { if timed || r.is_empty() { return None } timed = true; rest = r; continue }
        let end = rest.find(|c: char| c.is_ascii_alphabetic())?;
        let (n, unit) = (&rest[..end], &rest[end..end + 1]);
        let each = match (unit, timed) { ("D", false) => DAY, ("H", true) => 3600, ("M", true) => 60, ("S", true) => 1, _ => return None };
        let (w, f) = n.split_once('.').map_or((n, None), |(w, f)| (w, Some(f)));
        if f.is_some() && unit != "S" { return None }
        seconds += w.parse::<i128>().ok()? * i128::from(each);
        if let Some(f) = f { let n: i128 = format!("{f:0<9}").get(..9)?.parse().ok()?; nanos += if w.starts_with('-') { -n } else { n } }
        any = true;
        rest = &rest[end + 1..];
    }
    any.then_some((sign * seconds, sign * nanos))
}
fn period_of(s: &str) -> Option<Time> {
    let up = s.to_uppercase();
    let (sign, rest) = match up.strip_prefix('-') { Some(r) => (-1, r), None => (1, up.strip_prefix('+').unwrap_or(&up)) };
    let mut rest = rest.strip_prefix('P').filter(|r| !r.is_empty())?;
    let mut p = [0i32; 3];
    while !rest.is_empty() { let end = rest.find(|c: char| c.is_ascii_alphabetic())?; let n = sign * rest[..end].parse::<i32>().ok()?; match &rest[end..end + 1] { "Y" => p[0] += n, "M" => p[1] += n, "W" => p[2] += 7 * n, "D" => p[2] += n, _ => return None } rest = &rest[end + 1..] }
    Some(Time::Period(p[0], p[1], p[2]))
}

pub fn method(m: &Machine, on: &V, t: &Time, name: &str, args: &[V]) -> Run<Option<V>> {
    let a = |i: usize| &args[i];
    let int = |n: i64| V::Int(n as i32);
    let ok = |t: Time| Ok(Some(V::time(t)));
    // What all enums have.
    if let Time::Day(_) | Time::Month(_) | Time::Unit(_) | Time::Field(_) | Time::Style(_) = t {
        match (name, args.len()) { ("name", 0) => return Ok(Some(V::text(match t { Time::Unit(u) => UNITS[*u].0.into(), Time::Field(f) => (*f).to_string(), t => t.text() }))), ("ordinal", 0) => return Ok(Some(int(match t { Time::Day(n) | Time::Month(n) => i64::from(*n) - 1, Time::Unit(u) => *u as i64, _ => return Ok(None) }))), _ => {} }
    }
    if let ("compareTo", 1) = (name, args.len()) { let o = known(a(0), t.class())?; return match t.compare(o) { Some(o) => Ok(Some(V::Int(match (o, t) { (Ordering::Equal, _) => 0, (_, Time::Day(_) | Time::Month(_) | Time::Unit(_)) => { let n = |t: &Time| match t { Time::Day(n) | Time::Month(n) => *n as i32, Time::Unit(n) => *n as i32, _ => 0 }; n(t) - n(o_of(a(0))?) } (Ordering::Less, _) => -1, _ => 1 }))), None => a(0).wrong(t.class()) } }
    if let ("getDisplayName", 2, Time::Day(_) | Time::Month(_)) = (name, args.len(), t) {
        let short = short_names(a(1))?;
        let (full, Time::Style(s)) = (t.text(), known(a(0), "java.time.format.TextStyle")?) else { return a(0).wrong("java.time.format.TextStyle") };
        return Ok(Some(V::text(if let (Time::Month(n), true, true) = (t, short, s.starts_with("NARROW")) { n.to_string() } else if s.starts_with("FULL") && !short { capital(&full, 99) } else if !s.starts_with("NARROW") { capital(&full, 3) } else { full[..1].into() })))
    }
    match t {
        Time::Day(d) => return Ok(Some(match (name, args.len()) { ("getValue", 0) => V::Int(*d as i32), ("plus" | "minus", 1) => { let n = a(0).long()? % 7 * if name == "plus" { 1 } else { -1 }; V::time(Time::Day(((i64::from(*d) - 1 + n).rem_euclid(7) + 1) as u32)) } ("get", 1) => int(t.field(field(a(0))?)?), _ => return Ok(None) })),
        Time::Month(d) => return Ok(Some(match (name, args.len()) { ("getValue", 0) => V::Int(*d as i32), ("plus" | "minus", 1) => { let n = a(0).long()? % 12 * if name == "plus" { 1 } else { -1 }; V::time(Time::Month(((i64::from(*d) - 1 + n).rem_euclid(12) + 1) as u32)) } ("length", 1) => V::Int(length(if a(0).bool()? { 2000 } else { 2001 }, *d) as i32), ("maxLength", 0) => V::Int(length(2000, *d) as i32), ("minLength", 0) => V::Int(length(2001, *d) as i32), ("firstMonthOfQuarter", 0) => V::time(Time::Month((d - 1) / 3 * 3 + 1)), ("get", 1) => int(t.field(field(a(0))?)?), _ => return Ok(None) })),
        Time::Unit(u) => return Ok(Some(match (name, args.len()) { ("between", 2) => V::Long(known(a(0), "java.time.temporal.Temporal")?.until(known(a(1), "java.time.temporal.Temporal")?, *u)?), ("getDuration", 0) if UNITS[*u].3 == 0 => V::time(Time::Duration(UNITS[*u].2 / NANOS, (UNITS[*u].2 % NANOS) as u32)), ("isDateBased", 0) => V::Bool(UNITS[*u].3 > 0 || UNITS[*u].2 >= DAY * NANOS), ("isTimeBased", 0) => V::Bool(UNITS[*u].3 == 0 && UNITS[*u].2 < DAY * NANOS), _ => return Ok(None) })),
        Time::Zone(z) => return Ok(Some(match (name, args.len()) { ("getId", 0) => V::text(&*z.name), ("getTotalSeconds", 0) if z.plain => int(z.seconds(EPOCH)), ("normalized", 0) => V::time(Time::Zone(z.clone())), _ => return Ok(None) })),
        Time::Locale(l) => return Ok(Some(match (name, args.len()) { ("toLanguageTag", 0) => V::text(if l.is_empty() { "und".into() } else { l.replace('_', "-") }), ("getLanguage", 0) => V::text(l.split('_').next().unwrap_or("")), ("getCountry", 0) => V::text(l.split('_').nth(1).unwrap_or("")), _ => return Ok(None) })),
        Time::Field(_) | Time::Style(_) => return Ok(None),
        Time::Turn(..) => return Ok(match (name, args.len()) { ("adjustInto", 1) => call(m, a(0), "with", vec![on.clone()]).map(Some)?, _ => None }),
        Time::Shape(s, p) => return Ok(Some(match (name, args.len()) { ("format", 1) => V::text(s.show(known(a(0), "java.time.temporal.TemporalAccessor")?, p.as_ref())?), ("withZone", 1) => V::time(Time::Shape(s.clone(), Some(place(a(0))?))), ("withLocale", 1) => { let short = short_names(a(0))?; match s { Shape::Pattern(_, text) => { let Time::Shape(shape, _) = pattern(text.as_str(), short)? else { return Ok(None) }; V::time(Time::Shape(shape, p.clone())) } _ => on.clone() } } ("parse", 1) => { let text = a(0).str()?; let Some(r) = s.read(&text) else { return unreadable(&text) }; match (r.date, r.time, r.offset) { (Some(d), Some(t), Some(s)) => V::time(Time::Zoned(Zoned { at: d.and_time(t) - TimeDelta::seconds(s), place: Place::ahead(s) })), (Some(d), Some(t), None) => V::time(Time::Clock(d.and_time(t))), (Some(d), None, _) => V::time(Time::Date(d)), (None, Some(t), _) => V::time(Time::Hour(t)), _ => return unreadable(&text) } } _ => return Ok(None) })),
        Time::Duration(s, n) => {
            let all = i128::from(*s) * i128::from(NANOS) + i128::from(*n);
            let of = |all: i128| -> Run<Option<V>> { ok(Time::Duration(i64::try_from(all.div_euclid(NANOS.into())).or_else(|_| thrown("ArithmeticException", "long overflow"))?, all.rem_euclid(NANOS.into()) as u32)) };
            let each = |u: &str| i128::from(match u { "Days" => DAY * NANOS, "Hours" => 3600 * NANOS, "Minutes" => 60 * NANOS, "Seconds" => NANOS, "Millis" => 1_000_000, _ => 1 });
            return Ok(Some(match (name, args.len()) {
                ("getSeconds" | "toSeconds", 0) => V::Long(*s), ("getNano", 0) => int(i64::from(*n)), ("isZero", 0) => V::Bool(all == 0), ("isNegative", 0) => V::Bool(all < 0), ("abs", 0) => return of(all.abs()), ("negated", 0) => return of(-all), ("multipliedBy", 1) => return of(all * i128::from(a(0).long()?)),
                ("dividedBy", 1) => { let by = a(0).long()?; if by == 0 { return thrown("ArithmeticException", "Cannot divide by zero") } return of(all / i128::from(by)) }
                ("toDays" | "toHours" | "toMinutes" | "toMillis" | "toNanos", 0) => V::Long(match &name[2..] { u @ ("Millis" | "Nanos") => (all / each(u)) as i64, u => s / (each(u) / i128::from(NANOS)) as i64 }),
                ("plus" | "minus", 1) => { let Time::Duration(s, n) = known(a(0), "java.time.Duration")? else { return a(0).wrong("java.time.Duration") }; let by = i128::from(*s) * i128::from(NANOS) + i128::from(*n); return of(if name == "plus" { all + by } else { all - by }) }
                ("plus" | "minus", 2) => { let by = i128::from(a(0).long()?) * i128::from(UNITS[unit(a(1))?].2); return of(if name == "plus" { all + by } else { all - by }) }
                (n, 1) if let Some(u) = n.strip_prefix("plus").or_else(|| n.strip_prefix("minus")) && ["Days", "Hours", "Minutes", "Seconds", "Millis", "Nanos"].contains(&u) => { let by = i128::from(a(0).long()?) * each(u); return of(if n.starts_with("plus") { all + by } else { all - by }) }
                ("withSeconds", 1) => V::time(Time::Duration(a(0).long()?, *n)), ("withNanos", 1) => V::time(Time::Duration(*s, a(0).int()? as u32)), _ => return Ok(None),
            }))
        }
        Time::Period(y, mo, d) => return Ok(Some(match (name, args.len()) {
            ("getYears", 0) => V::Int(*y), ("getMonths", 0) => V::Int(*mo), ("getDays", 0) => V::Int(*d), ("toTotalMonths", 0) => V::Long(i64::from(*y) * 12 + i64::from(*mo)), ("isZero", 0) => V::Bool((*y, *mo, *d) == (0, 0, 0)), ("isNegative", 0) => V::Bool(*y < 0 || *mo < 0 || *d < 0), ("negated", 0) => V::time(Time::Period(-y, -mo, -d)), ("normalized", 0) => { let n = i64::from(*y) * 12 + i64::from(*mo); V::time(Time::Period((n / 12) as i32, (n % 12) as i32, *d)) }
            ("multipliedBy", 1) => { let n = a(0).int()?; V::time(Time::Period(y * n, mo * n, d * n)) } ("plusDays" | "minusDays" | "plusMonths" | "minusMonths" | "plusYears" | "minusYears", 1) => { let n = a(0).int()? * if name.starts_with("plus") { 1 } else { -1 }; V::time(if name.ends_with("Days") { Time::Period(*y, *mo, d + n) } else if name.ends_with("Months") { Time::Period(*y, mo + n, *d) } else { Time::Period(y + n, *mo, *d) }) }
            ("withDays", 1) => V::time(Time::Period(*y, *mo, a(0).int()?)), ("withMonths", 1) => V::time(Time::Period(*y, a(0).int()?, *d)), ("withYears", 1) => V::time(Time::Period(a(0).int()?, *mo, *d)), _ => return Ok(None),
        })),
        _ => {}
    }

    // Dates and times.
    let ((day, clock_too), Some(l)) = (t.has(), t.local()) else { return Ok(None) };
    let zoned = if let Time::Zoned(z) = t { Some(z) } else { None };
    let moment = matches!(t, Time::Instant(_));
    if let Some(u) = name.strip_prefix("plus").or_else(|| name.strip_prefix("minus")) {
        let sign = if name.starts_with("plus") { 1 } else { -1 };
        match (u, args.len()) {
            ("", 1) => return ok(t.plus_all(a(0), sign)?), ("", 2) => return ok(t.plus(sign * a(0).long()?, unit(a(1))?)?),
            (u, 1) if ["Years", "Months", "Weeks", "Days", "Hours", "Minutes", "Seconds", "Millis", "Nanos"].contains(&u) => { let i = UNITS.iter().position(|x| x.1 == u).unwrap_or(0); return ok(t.plus(sign * a(0).long()?, i)?) }
            _ => {}
        }
    }
    if let (Some(f), 1) = (name.strip_prefix("with"), args.len()) && let Some(f) = match f { "DayOfMonth" => Some("DAY_OF_MONTH"), "DayOfYear" => Some("DAY_OF_YEAR"), "Month" => Some("MONTH_OF_YEAR"), "Year" => Some("YEAR"), "Hour" => Some("HOUR_OF_DAY"), "Minute" => Some("MINUTE_OF_HOUR"), "Second" => Some("SECOND_OF_MINUTE"), "Nano" => Some("NANO_OF_SECOND"), _ => None } { return ok(t.changed(f, a(0).long()?)?) }
    let of = |f: &str| t.field(f).map(int);
    Ok(Some(match (name, args.len()) {
        ("get", 1) => int(t.field(field(a(0))?)?), ("getLong", 1) => V::Long(t.field(field(a(0))?)?), ("isSupported", 1) => V::Bool(match known(a(0), "java.time.temporal.TemporalField")? { Time::Field(f) => t.field(f).is_ok(), Time::Unit(u) => t.plus(0, *u).is_ok(), _ => return a(0).wrong("java.time.temporal.TemporalField") }),
        ("format", 1) if !moment => { let Time::Shape(s, p) = known(a(0), "java.time.format.DateTimeFormatter")? else { return a(0).wrong("java.time.format.DateTimeFormatter") }; V::text(s.show(t, p.as_ref())?) }
        ("isAfter" | "isBefore" | "isEqual", 1) => {
            let o = known(a(0), "java.time.temporal.Temporal")?;
            let order = match (t, o) { (Time::Zoned(x), Time::Zoned(y)) => x.at.cmp(&y.at), (x, y) if x.class() == y.class() => x.local().cmp(&y.local()), _ => return a(0).wrong(t.class()) };
            V::Bool(order == match name { "isAfter" => Ordering::Greater, "isBefore" => Ordering::Less, _ => Ordering::Equal })
        }
        ("until", 2) => V::Long(t.until(known(a(0), "java.time.temporal.Temporal")?, unit(a(1))?)?), ("until", 1) if !clock_too => V::time(between(l.date(), plain(a(0))?)),
        ("truncatedTo", 1) if clock_too => V::time(t.truncated(unit(a(0))?)?), ("with", 2) => V::time(t.changed(field(a(0))?, a(1).long()?)?),
        ("with", 1) => V::time(match known(a(0), "java.time.temporal.TemporalAdjuster")? { Time::Date(d) => t.with(d.and_time(l.time())), Time::Hour(h) => t.with(l.date().and_time(*h)), Time::Clock(c) => t.with(*c), Time::Day(d) => t.changed("DAY_OF_WEEK", (*d).into())?, Time::Month(m) => t.changed("MONTH_OF_YEAR", (*m).into())?, Time::Turn(how, n, d) => t.with(turned(l.date(), how, *n, *d).and_time(l.time())), _ => return a(0).wrong("java.time.temporal.TemporalAdjuster") }),
        ("getEpochSecond", 0) if moment => V::Long(l.and_utc().timestamp()), ("getNano", 0) if clock_too => int(l.nanosecond().into()), ("toEpochMilli", 0) if moment || zoned.is_some() => V::Long(millis(zoned.map_or(l, |z| z.at))),
        ("atZone" | "atOffset", 1) if day && clock_too => { let p = place(a(0))?; V::time(Time::Zoned(if moment { Zoned { at: l, place: p } } else { Zoned::of(l, &p, None) })) }
        _ if moment => return Ok(None),
        ("getHour", 0) if clock_too => of("HOUR_OF_DAY")?, ("getMinute", 0) if clock_too => of("MINUTE_OF_HOUR")?, ("getSecond", 0) if clock_too => of("SECOND_OF_MINUTE")?, ("toNanoOfDay", 0) if !day => V::Long(t.field("NANO_OF_DAY")?), ("toSecondOfDay", 0) if !day => of("SECOND_OF_DAY")?, ("atDate", 1) if !day => V::time(Time::Clock(plain(a(0))?.and_time(l.time()))),
        _ if !day => return Ok(None),
        ("getYear", 0) => of("YEAR")?, ("getMonthValue", 0) => of("MONTH_OF_YEAR")?, ("getMonth", 0) => V::time(Time::Month(l.month())), ("getDayOfMonth", 0) => of("DAY_OF_MONTH")?, ("getDayOfYear", 0) => of("DAY_OF_YEAR")?, ("getDayOfWeek", 0) => V::time(Time::Day(l.weekday().number_from_monday())),
        ("toLocalDate", 0) if clock_too => V::time(Time::Date(l.date())), ("toLocalTime", 0) if clock_too => V::time(Time::Hour(l.time())), ("toEpochSecond", 1) if zoned.is_none() && clock_too => V::Long(l.and_utc().timestamp() - place(a(0))?.seconds(EPOCH)), ("toInstant", 1) if zoned.is_none() && clock_too => V::time(Time::Instant(l - TimeDelta::seconds(place(a(0))?.seconds(EPOCH)))),
        ("toEpochDay", 0) if !clock_too => V::Long(t.field("EPOCH_DAY")?), ("lengthOfMonth", 0) if !clock_too => V::Int(length(l.year(), l.month()) as i32), ("lengthOfYear", 0) if !clock_too => V::Int(if leap(l.year()) { 366 } else { 365 }), ("isLeapYear", 0) if !clock_too => V::Bool(leap(l.year())), ("atStartOfDay", 0) if !clock_too => V::time(Time::Clock(l)), ("atStartOfDay", 1) if !clock_too => V::time(Time::Zoned(Zoned::of(l, &place(a(0))?, None))), ("atTime", 1) if !clock_too => V::time(Time::Clock(l.date().and_time(clock(a(0))?))), ("atTime", 2..=4) if !clock_too => { let t = fixed("LocalTime", "of", args.to_vec())?; V::time(Time::Clock(l.date().and_time(clock(&t)?))) }
        _ => {
            let Some(z) = zoned else { return Ok(None) };
            match (name, args.len()) {
                ("toInstant", 0) => V::time(Time::Instant(z.at)), ("toEpochSecond", 0) => V::Long(z.at.and_utc().timestamp()), ("getMillis", 0) => V::Long(millis(z.at)), ("toLocalDateTime", 0) => V::time(Time::Clock(l)), ("getZone", 0) => V::time(Time::Zone(z.place.clone())), ("getOffset", 0) => V::time(Time::Zone(Place::ahead(z.place.seconds(z.at)))),
                ("withZoneSameInstant", 1) => V::time(Time::Zoned(Zoned { at: z.at, place: place(a(0))? })), ("withZoneSameLocal", 1) => V::time(Time::Zoned(Zoned::of(l, &place(a(0))?, Some(z.place.seconds(z.at))))), ("withFixedOffsetZone", 0) => V::time(Time::Zoned(Zoned { at: z.at, place: Place::ahead(z.place.seconds(z.at)) })),
                ("getDayOfWeekEnum", 0) => V::time(Time::Day(l.weekday().number_from_monday())), ("getHourOfDay", 0) => of("HOUR_OF_DAY")?, ("getMillisOfDay", 0) => of("MILLI_OF_DAY")?, ("getMillisOfSecond", 0) => of("MILLI_OF_SECOND")?, ("getMinuteOfDay", 0) => of("MINUTE_OF_DAY")?, ("getMinuteOfHour", 0) => of("MINUTE_OF_HOUR")?, ("getMonthOfYear", 0) => of("MONTH_OF_YEAR")?, ("getSecondOfDay", 0) => of("SECOND_OF_DAY")?, ("getSecondOfMinute", 0) => of("SECOND_OF_MINUTE")?,
                ("getWeekOfWeekyear", 0) => of("WEEK_OF_WEEK_BASED_YEAR")?, ("getWeekyear", 0) => of("WEEK_BASED_YEAR")?, ("getYearOfEra", 0) => V::Int(l.year_ce().1 as i32), ("getYearOfCentury", 0) => V::Int(l.year_ce().1 as i32 % 100), ("getCenturyOfEra", 0) => V::Int(l.year_ce().1 as i32 / 100), ("getEra", 0) => V::Int(i32::from(l.year() > 0)),
                ("toString", 1) => { let p = pattern(&a(0).str()?, false)?; let Time::Shape(s, _) = &p else { return Ok(None) }; V::text(s.show(t, None)?) } ("toString", 2) => { let p = pattern(&a(0).str()?, short_names(a(1))?)?; let Time::Shape(s, _) = &p else { return Ok(None) }; V::text(s.show(t, None)?) }
                _ => return Ok(None),
            }
        }
    }))
}
fn o_of(v: &V) -> Run<&Time> { known(v, "java.lang.Comparable") }
fn turned(d: NaiveDate, how: &str, n: i32, week: u32) -> NaiveDate {
    let start = d.with_day(1).unwrap_or(d);
    let end = d.with_day(length(d.year(), d.month())).unwrap_or(d);
    let year = NaiveDate::from_ymd_opt(d.year(), 1, 1).unwrap_or(d);
    let by = |d: NaiveDate, n: i64| d + TimeDelta::days(n);
    let to = |d: NaiveDate| i64::from(week) - i64::from(d.weekday().number_from_monday());
    match how {
        "firstDayOfMonth" => start, "lastDayOfMonth" => end, "firstDayOfNextMonth" => by(end, 1), "firstDayOfYear" => year, "lastDayOfYear" => NaiveDate::from_ymd_opt(d.year(), 12, 31).unwrap_or(d), "firstDayOfNextYear" => NaiveDate::from_ymd_opt(d.year() + 1, 1, 1).unwrap_or(d),
        "next" => by(d, (to(d) + 6).rem_euclid(7) + 1), "nextOrSame" => by(d, to(d).rem_euclid(7)), "previous" => by(d, -((6 - to(d)).rem_euclid(7) + 1)), "previousOrSame" => by(d, -(-to(d)).rem_euclid(7)),
        "firstInMonth" => by(start, to(start).rem_euclid(7)), "lastInMonth" => by(end, -(-to(end)).rem_euclid(7)),
        _ => if n >= 0 { by(start, to(start).rem_euclid(7) + 7 * (i64::from(n) - 1)) } else { by(end, -(-to(end)).rem_euclid(7) + 7 * (i64::from(n) + 1)) },
    }
}
