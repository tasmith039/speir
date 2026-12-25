//! Dates are kept as epoch milliseconds (UTC). Parses ISO 8601 with any number of leading parts, epoch
//! numbers, and date math (`now-7d/d`, `2024-01-01||+1M`).
use crate::error::{EsError, Res};
use crate::zones::Zone;
use chrono::{DateTime, Datelike, Days, Months, NaiveDate, TimeZone, Timelike, Utc};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Unit { Year, Quarter, Month, Week, Day, Hour, Minute, Second, Milli }

const DAY: i64 = 86_400_000;

impl Unit {
    /// The start of the period. Runs for every record of a report, so the usual ones are done with plain arithmetic.
    pub fn floor(self, ms: i64) -> i64 {
        match self {
            Unit::Milli => ms,
            Unit::Second => ms.div_euclid(1000) * 1000,
            Unit::Minute => ms.div_euclid(60_000) * 60_000,
            Unit::Hour => ms.div_euclid(3_600_000) * 3_600_000,
            Unit::Day => ms.div_euclid(DAY) * DAY,
            _ if ms.abs_diff(0) > 3_000_000 * DAY as u64 => self.floor_far(ms),
            // 1 January 1970 was a Thursday.
            Unit::Week => ((ms.div_euclid(DAY) + 3).div_euclid(7) * 7 - 3) * DAY,
            Unit::Month | Unit::Quarter | Unit::Year => {
                // Years that run from March to February have the leap day last: howardhinnant.github.io/date_algorithms.html
                let day = ms.div_euclid(DAY) + 719_468;
                let (era, d) = (day.div_euclid(146_097), day.rem_euclid(146_097));
                let y = (d - d / 1460 + d / 36_524 - d / 146_096) / 365;
                let (year, month) = (era * 400 + y, (5 * (d - (365 * y + y / 4 - y / 100)) + 2) / 153);
                let first = |year: i64, month: i64| (365 * year + year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400) + (153 * month + 2) / 5 - 719_468) * DAY;
                match self {
                    Unit::Month => first(year, month),
                    // Counted from March, quarters start in months 1, 4, 7 and, for January, 10.
                    Unit::Quarter if (1..10).contains(&month) => first(year, (month - 1) / 3 * 3 + 1),
                    _ => first(if month < 10 { year - 1 } else { year }, 10),
                }
            }
        }
    }
    /// The same, for any date and slower.
    fn floor_far(self, ms: i64) -> i64 {
        let Some(d) = Utc.timestamp_millis_opt(ms).single() else { return ms };
        let day = |date: NaiveDate| date.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp_millis();
        let ymd = |y, m| NaiveDate::from_ymd_opt(y, m, 1).unwrap();
        match self {
            Unit::Year => day(ymd(d.year(), 1)),
            Unit::Quarter => day(ymd(d.year(), (d.month0() / 3) * 3 + 1)),
            Unit::Month => day(ymd(d.year(), d.month())),
            Unit::Week => day(d.date_naive() - Days::new(d.weekday().num_days_from_monday() as u64)),
            _ => ms,
        }
    }
    pub fn add(self, ms: i64, n: i64) -> Option<i64> {
        let months = |m: i64| {
            let d = Utc.timestamp_millis_opt(ms).single()?;
            let by = Months::new(u32::try_from(m.unsigned_abs()).ok()?);
            if m >= 0 { d.checked_add_months(by) } else { d.checked_sub_months(by) }.map(|d| d.timestamp_millis())
        };
        let fixed = |unit: i64| ms.checked_add(n.checked_mul(unit)?);
        match self {
            Unit::Year => months(n.checked_mul(12)?),
            Unit::Quarter => months(n.checked_mul(3)?),
            Unit::Month => months(n),
            Unit::Week => fixed(7 * 86_400_000),
            Unit::Day => fixed(86_400_000),
            Unit::Hour => fixed(3_600_000),
            Unit::Minute => fixed(60_000),
            Unit::Second => fixed(1000),
            Unit::Milli => fixed(1),
        }
    }
    fn math(c: char) -> Option<Unit> {
        Some(match c { 'y' => Unit::Year, 'M' => Unit::Month, 'w' => Unit::Week, 'd' => Unit::Day, 'h' | 'H' => Unit::Hour, 'm' => Unit::Minute, 's' => Unit::Second, _ => return None })
    }
}

/// A parsed date: milliseconds, the nanoseconds within the millisecond, the unit it was given to, and whether it says
/// which time zone it's in. Without one, it's read as UTC.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moment { pub ms: i64, pub nanos: u32, pub unit: Unit, pub zoned: bool }
impl Moment {
    /// Nanoseconds since 1970, which is what a `date_nanos` field holds. It ends in 2262.
    pub fn epoch_nanos(self) -> Option<i64> { self.ms.checked_mul(1_000_000)?.checked_add(self.nanos as i64).filter(|n| *n >= 0) }
    fn of_nanos(ms: i64, nanos: u32) -> Self { Moment { ms, nanos, unit: Unit::Milli, zoned: true } }
}

fn digits(s: &str) -> bool { !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) }
/// Up to nine digits after the point, as milliseconds and nanoseconds within them.
fn fraction(f: &str) -> Option<(u32, u32)> {
    if !digits(f) || f.len() > 9 { return None }
    let n: u32 = format!("{f:0<9}").parse().ok()?;
    Some((n / 1_000_000, n % 1_000_000))
}
/// `Z`, `+02`, `+0200` or `+02:00`, in minutes.
fn zone(z: &str) -> Option<i64> {
    if z.is_empty() || z == "Z" { return Some(0) }
    let digits: String = z.get(1..)?.chars().filter(|c| *c != ':').collect();
    if !z.starts_with(['+', '-']) || !(digits.len() == 2 || digits.len() == 4) || !digits.bytes().all(|b| b.is_ascii_digit()) { return None }
    let m = digits[..2].parse::<i64>().ok()? * 60 + digits.get(2..4).map_or(Some(0), |m| m.parse().ok())?;
    Some(if z.starts_with('-') { -m } else { m })
}

/// ISO 8601 with optional trailing parts.
pub fn parse_iso(s: &str) -> Option<Moment> {
    let (date, time) = match s.split_once('T') { Some((d, t)) => (d, Some(t)), None => (s, None) };
    let mut parts = date.split('-');
    let num = |p: Option<&str>, len: usize| match p {
        None => Some(None),
        Some(p) if p.len() == len && digits(p) => p.parse::<u32>().ok().map(Some),
        _ => None,
    };
    let year = num(parts.next(), 4)??;
    let (month, day) = (num(parts.next(), 2)?, num(parts.next(), 2)?);
    if parts.next().is_some() { return None }
    let d = NaiveDate::from_ymd_opt(year as i32, month.unwrap_or(1), day.unwrap_or(1))?;
    let Some(time) = time.filter(|t| !t.is_empty()) else {
        let unit = if day.is_some() { Unit::Day } else if month.is_some() { Unit::Month } else { Unit::Year };
        return Some(Moment { ms: d.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis(), nanos: 0, unit, zoned: false });
    };
    day?;
    let (clock, offset) = time.split_at(time.find(['Z', '+', '-']).unwrap_or(time.len()));
    let (offset, zoned) = (zone(offset)?, !offset.is_empty());
    let (hms, frac) = match clock.split_once(['.', ',']) { Some((a, f)) => (a, Some(f)), None => (clock, None) };
    let mut c = hms.split(':');
    let (h, m, sec) = (num(c.next(), 2)??, num(c.next(), 2)?, num(c.next(), 2)?);
    if c.next().is_some() || (frac.is_some() && sec.is_none()) { return None }
    let (millis, nanos) = frac.map_or(Some((0, 0)), fraction)?;
    let t = d.and_hms_milli_opt(h, m.unwrap_or(0), sec.unwrap_or(0), millis)?;
    let unit = if frac.is_some() { Unit::Milli } else if sec.is_some() { Unit::Second } else if m.is_some() { Unit::Minute } else { Unit::Hour };
    Some(Moment { ms: t.and_utc().timestamp_millis() - offset * 60_000, nanos, unit, zoned })
}

/// The formats a `date` field accepts (its `format`, split on `||`).
#[derive(Clone, Debug, PartialEq)]
pub enum Format { Iso(Shown), EpochMillis, EpochSecond, Pattern(Vec<Piece>) }
/// How an ISO date is written: in full, with as many digits as it has, or with a pattern.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shown { Full, Nanos, As(&'static str) }
/// A letter of a Java date pattern and how often it's repeated, or text that stands for itself.
#[derive(Clone, Debug, PartialEq)]
pub enum Piece { Part(char, usize), Text(String) }

pub fn default_formats() -> Vec<Format> { vec![Format::Iso(Shown::Full), Format::EpochMillis] }
pub fn nanos_formats() -> Vec<Format> { vec![Format::Iso(Shown::Nanos), Format::EpochMillis] }

/// Elasticsearch's names for patterns that aren't read as ISO 8601 with optional parts.
const NAMED: [(&str, &str); 22] = [
    ("basic_date", "yyyyMMdd"), ("basic_date_time", "yyyyMMdd'T'HHmmss.SSSX"), ("basic_date_time_no_millis", "yyyyMMdd'T'HHmmssX"), ("basic_ordinal_date", "yyyyDDD"), ("basic_time", "HHmmss.SSSX"), ("basic_time_no_millis", "HHmmssX"),
    ("date_hour", "yyyy-MM-dd'T'HH"), ("date_hour_minute", "yyyy-MM-dd'T'HH:mm"), ("date_hour_minute_second", "yyyy-MM-dd'T'HH:mm:ss"), ("date_hour_minute_second_millis", "yyyy-MM-dd'T'HH:mm:ss.SSS"), ("date_hour_minute_second_fraction", "yyyy-MM-dd'T'HH:mm:ss.SSS"),
    ("date_time_no_millis", "yyyy-MM-dd'T'HH:mm:ssXXX"), ("hour", "HH"), ("hour_minute", "HH:mm"), ("hour_minute_second", "HH:mm:ss"), ("hour_minute_second_millis", "HH:mm:ss.SSS"), ("hour_minute_second_fraction", "HH:mm:ss.SSS"),
    ("ordinal_date", "yyyy-DDD"), ("year", "yyyy"), ("year_month", "yyyy-MM"), ("year_month_day", "yyyy-MM-dd"), ("time", "HH:mm:ss.SSSXXX"),
];

pub fn parse_formats(spec: Option<&str>) -> Res<Vec<Format>> {
    let Some(spec) = spec else { return Ok(default_formats()) };
    spec.split("||").map(|f| Ok(match f {
        "strict_date_optional_time" | "date_optional_time" | "iso8601" => Format::Iso(Shown::Full),
        "strict_date_optional_time_nanos" => Format::Iso(Shown::Nanos),
        "strict_date_time" | "date_time" => Format::Iso(Shown::As("yyyy-MM-dd'T'HH:mm:ss.SSSXXX")),
        "strict_date" | "date" | "yyyy-MM-dd" => Format::Iso(Shown::As("yyyy-MM-dd")),
        "epoch_millis" => Format::EpochMillis,
        "epoch_second" => Format::EpochSecond,
        _ => Format::Pattern(pieces(NAMED.iter().find(|(n, _)| *n == f.strip_prefix("strict_").unwrap_or(f)).map_or(f, |(_, p)| p), f)?),
    })).collect()
}

fn pieces(pattern: &str, name: &str) -> Res<Vec<Piece>> {
    let bad = |why: &str| EsError::bad(format!("Invalid format: [{name}]: {why}"));
    let (mut out, mut it): (Vec<Piece>, _) = (vec![], pattern.chars().peekable());
    let literal = |c: char, out: &mut Vec<Piece>| if let Some(Piece::Text(t)) = out.last_mut() { t.push(c) } else { out.push(Piece::Text(c.into())) };
    while let Some(c) = it.next() {
        match c {
            '\'' if it.next_if_eq(&'\'').is_some() => literal('\'', &mut out),
            '\'' => loop { match it.next() { Some('\'') if it.next_if_eq(&'\'').is_none() => break, Some(c) => literal(c, &mut out), None => return Err(bad("Pattern ends with an incomplete string literal")) } },
            'a'..='z' | 'A'..='Z' => {
                let mut n = 1;
                while it.next_if_eq(&c).is_some() { n += 1 }
                let known = match c { 'y' | 'u' => n <= 4, 'M' | 'L' | 'E' => n <= 4, 'd' | 'H' | 'h' | 'k' | 'K' | 'm' | 's' => n <= 2, 'D' => n <= 3, 'S' => n <= 9, 'a' => n == 1, 'X' | 'x' | 'Z' => n <= 3 || n == 5, _ => false };
                if !known { return Err(if c.is_ascii_alphabetic() && "GQqwWeFBnNAVvzOpYcg".contains(c) { EsError::unsupported(format!("[{}] in date format [{name}]", c.to_string().repeat(n))) } else { bad(&format!("Unknown pattern letter: {c}")) }) }
                out.push(Piece::Part(c, n));
            }
            '[' | ']' | '{' | '}' | '#' => return Err(EsError::unsupported(format!("[{c}] in date format [{name}]"))),
            c => literal(c, &mut out),
        }
    }
    Ok(out)
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

fn parse_pattern(mut s: &str, pattern: &[Piece]) -> Option<Moment> {
    let (mut year, mut month, mut day, mut of_year) = (1970, None, None, None);
    let (mut hour, mut noon, mut minute, mut second, mut frac, mut offset) = (None, None, None, None, None, None);
    for (i, p) in pattern.iter().enumerate() {
        match p {
            Piece::Text(t) => s = s.strip_prefix(t.as_str())?,
            Piece::Part(c, n) => {
                let name = |names: &[&str], full: bool| names.iter().enumerate().find_map(|(i, m)| { let m = if full { m } else { &m[..3] }; Some((i as u32, s.strip_prefix(m)?)) });
                // One letter takes as many digits as there are, more letters exactly that many.
                let number = |least: usize| { let have = s.bytes().take_while(u8::is_ascii_digit).count(); let next_too = matches!(pattern.get(i + 1), Some(Piece::Part(..))); let len = if *n == 1 && !next_too { have } else { *n }; (have >= len && len >= least).then(|| Some((s[..len].parse::<u32>().ok()?, &s[len..]))).flatten() };
                match (c, n) {
                    ('E', _) => s = name(&DAYS, *n == 4)?.1,
                    ('M' | 'L', 3..) => { let (m, rest) = name(&MONTHS, *n == 4)?; (month, s) = (Some(m + 1), rest) }
                    ('a', _) => { noon = Some(if s.get(..2)? == "PM" { 12 } else if s.get(..2)? == "AM" { 0 } else { return None }); s = &s[2..] }
                    ('X' | 'x' | 'Z', _) => {
                        let len = if s.starts_with('Z') && (*c == 'X' || *n == 5) { 1 } else { 1 + s.get(1..)?.bytes().take_while(|b| b.is_ascii_digit() || *b == b':').count() };
                        (offset, s) = (Some(zone(s.get(..len)?).filter(|_| len > 0)?), &s[len..]);
                    }
                    ('S', n) => { let part = s.get(..*n).filter(|p| digits(p))?; (frac, s) = (Some(fraction(part)?), &s[*n..]) }
                    _ => {
                        let (v, rest) = number(1)?;
                        s = rest;
                        match c { 'y' | 'u' => year = if *n == 2 { 2000 + v as i32 } else { v as i32 }, 'M' | 'L' => month = Some(v), 'd' => day = Some(v), 'D' => of_year = Some(v), 'H' | 'k' => hour = Some(if *c == 'k' { v % 24 } else { v }), 'h' | 'K' => hour = Some(v % 12), 'm' => minute = Some(v), _ => second = Some(v) }
                    }
                }
            }
        }
    }
    if !s.is_empty() { return None }
    let date = match of_year { Some(d) => NaiveDate::from_yo_opt(year, d)?, None => NaiveDate::from_ymd_opt(year, month.unwrap_or(1), day.unwrap_or(1))? };
    let (millis, nanos) = frac.unwrap_or((0, 0));
    let t = date.and_hms_milli_opt(hour.unwrap_or(0) + noon.unwrap_or(0), minute.unwrap_or(0), second.unwrap_or(0), millis)?;
    let unit = if frac.is_some() { Unit::Milli } else if second.is_some() { Unit::Second } else if minute.is_some() { Unit::Minute } else if hour.is_some() { Unit::Hour } else { Unit::Day };
    Some(Moment { ms: t.and_utc().timestamp_millis() - offset.unwrap_or(0) * 60_000, nanos, unit, zoned: offset.is_some() })
}

/// "1704164645123" or "1704164645123.456789", with this many digits in a whole unit of a second.
fn parse_epoch(s: &str, unit: i64) -> Option<Moment> {
    let (whole, part) = s.split_once('.').unwrap_or((s, ""));
    let n: i64 = whole.parse().ok()?;
    if part.is_empty() { return if s.contains('.') { None } else { Some(Moment { ms: n.checked_mul(unit)?, nanos: 0, unit: if unit == 1 { Unit::Milli } else { Unit::Second }, zoned: true }) } }
    if n < 0 || !digits(part) { return None }
    let (ms, nanos) = if unit == 1 { (0, format!("{part:0<6}").get(..6)?.parse().ok()?) } else { fraction(part)? };
    Some(Moment { ms: n.checked_mul(unit)?.checked_add(ms as i64)?, nanos, unit: Unit::Milli, zoned: true })
}

pub fn parse(s: &str, formats: &[Format]) -> Option<Moment> {
    formats.iter().find_map(|f| match f {
        Format::Iso(_) => parse_iso(s),
        Format::EpochMillis => parse_epoch(s, 1),
        Format::EpochSecond => parse_epoch(s, 1000),
        Format::Pattern(p) => parse_pattern(s, p),
    })
}

/// A date in a query, with date math. `round_up` picks the last instant of a partly given date, which is
/// what `gt` and `lte` mean by "2024-01-01". A year or month alone means its first day, as in Elasticsearch:
/// `lte: "2024"` ends on 1 January. Use `"2024||/y"` for the whole year.
pub fn parse_math(s: &str, formats: &[Format], now: i64, round_up: bool) -> Res<Moment> { parse_math_in(s, formats, now, round_up, None) }
/// The same where dates without a time zone are those of a place, and days start when they do there.
pub fn parse_math_in(s: &str, formats: &[Format], now: i64, round_up: bool, zone: Option<&Zone>) -> Res<Moment> {
    let bad = || EsError::parse(format!("failed to parse date field [{s}]"));
    let (local, utc) = (|ms: i64| zone.map_or(ms, |z| z.local(ms)), |ms: i64| zone.map_or(ms, |z| z.utc(ms)));
    // From the time on the clock to the moment it's that time, or the last one of the period that starts then.
    let end = |start: i64, unit: Unit| if round_up { unit.add(start, 1).map(|e| Moment::of_nanos(utc(e) - 1, 999_999)).unwrap_or(Moment::of_nanos(utc(start), 0)) } else { Moment::of_nanos(utc(start), 0) };
    let (mut t, math) = if let Some(rest) = s.strip_prefix("now") { (Moment::of_nanos(now, 0), rest) } else {
        let (base, math) = s.split_once("||").unwrap_or((s, ""));
        let start = parse(base, formats).ok_or_else(bad)?;
        let unit = if matches!(start.unit, Unit::Year | Unit::Month) { Unit::Day } else { start.unit };
        let clock = if start.zoned { local(start.ms) } else { start.ms };
        (if math.is_empty() && unit != Unit::Milli { end(clock, unit) } else if start.zoned { start } else { Moment { ms: utc(start.ms), ..start } }, math)
    };
    let mut it = math.chars().peekable();
    while let Some(op) = it.next() {
        let mut n = String::new();
        while let Some(c) = it.next_if(char::is_ascii_digit) { n.push(c) }
        let unit = it.next().and_then(Unit::math).ok_or_else(bad)?;
        t = match (op, n.is_empty()) {
            ('/', true) => end(unit.floor(local(t.ms)), unit),
            ('+' | '-', _) => {
                let n: i64 = if n.is_empty() { 1 } else { n.parse().map_err(|_| bad())? };
                let n = if op == '-' { -n } else { n };
                // An hour is always as long, a day isn't.
                Moment { ms: if matches!(unit, Unit::Hour | Unit::Minute | Unit::Second) { unit.add(t.ms, n) } else { unit.add(local(t.ms), n).map(utc) }.ok_or_else(bad)?, ..t }
            }
            _ => return Err(bad()),
        };
    }
    Ok(t)
}

/// The way a field with these formats shows a date: in the first one.
pub fn show(ms: i64, nanos: u32, formats: &[Format]) -> String { show_in(ms, nanos, formats, None) }
/// The same as the clock says it in a time zone.
pub fn show_in(ms: i64, nanos: u32, formats: &[Format], zone: Option<&Zone>) -> String {
    let offset = zone.map_or(0, |z| z.offset(ms));
    // The calendar repeats every 400 years, and there are dates that chrono has no room for.
    const AGE: i64 = 146_097 * 86_400_000;
    let local = ms.saturating_add(offset);
    let (d, ages) = match DateTime::from_timestamp_millis(local) { Some(d) => (d, 0), None => (DateTime::from_timestamp_millis(local.rem_euclid(AGE)).unwrap_or_default(), local.div_euclid(AGE)) };
    let iso = |d: DateTime<Utc>| { let s = d.format("%Y-%m-%dT%H:%M:%S").to_string(); if ages == 0 { s } else { format!("{:+05}{}", i64::from(d.year()) + 400 * ages, &s[4..]) } };
    let nanos = d.nanosecond() + nanos;
    let trimmed = |f: String, least: usize| { let end = f.trim_end_matches('0').len().max(least); f[..end].to_string() };
    match formats.first() {
        None | Some(Format::Iso(Shown::Full)) => format!("{}.{:03}{}", iso(d), nanos / 1_000_000, ahead(offset, "Z", true, false)),
        Some(Format::Iso(Shown::Nanos)) => format!("{}.{}{}", iso(d), trimmed(format!("{nanos:09}"), 3), ahead(offset, "Z", true, false)),
        Some(Format::EpochMillis) => { let part = trimmed(format!("{:06}", nanos % 1_000_000), 0); if part.is_empty() { ms.to_string() } else { format!("{ms}.{part}") } }
        Some(Format::EpochSecond) => { let part = trimmed(format!("{nanos:09}"), 0); if part.is_empty() { ms.div_euclid(1000).to_string() } else { format!("{}.{part}", ms.div_euclid(1000)) } }
        Some(Format::Iso(Shown::As(p))) => print(d, ages * 400, nanos, offset, &pieces(p, p).unwrap_or_default()),
        Some(Format::Pattern(p)) => print(d, ages * 400, nanos, offset, p),
    }
}
/// `+02:00`, or `none` in UTC. `short` is without the minutes when there are none.
fn ahead(offset: i64, none: &str, colon: bool, short: bool) -> String {
    if offset == 0 { return none.into() }
    let (sign, s) = (if offset < 0 { '-' } else { '+' }, offset.abs() / 1000);
    let (h, m, s, c) = (s / 3600, s / 60 % 60, s % 60, if colon { ":" } else { "" });
    if short && m == 0 { return format!("{sign}{h:02}") }
    if s != 0 && !short { format!("{sign}{h:02}{c}{m:02}{c}{s:02}") } else { format!("{sign}{h:02}{c}{m:02}") }
}
fn print(d: DateTime<Utc>, years: i64, nanos: u32, offset: i64, pattern: &[Piece]) -> String {
    let mut out = String::new();
    let year = i64::from(d.year()) + years;
    for p in pattern {
        match p {
            Piece::Text(t) => out += t,
            Piece::Part(c, n) => out += &match (c, n) {
                ('y' | 'u', 2) => format!("{:02}", year.rem_euclid(100)),
                ('y' | 'u', _) => if *n > 3 && year > 9999 { format!("{year:+}") } else { format!("{year:0n$}") },
                ('M' | 'L', 4) => MONTHS[d.month0() as usize].into(),
                ('M' | 'L', 3) => MONTHS[d.month0() as usize][..3].into(),
                ('E', _) => { let day = DAYS[d.weekday().num_days_from_monday() as usize]; day[..if *n == 4 { day.len() } else { 3 }].into() }
                ('a', _) => if d.hour() < 12 { "AM".into() } else { "PM".into() },
                ('S', _) => format!("{nanos:09}")[..*n].into(),
                ('X' | 'Z', 5) | ('X', 3) => ahead(offset, "Z", true, false),
                ('X', 1) => ahead(offset, "Z", false, true),
                ('X', _) => ahead(offset, "Z", false, false),
                ('x', 3 | 5) => ahead(offset, "+00:00", true, false),
                ('x', 1) => ahead(offset, "+00", false, true),
                ('x' | 'Z', _) => ahead(offset, "+0000", false, false),
                _ => format!("{:0n$}", match c { 'M' | 'L' => d.month(), 'd' => d.day(), 'D' => d.ordinal(), 'H' => d.hour(), 'k' => (d.hour() + 23) % 24 + 1, 'h' => (d.hour() + 11) % 12 + 1, 'K' => d.hour() % 12, 'm' => d.minute(), _ => d.second() }),
            },
        }
    }
    out
}
#[cfg(test)]
fn format(ms: i64) -> String { show(ms, 0, &[]) }

#[cfg(test)]
mod tests {
    use super::*;
    fn m(s: &str, up: bool) -> String {
        format(parse_math(s, &default_formats(), parse_iso("2026-03-15T10:20:30Z").unwrap().ms, up).unwrap().ms)
    }
    #[test]
    fn partial_dates_round_the_way_ranges_need() {
        assert_eq!(m("2024-02", false), "2024-02-01T00:00:00.000Z");
        assert_eq!(m("2024-02", true), "2024-02-01T23:59:59.999Z");
        assert_eq!(m("2024-02||/M", true), "2024-02-29T23:59:59.999Z");
        assert_eq!(m("2024-01-01T05:00:00+02:00", false), "2024-01-01T03:00:00.000Z");
        assert_eq!(m("1704067200000", true), "2024-01-01T00:00:00.000Z");
    }
    #[test]
    fn date_math() {
        assert_eq!(m("now", false), "2026-03-15T10:20:30.000Z");
        assert_eq!(m("now-1M/M", false), "2026-02-01T00:00:00.000Z");
        assert_eq!(m("now/d", true), "2026-03-15T23:59:59.999Z");
        let zone = Zone::named("America/New_York").unwrap();
        let there = |s: &str, up: bool| format(parse_math_in(s, &default_formats(), parse_iso("2026-03-15T02:20:30Z").unwrap().ms, up, Some(&zone)).unwrap().ms);
        assert_eq!([there("now/d", false), there("2024-02-01", true), there("2024-02-01T00:00:00Z", false), there("2024-03-10||+1d", false), there("2024-03-10||+24h", false)], ["2026-03-14T04:00:00.000Z", "2024-02-02T04:59:59.999Z", "2024-02-01T00:00:00.000Z", "2024-03-11T04:00:00.000Z", "2024-03-11T05:00:00.000Z"]);
        assert_eq!(m("2024-01-31||+1M", false), "2024-02-29T00:00:00.000Z");
        assert!(parse_math("now-", &[], 0, false).is_err() && parse_math("tuesday", &default_formats(), 0, false).is_err());
    }
    #[test]
    fn quick_rounding_is_right() {
        let units = [Unit::Year, Unit::Quarter, Unit::Month, Unit::Week];
        let far = |u: Unit, ms: i64| if u == Unit::Day { ms.div_euclid(DAY) * DAY } else { u.floor_far(ms) };
        // Every day of the years 1 to 4000, at a time of day that differs, and both edges of the day.
        for day in -719_162..741_000_i64 {
            for ms in [day * DAY, day * DAY + (day * 7919).rem_euclid(DAY), day * DAY + DAY - 1] { for u in units { assert_eq!(u.floor(ms), far(u, ms), "{u:?} {ms}") } }
        }
        for ms in [i64::MIN, i64::MIN + 1, -3_000_001 * DAY, -3_000_000 * DAY, -2_999_999 * DAY - 1, 3_000_000 * DAY, 3_000_000 * DAY + 1, i64::MAX] { for u in units { assert_eq!(u.floor(ms), far(u, ms), "{u:?} {ms}") } }
    }
    #[test]
    fn formats() {
        for (format, text, iso) in [("yyyy/MM/dd HH:mm", "2024/02/03 04:05", "2024-02-03T04:05:00.000Z"), ("dd-MM-yyyy", "03-02-2024", "2024-02-03T00:00:00.000Z"), ("E, d MMM yyyy HH:mm:ss Z", "Sat, 3 Feb 2024 04:05:06 +0000", "2024-02-03T04:05:06.000Z"), ("basic_date", "20240203", "2024-02-03T00:00:00.000Z"),
            ("h:mm a, MMMM d yyyy", "4:05 PM, February 3 2024", "2024-02-03T16:05:00.000Z"), ("epoch_second", "1706933106", "2024-02-03T04:05:06.000Z"), ("yyyy-MM-dd'T'HH:mm:ss.SSSXXX", "2024-02-03T04:05:06.789Z", "2024-02-03T04:05:06.789Z"), ("yyyyMMddHHmm", "202402030405", "2024-02-03T04:05:00.000Z")] {
            let f = parse_formats(Some(format)).unwrap();
            let at = parse(text, &f).unwrap_or_else(|| panic!("{format}"));
            assert_eq!((super::format(at.ms), show(at.ms, 0, &f)), (iso.into(), text.into()), "{format}");
        }
        assert_eq!(parse("2024-02-03 +02:00", &parse_formats(Some("yyyy-MM-dd XXX")).unwrap()).unwrap().ms, parse_iso("2024-02-02T22:00:00Z").unwrap().ms);
        let exact = parse_iso("2024-01-02T03:04:05.123456789Z").unwrap();
        assert_eq!((exact.epoch_nanos(), show(exact.ms, exact.nanos, &nanos_formats())), (Some(1_704_164_645_123_456_789), "2024-01-02T03:04:05.123456789Z".into()));
        assert_eq!(show(exact.ms, exact.nanos, &[Format::EpochMillis]), "1704164645123.456789");
        for bad in ["yyyy-'", "bbbb", "yyyyy-MM", "[yyyy]", "YYYY-ww"] { assert!(parse_formats(Some(bad)).is_err(), "{bad}") }
    }
    #[test]
    fn rejects_what_is_not_a_date() {
        for s in ["2024-13-01", "24-01-01", "2024-1-1", "2024-01-01T25:00", "2024-01-01 10:00", "2024-01T10:00", "", "hello"] {
            assert_eq!(parse_iso(s), None, "{s}");
        }
    }
}
