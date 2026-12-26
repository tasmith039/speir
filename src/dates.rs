//! Dates are kept as epoch milliseconds (UTC). Parses ISO 8601 with any number of leading parts, epoch
//! numbers, and date math (`now-7d/d`, `2024-01-01||+1M`).
use crate::error::{EsError, Res};
use crate::zones::Zone;
use chrono::{DateTime, Datelike, Days, Months, NaiveDate, TimeZone, Timelike, Utc};
use std::sync::Arc;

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
/// What a date says about the time zone it's in: how far ahead of UTC, in milliseconds, or a place.
#[derive(Clone, Debug)]
enum Clock { Ahead(i64), At(Arc<Zone>) }
/// `+02`, `+0200`… in one of these forms, and what comes after it.
fn ahead_of<'a>(s: &'a str, forms: &[&str]) -> Option<(i64, &'a str)> {
    let rest = s.strip_prefix(['+', '-'])?;
    let fits = |form: &&&str| rest.len() >= form.len() && form.bytes().zip(rest.bytes()).all(|(f, c)| if f == b':' { c == b':' } else { c.is_ascii_digit() });
    // The longest one that fits.
    let form = forms.iter().filter(fits).max_by_key(|f| f.len())?;
    let (text, after) = rest.split_at(form.len());
    let mut n = text.as_bytes().iter().filter(|c| **c != b':').map(|c| i64::from(c - b'0'));
    let mut two = || n.next().zip(n.next()).map_or(0, |(a, b)| a * 10 + b);
    let (h, m, sec) = (two(), two(), two());
    if m > 59 || sec > 59 || h * 3600 + m * 60 + sec > 18 * 3600 { return None }
    let ms = (h * 3600 + m * 60 + sec) * 1000;
    Some((if s.starts_with('-') { -ms } else { ms }, after))
}
/// A time zone at the end of an ISO date: `Z`, `+02`, `+0200`, `+02:00`, `+02:00:00`, `GMT` or `Europe/Paris`.
fn zone(z: &str, how: u8) -> Option<Clock> {
    if z == "Z" { return Some(Clock::Ahead(0)) }
    if z.starts_with(['+', '-']) { return ahead_of(z, match how { b'6' => &["HH", "HHMM", "HHMMSS", "HH:MM", "HH:MM:SS"], b'5' => &["HH", "HHMM", "HH:MM", "HH:MM:SS"], _ => &["HH", "HHMM", "HH:MM"] }).filter(|(_, rest)| rest.is_empty()).map(|(ms, _)| Clock::Ahead(ms)) }
    if how == b'4' || z.contains(['+', '-']) && ["UTC", "GMT", "UT"].iter().any(|p| z.starts_with(p)) { return None }
    Zone::named(z).filter(|_| z.starts_with(|c: char| c.is_ascii_uppercase())).map(Clock::At)
}

/// The day this is, counted from 1970. See `Unit::floor` for how.
fn day_number(year: i64, month: i64, day: i64) -> i64 {
    let (y, m) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    365 * y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + (153 * m + 2) / 5 - 719_468 + day - 1
}

/// The parts of a date as they're read.
#[derive(Clone, Default)]
struct Parts { year: Option<i64>, month: Option<i64>, day: Option<i64>, of_year: Option<i64>, hour: Option<i64>, of_half: Option<i64>, noon: Option<bool>, minute: Option<i64>, second: Option<i64>, frac: Option<(u32, u32)>, clock: Option<Clock>, midnight: bool, carries: bool }
impl Parts {
    fn set(&mut self, letter: char, v: i64) -> Option<()> {
        let (least, most, into) = match letter { 'M' | 'L' => (1, 12, &mut self.month), 'd' => (1, 31, &mut self.day), 'D' => (1, 366, &mut self.of_year), 'H' => (0, 23 + i64::from(self.midnight), &mut self.hour), 'k' => (1, 24, &mut self.hour), 'h' => (1, 12, &mut self.of_half), 'K' => (0, 11, &mut self.of_half), 'm' => (0, 59, &mut self.minute), _ => (0, 59, &mut self.second) };
        if (v < least || v > most) && !(self.carries && "Md".contains(letter)) { return None }
        *into = Some(match letter { 'k' => v % 24, 'h' => v % 12, _ => v });
        Some(())
    }
    /// The moment they stand for, with the first of everything that isn't there. Elasticsearch only uses a day of the
    /// month with a month, and a time with an hour of the day.
    fn moment(self) -> Option<Moment> {
        let dated = self.year.is_some() || self.month.is_some();
        let hour = match (self.hour, self.of_half, self.noon) { (Some(h), _, Some(pm)) if (h >= 12) != pm => return None, (Some(h), ..) => Some(h), (_, Some(h), Some(pm)) => Some(h + if pm { 12 } else { 0 }), _ => None };
        if !dated && hour.is_none() { return None }
        let year = self.year.unwrap_or(1970);
        let leap = leaps(year);
        let day = match (self.month, self.of_year) {
            (None, Some(n)) if n == 366 && !leap => return None,
            (None, Some(n)) => day_number(year, 1, n),
            (Some(m), _) if self.carries => day_number(year + (m - 1).div_euclid(12), (m - 1).rem_euclid(12) + 1, self.day.unwrap_or(1)),
            (Some(m), _) => { let d = self.day.unwrap_or(1); if d > match m { 2 => 28 + i64::from(leap), 4 | 6 | 9 | 11 => 30, _ => 31 } { return None } day_number(year, m, d) }
            (None, None) => day_number(year, 1, 1),
        };
        let (minute, second, frac) = if hour.is_some() { (self.minute, self.second, self.frac) } else { (None, None, None) };
        if hour == Some(24) && (minute.unwrap_or(0), second.unwrap_or(0), frac.unwrap_or_default()) != (0, 0, (0, 0)) { return None }
        let (millis, nanos) = frac.unwrap_or((0, 0));
        let time = ((hour.filter(|h| dated || *h < 24).unwrap_or(0) * 60 + minute.unwrap_or(0)) * 60 + second.unwrap_or(0)) * 1000 + i64::from(millis);
        let ms = day.checked_mul(DAY)?.checked_add(time)?;
        let zoned = self.clock.is_some();
        let ms = match self.clock { None => ms, Some(Clock::Ahead(by)) => ms.checked_sub(by)?, Some(Clock::At(zone)) => zone.utc(ms) };
        let unit = if frac.is_some() { Unit::Milli } else if second.is_some() { Unit::Second } else if minute.is_some() { Unit::Minute } else if hour.is_some() { Unit::Hour } else { Unit::Day };
        Some(Moment { ms, nanos, unit, zoned })
    }
}

/// As many digits as there are, up to `most`, and the text after them.
fn number(s: &str, least: usize, most: usize) -> Option<(i64, &str)> {
    let n = s.bytes().take(most).take_while(u8::is_ascii_digit).count();
    if n < least { return None }
    Some((s[..n].parse().ok()?, &s[n..]))
}

/// Read a date by one of the rules of `NAMED`.
fn follow<'a>(rule: &str, mut s: &'a str, parts: &mut Parts) -> Option<&'a str> {
    let mut at = 0;
    while let Some(c) = rule[at..].chars().next() {
        let how = rule.as_bytes().get(at + 1).copied().unwrap_or(0);
        at += if "yMdDHmsSz".contains(c) { 2 } else { 1 };
        match c {
            '~' => parts.carries = true,
            '[' => {
                let mut deep = 1;
                let end = at + rule[at..].bytes().position(|b| { deep += i32::from(b == b'[') - i32::from(b == b']'); deep == 0 })?;
                let mut more = parts.clone();
                if let Some(rest) = follow(&rule[at..end], s, &mut more) { (*parts, s) = (more, rest) }
                at = end + 1;
            }
            'y' => {
                let (minus, digits) = match s.strip_prefix('-') { Some(d) if how != b'4' => (true, d), _ => (false, s) };
                let (y, rest) = match (how, s.strip_prefix('+')) { (b'+', Some(far)) => number(far, 5, 9)?, (b'9', _) => number(digits, 1, 9)?, _ => number(digits, 4, if minus { 9 } else { 4 })? };
                (parts.year, s) = (Some(if minus { -y } else { y }), rest);
            }
            'S' => {
                let part = s.strip_prefix('.').or_else(|| s.strip_prefix(',').filter(|_| how == b','))?;
                let n = part.bytes().take(if how == b'3' { 3 } else { 9 }).take_while(u8::is_ascii_digit).count();
                (parts.frac, s) = (Some(fraction(&part[..n])?), &part[n..]);
            }
            'z' => (parts.clock, s) = (Some(zone(s, how)?), ""),
            'M' | 'd' | 'D' | 'H' | 'm' | 's' => {
                let (least, most) = match (c, how) { (_, b'9') => (1, 9), ('D', b'1') => (1, 3), ('D', _) => (3, 3), (_, b'1') => (1, 2), _ => (2, 2) };
                parts.midnight = how == b'4';
                let (v, rest) = number(s, least, most)?;
                parts.set(c, v)?;
                s = rest;
            }
            c => s = s.strip_prefix(c)?,
        }
    }
    Some(s)
}
fn by_rule(s: &str, rule: &str) -> Option<Moment> {
    let mut parts = Parts::default();
    follow(rule, s, &mut parts).filter(|rest| rest.is_empty())?;
    parts.moment()
}

const OPTIONAL: &str = "y1[-M2[-d2[T[H2[:m2[:s2[S,]]][z6]]]]]";
/// ISO 8601 with optional trailing parts.
pub fn parse_iso(s: &str) -> Option<Moment> {
    // The usual ones are quick to read.
    let b = s.as_bytes();
    let two = |at: usize| Some(i64::from(b.get(at)?.checked_sub(b'0').filter(|n| *n < 10)?) * 10 + i64::from(b.get(at + 1)?.checked_sub(b'0').filter(|n| *n < 10)?));
    let quick = || {
        if b.len() < 10 || b[4] != b'-' || b[7] != b'-' { return None }
        let mut parts = Parts { year: Some(two(0)? * 100 + two(2)?), ..Parts::default() };
        parts.set('M', two(5)?)?;
        parts.set('d', two(8)?)?;
        if b.len() > 10 {
            if b.len() < 19 || (b[10], b[13], b[16]) != (b'T', b':', b':') { return None }
            for (letter, at) in [('H', 11), ('m', 14), ('s', 17)] { parts.set(letter, two(at)?)? }
            let (rest, zulu) = match s[19..].strip_suffix('Z') { Some(r) => (r, true), None => (&s[19..], false) };
            if zulu { parts.clock = Some(Clock::Ahead(0)) }
            if !rest.is_empty() { parts.frac = Some(fraction(rest.strip_prefix('.')?)?) }
        }
        parts.moment()
    };
    if !s.is_ascii() { return None }
    quick().or_else(|| by_rule(s, OPTIONAL))
}

/// The formats a `date` field accepts (its `format`, split on `||`).
#[derive(Clone, Debug, PartialEq)]
pub enum Format { Iso(Shown), EpochMillis, EpochSecond, Pattern(Vec<Piece>),
    /// One of `NAMED`: the rule it's read by and the pattern it's shown in.
    Named(&'static str, Vec<Piece>) }
/// How an ISO date is written: with milliseconds, or with as many digits as it has.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shown { Full, Nanos }
/// A letter of a Java date pattern and how often it's repeated (no S is as many digits as needed, from three on), text that stands for itself, or what's in brackets.
#[derive(Clone, Debug, PartialEq)]
pub enum Piece { Part(char, usize), Text(String), Maybe(Vec<Piece>) }

pub fn default_formats() -> Vec<Format> { vec![Format::Iso(Shown::Full), Format::EpochMillis] }
pub fn nanos_formats() -> Vec<Format> { vec![Format::Iso(Shown::Nanos), Format::EpochMillis] }

/// Elasticsearch's names for formats: the rule for reading `strict_…`, the one without it, and how it's shown. In a rule,
/// letters are the parts of a date, with how many digits they have: 2, or 1 for one or two, 9 for any number, 4 for a
/// year without a sign or an hour that may be 24, + for years after +9999 too. S3 and S9 are fractions with that many digits
/// at most, `S,` one with a comma too. z6 is a time zone, z5 one without `+020000`, z4 without names and seconds too. What's in brackets needn't be there,
/// and with ~ the 31st of June is the 1st of July.
const NAMED: [(&str, &str, &str, &str); 41] = [
    ("basic_date", "", "y4M2d2", "uuuuMMdd"),
    ("basic_date_time", "", "y4M2d2TH2m2s2S9z5", "uuuuMMdd'T'HHmmss.SSSXXX"),
    ("basic_date_time_no_millis", "", "y4M2d2TH2m2s2z5", "uuuuMMdd'T'HHmmssXXX"),
    ("basic_ordinal_date", "", "y4D3", "uuuuDDD"),
    ("basic_ordinal_date_time", "", "y4D3TH2m2s2S9z5", "yyyyDDD'T'HHmmss.SSSXXX"),
    ("basic_ordinal_date_time_no_millis", "", "y4D3TH2m2s2z5", "uuuuDDD'T'HHmmssXXX"),
    ("basic_time", "", "H2m2s2S9z5", "HHmmss.SSSXXX"),
    ("basic_time_no_millis", "", "H2m2s2z5", "HHmmssXXX"),
    ("basic_t_time", "", "TH2m2s2S9z5", "'T'HHmmss.SSSXXX"),
    ("basic_t_time_no_millis", "", "TH2m2s2z5", "'T'HHmmssXXX"),
    ("date", "~y+-M2-d2", "y9[-M1[-d1]]", "uuuu-MM-dd"),
    ("date_hour", "y+-M2-d2TH4", "y9-M1[-d1]TH1", "uuuu-MM-dd'T'HH"),
    ("date_hour_minute", "y+-M2-d2TH4:m2", "y9-M1[-d1]TH1:m1", "uuuu-MM-dd'T'HH:mm"),
    ("date_hour_minute_second", "y1-M2-d2TH2:m2:s2", "y9-M1[-d1]TH1:m1:s1", "uuuu-MM-dd'T'HH:mm:ss"),
    ("date_hour_minute_second_millis", "y1-M2-d2TH2:m2:s2S9", "y9-M1[-d1]TH1:m1:s1S3", "uuuu-MM-dd'T'HH:mm:ss.SSS"),
    ("date_hour_minute_second_fraction", "y1-M2-d2TH2:m2:s2S9", "y9-M1[-d1]TH1:m1:s1S9", "uuuu-MM-dd'T'HH:mm:ss.SSS"),
    ("date_time", "y1-M2-d2TH2:m2:s2[S9]z6", "y9-M1[-d1]TH1:m1[:s1S9]z4", "uuuu-MM-dd'T'HH:mm:ss.SSSXXX"),
    ("date_time_no_millis", "y1-M2-d2TH2:m2:s2z6", "y9-M1[-d1]TH1:m1[:s1][z5]", "uuuu-MM-dd'T'HH:mm:ssXXX"),
    ("hour", "H4", "H1", "HH"),
    ("hour_minute", "H4:m2", "H1:m1", "HH:mm"),
    ("hour_minute_second", "H2:m2:s2", "H1:m1:s1", "HH:mm:ss"),
    ("hour_minute_second_millis", "H2:m2:s2S9", "H1:m1:s1S3", "HH:mm:ss.SSS"),
    ("hour_minute_second_fraction", "H2:m2:s2S9", "H1:m1:s1S9", "HH:mm:ss.SSS"),
    ("ordinal_date", "y1-D3", "y+-D1", "uuuu-DDD"),
    ("ordinal_date_time", "y1-D3TH2:m2:s2S9z5", "y+-D1TH1:m1:s1S9z5", "uuuu-DDD'T'HH:mm:ss.SSSXXX"),
    ("ordinal_date_time_no_millis", "y1-D3TH2:m2:s2z5", "y+-D1TH1:m1:s1z5", "uuuu-DDD'T'HH:mm:ssXXX"),
    ("time", "H2:m2:s2S9z5", "H1:m1:s1S9z5", "HH:mm:ss.SSSXXX"),
    ("time_no_millis", "H2:m2:s2z5", "H1:m1:s1z5", "HH:mm:ssXXX"),
    ("t_time", "TH2:m2:s2S9z5", "TH1:m1:s1S9z5", "'T'HH:mm:ss.SSSXXX"),
    ("t_time_no_millis", "TH2:m2:s2z5", "TH1:m1:s1z5", "'T'HH:mm:ssXXX"),
    ("year", "y1", "y9", "uuuu"),
    ("year_month", "y1-M2", "y9-M9", "uuuu-MM"),
    ("year_month_day", "y1[-M2[-d2]]", "y9-M9-d9", "uuuu-MM-dd"),
    // Patterns that Elasticsearch reads its own way.
    ("yyyy-MM-dd", "", "y1-M2-d2", "yyyy-MM-dd"),
    ("yyyy-MM-dd HH:mm:ss", "", "y1-M2-d2 H2:m2:s2", "yyyy-MM-dd HH:mm:ss"),
    // Names of what can't be read yet, so that they aren't taken for patterns.
    ("basic_week_date", "", "", ""), ("basic_week_date_time", "", "", ""), ("basic_week_date_time_no_millis", "", "", ""),
    ("week_date", "", "", ""), ("week_date_time", "", "", ""), ("week_date_time_no_millis", "", "", ""),
];

pub fn parse_formats(spec: Option<&str>) -> Res<Vec<Format>> {
    let Some(spec) = spec else { return Ok(default_formats()) };
    spec.split("||").map(|f| Ok(match f {
        "" => return Err(EsError::bad("No date pattern provided")),
        "strict_date_optional_time" | "iso8601" => Format::Iso(Shown::Full),
        "strict_date_optional_time_nanos" => Format::Iso(Shown::Nanos),
        "date_optional_time" => Format::Named("y9[-M1[-d1][T[H1[:m1[:s1[S,]][z5]]]]]", pieces("uuuu-MM-dd'T'HH:mm:ss.SSSXXX", f)?),
        "epoch_millis" => Format::EpochMillis,
        "epoch_second" => Format::EpochSecond,
        _ => {
            let (strict, name) = f.strip_prefix("strict_").map_or((false, f), |n| (true, n));
            match NAMED.iter().find(|(n, exact, ..)| *n == name && (!strict || !exact.is_empty() || n.contains("week"))) {
                Some((_, _, _, "")) | None if name.contains("week") => return Err(EsError::unsupported(format!("the date format [{f}]"))),
                Some((_, exact, loose, shown)) => {
                    let mut shown = pieces(shown, f)?;
                    for p in &mut shown { match p { Piece::Part('S', n) if ["strict_date_time", "ordinal_date_time", "strict_ordinal_date_time"].contains(&f) => *n = 0, Piece::Part('u', n) if f == "year" => *n = 1,
                        // (This one alone has the name of the zone.)
                        Piece::Part(c @ 'X', _) if f == "date_time_no_millis" => *c = 'V', _ => {} } }
                    Format::Named(if strict { exact } else { loose }, shown)
                }
                None => Format::Pattern(pieces(f, f)?),
            }
        }
    })).collect()
}

/// One of Java's patterns, just as it is.
pub fn pattern(p: &str) -> Res<Vec<Format>> { Ok(vec![Format::Pattern(pieces(p, p)?)]) }

/// The same formats in no language at all, Java's root locale, where names are always short. Elasticsearch reads the
/// formats of ranges that way, and those of reports on fields that aren't in the mapping.
pub fn plain(formats: Vec<Format>) -> Vec<Format> {
    fn short(pieces: Vec<Piece>) -> Vec<Piece> { pieces.into_iter().map(|p| match p { Piece::Part(c @ ('M' | 'L' | 'E'), 4) => Piece::Part(c, 3), Piece::Maybe(inner) => Piece::Maybe(short(inner)), p => p }).collect() }
    formats.into_iter().map(|f| match f { Format::Pattern(p) => Format::Pattern(short(p)), f => f }).collect()
}

fn pieces(pattern: &str, name: &str) -> Res<Vec<Piece>> {
    let mut it = pattern.chars().peekable();
    let out = pieces_in(&mut it, name, 0)?;
    if it.next().is_some() { return Err(EsError::bad(format!("Invalid format: [{name}]: Pattern invalid as it contains ] without previous ["))) }
    Ok(out)
}
fn pieces_in(it: &mut std::iter::Peekable<std::str::Chars>, name: &str, deep: usize) -> Res<Vec<Piece>> {
    let bad = |why: &str| EsError::bad(format!("Invalid format: [{name}]: {why}"));
    let mut out: Vec<Piece> = vec![];
    let literal = |c: char, out: &mut Vec<Piece>| if let Some(Piece::Text(t)) = out.last_mut() { t.push(c) } else { out.push(Piece::Text(c.into())) };
    while let Some(c) = it.next_if(|c| *c != ']') {
        match c {
            '\'' if it.next_if_eq(&'\'').is_some() => literal('\'', &mut out),
            '\'' => loop { match it.next() { Some('\'') if it.next_if_eq(&'\'').is_none() => break, Some(c) => literal(c, &mut out), None => return Err(bad("Pattern ends with an incomplete string literal")) } },
            'a'..='z' | 'A'..='Z' => {
                let mut n = 1;
                while it.next_if_eq(&c).is_some() { n += 1 }
                let known = match c { 'y' | 'u' => n <= 4, 'M' | 'L' | 'E' => n <= 4, 'd' | 'H' | 'h' | 'k' | 'K' | 'm' | 's' => n <= 2, 'D' => n <= 3, 'S' => n <= 9, 'a' => n == 1, 'X' | 'x' => n <= 5, 'Z' => n <= 3 || n == 5, _ => false };
                if !known { return Err(if c.is_ascii_alphabetic() && ("GQqwWeFBnNAVvzOpYcg".contains(c) || matches!((c, n), ('y' | 'u' | 'M' | 'L' | 'E', 5) | ('Z', 4))) { EsError::unsupported(format!("[{}] in date format [{name}]", c.to_string().repeat(n))) } else { bad(&format!("Unknown pattern letter: {c}")) }) }
                out.push(Piece::Part(c, n));
            }
            '[' if deep > 20 => return Err(bad("Too many brackets within each other")),
            '[' => { out.push(Piece::Maybe(pieces_in(it, name, deep + 1)?)); if it.next().is_none() { return Ok(out) } }
            '{' | '}' | '#' => return Err(bad(&format!("Pattern includes reserved character: '{c}'"))),
            c => literal(c, &mut out),
        }
    }
    Ok(out)
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

/// Read what fits a pattern, and give the text after it.
fn fit<'a>(pattern: &[Piece], mut s: &'a str, parts: &mut Parts) -> Option<&'a str> {
    for (i, p) in pattern.iter().enumerate() {
        let (c, n) = match p {
            Piece::Text(t) => { s = s.strip_prefix(t.as_str())?; continue }
            Piece::Maybe(inner) => { let mut more = parts.clone(); if let Some(rest) = fit(inner, s, &mut more) { (*parts, s) = (more, rest) } continue }
            Piece::Part(c, n) => (*c, *n),
        };
        let name = |names: &[&str], full: bool| names.iter().enumerate().find_map(|(i, m)| { let m = if full { m } else { &m[..3] }; Some((i as i64, s.strip_prefix(m)?)) });
        // Digits that belong to the parts right after this one. Those have as many as they have letters.
        let later: usize = pattern[i + 1..].iter().map_while(|p| match p { Piece::Part('M' | 'L' | 'd' | 'H' | 'h' | 'k' | 'K' | 'm' | 's' | 'y' | 'u', 2) => Some(2), Piece::Part('D', 3) => Some(3), Piece::Part('S', n) => Some(*n), _ => None }).sum();
        let any = |s: &'a str, least: usize| number(s, least, s.bytes().take_while(u8::is_ascii_digit).count().saturating_sub(later).min(18));
        match (c, n) {
            ('E', _) => s = name(&DAYS, n == 4)?.1,
            ('M' | 'L', 3..) => { let (m, rest) = name(&MONTHS, n == 4)?; (parts.month, s) = (Some(m + 1), rest) }
            ('a', _) => { let (half, rest) = s.split_at_checked(2)?; (parts.noon, s) = (Some(match half { "PM" => true, "AM" => false, _ => return None }), rest) }
            ('X' | 'x' | 'Z', _) => {
                let forms: &[&str] = match (c, n) { ('X' | 'x', 1) => &["HH", "HHMM"], (_, 5) => &["HH:MM", "HH:MM:SS"], ('X' | 'x', 3) => &["HH:MM"], ('X' | 'x', 4) => &["HHMM", "HHMMSS"], _ => &["HHMM"] };
                let (ms, rest) = match s.strip_prefix('Z') { Some(rest) if c == 'X' || c == 'Z' && n == 5 => (0, rest), _ => ahead_of(s, forms)? };
                (parts.clock, s) = (Some(Clock::Ahead(ms)), rest);
            }
            ('S', _) => { let (part, rest) = s.split_at_checked(n)?; (parts.frac, s) = (Some(fraction(part)?), rest) }
            ('y' | 'u', 2) => { let (y, rest) = number(s, 2, 2)?; (parts.year, s) = (Some(2000 + y), rest) }
            ('y' | 'u', _) => {
                let (y, rest) = match (s.strip_prefix('+'), s.strip_prefix('-')) { (Some(far), _) if n == 4 => any(far, 5)?, (_, Some(old)) if c == 'u' => any(old, n).map(|(y, rest)| (-y, rest))?, _ => any(s, n)? };
                // With more than four digits it has to have its sign.
                if n == 4 && y > 9999 && !s.starts_with('+') || n == 4 && s.len() - rest.len() > 4 && !s.starts_with(['+', '-']) || c == 'y' && y < 1 { return None }
                (parts.year, s) = (Some(y), rest);
            }
            _ => {
                let (v, rest) = match (c, n) { (_, 1) => any(s, 1)?, ('D', 2) => { let (v, rest) = any(s, 2)?; if v > 999 { return None } (v, rest) } _ => number(s, n, n)? };
                parts.set(c, v)?;
                s = rest;
            }
        }
    }
    Some(s)
}
fn parse_pattern(s: &str, pattern: &[Piece]) -> Option<Moment> {
    let mut parts = Parts::default();
    fit(pattern, s, &mut parts).filter(|rest| rest.is_empty())?;
    parts.moment()
}

/// "1704164645123" or "1704164645123.456789", with this many digits in a whole unit of a second.
fn parse_epoch(s: &str, unit: i64) -> Option<Moment> {
    let (whole, part) = s.split_once('.').unwrap_or((s, ""));
    let n: i64 = if whole.starts_with('+') { return None } else { whole.parse().ok()? };
    if part.is_empty() { return Some(Moment { ms: n.checked_mul(unit)?, nanos: 0, unit: if unit == 1 { Unit::Milli } else { Unit::Second }, zoned: true }) }
    let least = if unit == 1 { 6 } else { 9 };
    if !digits(part) || part.len() > least { return None }
    let part: i64 = format!("{part:0<least$}").parse().ok()?;
    // Before 1970 it counts backwards.
    let nanos = if whole.starts_with('-') { -part } else { part };
    Some(Moment { ms: n.checked_mul(unit)?.checked_add(nanos.div_euclid(1_000_000))?, nanos: nanos.rem_euclid(1_000_000) as u32, unit: Unit::Milli, zoned: true })
}

pub fn parse(s: &str, formats: &[Format]) -> Option<Moment> {
    formats.iter().find_map(|f| match f {
        Format::Iso(Shown::Full) => parse_iso(s),
        // With a time, this one wants all of it.
        Format::Iso(Shown::Nanos) => parse_iso(s).filter(|m| !matches!(m.unit, Unit::Hour | Unit::Minute) && !(m.unit == Unit::Day && s.contains('T'))),
        Format::Named(rule, _) => by_rule(s, rule),
        Format::EpochMillis => parse_epoch(s, 1),
        Format::EpochSecond => parse_epoch(s, 1000),
        Format::Pattern(p) => parse_pattern(s, p),
    })
}

/// The same, where a date without a year is in this one. Elasticsearch then takes the parts it knows one by one, so a time
/// zone or a day of the year doesn't count, and a day that the month doesn't have is its last.
pub fn parse_this_year(s: &str, formats: &[Format], year: i64) -> Option<Moment> {
    formats.iter().find_map(|f| {
        let mut parts = Parts::default();
        let rest = match f { Format::Pattern(p) => fit(p, s, &mut parts), Format::Named(rule, _) => follow(rule, s, &mut parts), f => return parse(s, std::slice::from_ref(f)) };
        if rest? != "" { return None }
        if parts.year.is_some() { return parts.moment() }
        (parts.year, parts.clock, parts.of_year) = (Some(year), None, None);
        parts.day = parts.day.map(|d| d.min(match parts.month { Some(2) => 28 + i64::from(leaps(year)), Some(4 | 6 | 9 | 11) => 30, _ => 31 }));
        parts.month.get_or_insert(1);
        parts.moment()
    })
}
fn leaps(year: i64) -> bool { year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) }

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
        // For the end of a range, Elasticsearch takes the 31st of June to be the 30th.
        if round_up && formats.iter().any(|f| matches!(f, Format::Named(rule, _) if rule.strip_prefix('~').is_some_and(|exact| by_rule(base, rule).is_some() && by_rule(base, exact).is_none()))) { return Err(EsError::unsupported(format!("[{base}] as the end of a range, as there's no such day"))) }
        let unit = start.unit;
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
    match formats.first() {
        None | Some(Format::Iso(Shown::Full)) => format!("{}.{:03}{}", iso(d), nanos / 1_000_000, ahead(offset, "Z", true, 2)),
        Some(Format::Iso(Shown::Nanos)) => format!("{}.{}{}", iso(d), trimmed(format!("{nanos:09}"), 3), ahead(offset, "Z", true, 2)),
        Some(Format::EpochMillis) => { let part = trimmed(format!("{:06}", nanos % 1_000_000), 0); if part.is_empty() { ms.to_string() } else { format!("{ms}.{part}") } }
        Some(Format::EpochSecond) => {
            let all = i128::from(ms.div_euclid(1000)) * 1_000_000_000 + i128::from(nanos);
            let part = trimmed(format!("{:09}", all.abs() % 1_000_000_000), 0);
            format!("{}{}{}{part}", if all < 0 { "-" } else { "" }, all.abs() / 1_000_000_000, if part.is_empty() { "" } else { "." })
        }
        Some(Format::Pattern(p) | Format::Named(_, p)) => print(d, ages * 400, nanos, offset, zone.and_then(|z| z.name()), p),
    }
}
/// `+02:00`, or `none` in UTC. `parts` is how many to show, with seconds only where there are some: 1 leaves out the
/// minutes as well when there are none. (Places had their own time until about 1900, to the second.)
fn ahead(offset: i64, none: &str, colon: bool, parts: u8) -> String {
    if offset == 0 { return none.into() }
    let (sign, s) = (if offset < 0 { '-' } else { '+' }, offset.abs() / 1000);
    let (h, m, s, c) = (s / 3600, s / 60 % 60, s % 60, if colon { ":" } else { "" });
    if parts == 1 && m == 0 { return format!("{sign}{h:02}") }
    if s != 0 && parts == 3 { format!("{sign}{h:02}{c}{m:02}{c}{s:02}") } else { format!("{sign}{h:02}{c}{m:02}") }
}
fn trimmed(f: String, least: usize) -> String { let end = f.trim_end_matches('0').len().max(least); f[..end].to_string() }
fn print(d: DateTime<Utc>, years: i64, nanos: u32, offset: i64, place: Option<&str>, pattern: &[Piece]) -> String {
    let mut out = String::new();
    let year = i64::from(d.year()) + years;
    for p in pattern {
        match p {
            Piece::Text(t) => out += t,
            Piece::Maybe(inner) => out += &print(d, years, nanos, offset, place, inner),
            Piece::Part(c, n) => out += &match (c, n) {
                ('y' | 'u', 2) => format!("{:02}", if *c == 'y' && year < 1 { 1 - year } else { year }.rem_euclid(100)),
                // There's no year 0 with a `y`: before 1 come 1 BC and 2 BC.
                ('y', _) if year < 1 => format!("{:0n$}", 1 - year),
                ('y' | 'u', _) => format!("{}{:0n$}", if year < 0 { "-" } else if *n > 3 && year > 9999 { "+" } else { "" }, year.abs()),
                ('M' | 'L', 4) => MONTHS[d.month0() as usize].into(),
                ('M' | 'L', 3) => MONTHS[d.month0() as usize][..3].into(),
                ('E', _) => { let day = DAYS[d.weekday().num_days_from_monday() as usize]; day[..if *n == 4 { day.len() } else { 3 }].into() }
                ('a', _) => if d.hour() < 12 { "AM".into() } else { "PM".into() },
                ('S', 0) => trimmed(format!("{nanos:09}"), 3),
                ('S', _) => format!("{nanos:09}")[..*n].into(),
                ('V', _) => place.map_or_else(|| ahead(offset, "Z", true, 3), String::from),
                ('X', _) | ('Z', 5) => ahead(offset, "Z", *n == 3 || *n == 5, match n { 1 => 1, 2 | 3 => 2, _ => 3 }),
                ('x', _) => ahead(offset, ["+00", "+0000", "+00:00", "+0000", "+00:00"][*n - 1], *n == 3 || *n == 5, match n { 1 => 1, 2 | 3 => 2, _ => 3 }),
                ('Z', _) => ahead(offset, "+0000", false, 2),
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
        for bad in ["yyyy-'", "bbbb", "yyyyy-MM", "yyyy]", "YYYY-ww"] { assert!(parse_formats(Some(bad)).is_err(), "{bad}") }
    }
    #[test]
    fn rejects_what_is_not_a_date() {
        for s in ["2024-13-01", "24-01-01", "2024-1-1", "2024-01-01T25:00", "2024-01-01 10:00", "2024-01T10:00", "", "hello"] {
            assert_eq!(parse_iso(s), None, "{s}");
        }
    }
}
