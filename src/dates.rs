//! Dates are kept as epoch milliseconds (UTC). Parses ISO 8601 with any number of leading parts, epoch
//! numbers, and date math (`now-7d/d`, `2024-01-01||+1M`).
use crate::error::{EsError, Res};
use chrono::{DateTime, Datelike, Days, Months, NaiveDate, NaiveDateTime, TimeZone, Timelike, Utc};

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

/// ISO 8601 with optional trailing parts. Returns the start of the period and the unit it was given to.
pub fn parse_iso(s: &str) -> Option<(i64, Unit)> {
    let (date, time) = match s.split_once('T') { Some((d, t)) => (d, Some(t)), None => (s, None) };
    let mut parts = date.split('-');
    let num = |p: Option<&str>, len: usize| match p {
        None => Some(None),
        Some(p) if p.len() == len && p.bytes().all(|b| b.is_ascii_digit()) => p.parse::<u32>().ok().map(Some),
        _ => None,
    };
    let year = num(parts.next(), 4)??;
    let (month, day) = (num(parts.next(), 2)?, num(parts.next(), 2)?);
    if parts.next().is_some() { return None }
    let d = NaiveDate::from_ymd_opt(year as i32, month.unwrap_or(1), day.unwrap_or(1))?;
    let Some(time) = time.filter(|t| !t.is_empty()) else {
        let unit = if day.is_some() { Unit::Day } else if month.is_some() { Unit::Month } else { Unit::Year };
        return Some((d.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis(), unit));
    };
    day?;
    let zone_at = time.find(['Z', '+', '-']).unwrap_or(time.len());
    let (clock, zone) = time.split_at(zone_at);
    let offset_min = match zone {
        "" | "Z" => 0,
        z => {
            let digits: String = z[1..].chars().filter(|c| *c != ':').collect();
            if !(digits.len() == 2 || digits.len() == 4) || !digits.bytes().all(|b| b.is_ascii_digit()) { return None }
            let m = digits[..2].parse::<i64>().ok()? * 60 + digits.get(2..4).map_or(Some(0), |m| m.parse().ok())?;
            if z.starts_with('-') { -m } else { m }
        }
    };
    let (hms, frac) = match clock.split_once(['.', ',']) { Some((a, f)) => (a, Some(f)), None => (clock, None) };
    let mut c = hms.split(':');
    let (h, m, sec) = (num(c.next(), 2)??, num(c.next(), 2)?, num(c.next(), 2)?);
    if c.next().is_some() || (frac.is_some() && sec.is_none()) { return None }
    let millis = match frac {
        None => 0,
        Some(f) if !f.is_empty() && f.len() <= 9 && f.bytes().all(|b| b.is_ascii_digit()) => format!("{f:0<3}")[..3].parse().ok()?,
        _ => return None,
    };
    let t = d.and_hms_milli_opt(h, m.unwrap_or(0), sec.unwrap_or(0), millis)?;
    let unit = if frac.is_some() { Unit::Milli } else if sec.is_some() { Unit::Second } else if m.is_some() { Unit::Minute } else { Unit::Hour };
    Some((t.and_utc().timestamp_millis() - offset_min * 60_000, unit))
}

/// The formats a `date` field accepts (its `format`, split on `||`).
#[derive(Clone, Debug, PartialEq)]
pub enum Format { Iso, EpochMillis, EpochSecond, Pattern(String) }

pub fn parse_formats(spec: Option<&str>) -> Res<Vec<Format>> {
    let Some(spec) = spec else { return Ok(vec![Format::Iso, Format::EpochMillis]) };
    spec.split("||").map(|f| Ok(match f {
        "strict_date_optional_time" | "date_optional_time" | "strict_date_time" | "date_time" | "strict_date" | "date" | "yyyy-MM-dd" | "strict_date_optional_time_nanos" => Format::Iso,
        "epoch_millis" => Format::EpochMillis,
        "epoch_second" => Format::EpochSecond,
        "yyyy-MM-dd HH:mm:ss" => Format::Pattern("%Y-%m-%d %H:%M:%S".into()),
        "yyyy-MM-dd'T'HH:mm:ss" => Format::Pattern("%Y-%m-%dT%H:%M:%S".into()),
        _ => return Err(EsError::unsupported(format!("date format [{f}]"))),
    })).collect()
}

pub fn parse(s: &str, formats: &[Format]) -> Option<(i64, Unit)> {
    formats.iter().find_map(|f| match f {
        Format::Iso => parse_iso(s),
        Format::EpochMillis => s.parse().ok().map(|n| (n, Unit::Milli)),
        Format::EpochSecond => s.parse::<i64>().ok().and_then(|n| Some((n.checked_mul(1000)?, Unit::Second))),
        Format::Pattern(p) => NaiveDateTime::parse_from_str(s, p).ok().map(|d| (d.and_utc().timestamp_millis(), Unit::Second)),
    })
}

/// A date in a query, with date math. `round_up` picks the last millisecond of a partly given date, which is
/// what `gt` and `lte` mean by "2024-01-01". A year or month alone means its first day, as in Elasticsearch:
/// `lte: "2024"` ends on 1 January. Use `"2024||/y"` for the whole year.
pub fn parse_math(s: &str, formats: &[Format], now: i64, round_up: bool) -> Res<i64> {
    let bad = || EsError::parse(format!("failed to parse date field [{s}]"));
    let end = |start: i64, unit: Unit| if round_up { unit.add(start, 1).map(|e| e - 1).unwrap_or(start) } else { start };
    let (mut t, math) = if let Some(rest) = s.strip_prefix("now") { (now, rest) } else {
        let (base, math) = s.split_once("||").unwrap_or((s, ""));
        let (start, unit) = parse(base, formats).ok_or_else(bad)?;
        let unit = if matches!(unit, Unit::Year | Unit::Month) { Unit::Day } else { unit };
        (if math.is_empty() && unit != Unit::Milli { end(start, unit) } else { start }, math)
    };
    let mut it = math.chars().peekable();
    while let Some(op) = it.next() {
        let mut n = String::new();
        while let Some(c) = it.next_if(char::is_ascii_digit) { n.push(c) }
        let unit = it.next().and_then(Unit::math).ok_or_else(bad)?;
        t = match (op, n.is_empty()) {
            ('/', true) => end(unit.floor(t), unit),
            ('+' | '-', _) => {
                let n: i64 = if n.is_empty() { 1 } else { n.parse().map_err(|_| bad())? };
                unit.add(t, if op == '-' { -n } else { n }).ok_or_else(bad)?
            }
            _ => return Err(bad()),
        };
    }
    Ok(t)
}

pub fn format(ms: i64) -> String {
    DateTime::from_timestamp_millis(ms).map(|d| format!("{}.{:03}Z", d.format("%Y-%m-%dT%H:%M:%S"), d.nanosecond() / 1_000_000)).unwrap_or_else(|| ms.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn m(s: &str, up: bool) -> String {
        format(parse_math(s, &parse_formats(None).unwrap(), parse_iso("2026-03-15T10:20:30Z").unwrap().0, up).unwrap())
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
        assert_eq!(m("2024-01-31||+1M", false), "2024-02-29T00:00:00.000Z");
        assert!(parse_math("now-", &[], 0, false).is_err() && parse_math("tuesday", &[Format::Iso], 0, false).is_err());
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
    fn rejects_what_is_not_a_date() {
        for s in ["2024-13-01", "24-01-01", "2024-1-1", "2024-01-01T25:00", "2024-01-01 10:00", "2024-01T10:00", "", "hello"] {
            assert_eq!(parse_iso(s), None, "{s}");
        }
    }
}
