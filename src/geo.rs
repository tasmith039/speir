//! Points on the map: reading them, how far apart they are, and the squares they are in. Distances come out the same as
//! Elasticsearch's to the last digit, because the approximations of sines are Lucene's.
use crate::error::{EsError, Res};
use serde_json::{Map, Value};
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point { pub lat: f64, pub lon: f64 }

/// The map is a grid of 2^32 by 2^32 squares, and a point is kept as the one it's in. These are their sizes in degrees.
/// How far up and down a map of tiles goes.
pub const LAST_TILE: f64 = 85.0511287798066;
pub const LAT: f64 = 180.0 / 4_294_967_296.0;
pub const LON: f64 = 360.0 / 4_294_967_296.0;
/// The number of a degree's square, also beyond the edges of the map.
pub fn row(lat: f64) -> i64 { ((if lat == 90.0 { lat.next_down() } else { lat }) / LAT).floor() as i64 }
pub fn col(lon: f64) -> i64 { ((if lon == 180.0 { lon.next_down() } else { lon }) / LON).floor() as i64 }
impl Point {
    /// As a number: the row in the upper half, and the column in the lower one.
    pub fn code(self) -> i64 { (row(self.lat) << 32) | i64::from(col(self.lon) as i32 as u32) }
    /// The corner of a square.
    pub fn of(code: i64) -> Point { Point { lat: (code >> 32) as f64 * LAT, lon: f64::from(code as i32) * LON } }
    /// Where the square that it's in has its corner.
    pub fn snapped(self) -> Point { Point::of(self.code()) }
    pub fn valid(self) -> bool { self.lat.abs() <= 90.0 && self.lon.abs() <= 180.0 }
    /// What's wrong with one that isn't valid.
    pub fn off_the_map(self, field: &str) -> String {
        let (name, v) = if self.lat.abs() <= 90.0 { ("longitude", self.lon) } else { ("latitude", self.lat) };
        format!("illegal {name} value [{}]{}", crate::numbers::java_number(v), if field.is_empty() { String::new() } else { format!(" for {field}") })
    }
    /// One that's off the map, going on around the world.
    pub fn around(self) -> Point {
        let (mut lat, mut lon) = (self.lat, self.lon);
        let (off, wide) = (lat.abs() > 90.0, lon.abs() > 180.0);
        if off {
            lat = centered(lat, 360.0);
            let over = lat.abs() > 90.0;
            if lat < -90.0 { lat = -180.0 - lat } else if lat > 90.0 { lat = 180.0 - lat }
            // Past a pole, it comes down on the other side.
            if over { lon += 180.0 }
        }
        if wide || lon.abs() > 180.0 { lon = centered(lon, 360.0) }
        Point { lat, lon }
    }
}
/// What's left over, between minus half and half.
pub fn centered(d: f64, m: f64) -> f64 { let mut r = d % m; if r <= 0.0 { r += m } if r > m / 2.0 { r -= m } r }

// ---- distances ----
// After Lucene's SloppyMath, which has its sines and arcsines from Jeff Hain's jodk (Apache License 2.0).

const RADIANS: f64 = 0.017453292519943295;
const EARTH: f64 = 6_371_008.7714;
const TURN: usize = 2048;
const ARCS: usize = 8192;
struct Tables { sin: Vec<f64>, cos: Vec<f64>, asin: Vec<[f64; 5]>, step: (f64, f64), per: f64, arc: f64, arcs: f64 }
static TABLES: LazyLock<Tables> = LazyLock::new(|| {
    let (high, low) = (f64::from_bits(0x3FF9_21FB_5440_0000) * 4.0, f64::from_bits(0x3DD0_B461_1A62_6331) * 4.0);
    let step = (high / TURN as f64, low / TURN as f64);
    let angle = |i: usize| i as f64 * step.0 + i as f64 * step.1;
    let sin = (0..=TURN).map(|i| if i == TURN / 2 || i == TURN { 0.0 } else { libm::sin(angle(i)) }).collect();
    let cos = (0..=TURN).map(|i| if i == TURN / 4 || i == TURN / 4 * 3 { 0.0 } else { libm::cos(angle(i)) }).collect();
    let arc = libm::sin(73.0 * RADIANS) / ARCS as f64;
    let asin = (0..=ARCS).map(|i| {
        let x = i as f64 * arc;
        let inv = 1.0 / (1.0 - x * x);
        let half = inv.sqrt();
        let (v1, v2, v3) = (half * inv, half * inv * inv, half * inv * inv * inv);
        [libm::asin(x), half, (x * v1) * (1.0 / 2.0), ((1.0 + 2.0 * x * x) * v2) * (1.0 / 6.0), ((5.0 + 2.0 * x * (2.0 + x * (5.0 - 2.0 * x))) * v3) * (1.0 / 24.0)]
    }).collect();
    Tables { sin, cos, asin, step, per: 1.0 / (step.0 + step.1), arc: libm::sin(73.0 * RADIANS), arcs: 1.0 / arc }
});
fn cos(a: f64) -> f64 {
    let (t, a) = (&*TABLES, a.abs());
    let mut i = (a * t.per + 0.5) as usize;
    let d = (a - i as f64 * t.step.0) - i as f64 * t.step.1;
    i &= TURN - 1;
    let (c, s) = (t.cos[i], t.sin[i]);
    c + d * (-s + d * (-c * (1.0 / 2.0) + d * (s * (1.0 / 6.0) + d * c * (1.0 / 24.0))))
}
/// Of a number that isn't negative.
fn asin(a: f64) -> f64 {
    let t = &*TABLES;
    if a <= t.arc {
        let i = (a * t.arcs + 0.5) as usize;
        let d = a - i as f64 * (t.arc / ARCS as f64);
        let [v, d1, d2, d3, d4] = t.asin[i];
        return v + d * (d1 + d * (d2 + d * (d3 + d * d4)))
    }
    if a >= 1.0 { return std::f64::consts::FRAC_PI_2 }
    let f = f64::from_bits;
    let z = (1.0 - a) * 0.5;
    let p = z * (f(0x3fc5_5555_5555_5555) + z * (f(0xbfd4_d612_03eb_6f7d) + z * (f(0x3fc9_c155_0e88_4455) + z * (f(0xbfa4_8228_b568_8f3b) + z * (f(0x3f49_efe0_7501_b288) + z * f(0x3f02_3de1_0dfd_f709))))));
    let q = 1.0 + z * (f(0xc003_3a27_1c8a_2d4b) + z * (f(0x4000_2ae5_9c59_8ac8) + z * (f(0xbfe6_066c_1b8d_0159) + z * f(0x3fb3_b8c5_b12e_9282))));
    let s = z.sqrt();
    let r = s + s * (p / q);
    f(0x3FF9_21FB_5444_2D18) - ((r + r) - f(0x3C91_A626_3314_5C07))
}
/// Larger for points that are further apart, but quicker to work out than how far.
fn apart(a: Point, b: Point) -> f64 {
    let (x1, x2) = (a.lat * RADIANS, b.lat * RADIANS);
    let h = (1.0 - cos(x1 - x2)) + cos(x1) * cos(x2) * (1.0 - cos((a.lon - b.lon) * RADIANS));
    f64::from_bits(h.to_bits() & 0xFFFF_FFFF_FFFF_FFF8)
}
fn meters(key: f64) -> f64 { EARTH * 2.0 * asin((key * 0.5).sqrt().min(1.0)) }
/// In metres.
pub fn distance(a: Point, b: Point) -> f64 { meters(apart(a, b)) }
/// The same as if the world were flat.
pub fn flat(a: Point, b: Point) -> f64 {
    let x = (b.lon - a.lon) * RADIANS * libm::cos((a.lat + b.lat) / 2.0 * RADIANS);
    let y = (b.lat - a.lat) * RADIANS;
    (x * x + y * y).sqrt() * EARTH
}
/// Everything within so many metres of a point.
#[derive(Clone, Copy, Debug)]
pub struct Circle { pub at: Point, key: f64, pub radius: f64 }
impl Circle {
    pub fn new(at: Point, radius: f64) -> Self {
        let at = at.snapped();
        let most = meters(f64::MAX);
        if radius >= most { return Circle { at, key: most, radius } }
        // The largest key that's no further than that.
        let (mut low, mut high) = (0i64, f64::MAX.to_bits() as i64);
        while low <= high {
            let middle = low + (high - low) / 2;
            let far = meters(f64::from_bits(middle as u64));
            if far == radius { low = middle; break }
            if far > radius { high = middle - 1 } else { low = middle + 1 }
        }
        Circle { at, key: f64::from_bits(low as u64), radius }
    }
    pub fn has(&self, p: Point) -> bool { apart(p, self.at) <= self.key }
    /// The rows it reaches.
    pub fn rows(&self) -> (i64, i64) {
        let far = self.radius / EARTH / RADIANS + 1e-6;
        (row((self.at.lat - far).max(-90.0)), row((self.at.lat + far).min(90.0)))
    }
}

/// Units of length, by their names, and how many metres each has. The order is that in which Elasticsearch tries them.
const UNITS: [(&[&str], f64); 9] = [(&["in", "inch"], 0.0254), (&["yd", "yards"], 0.9144), (&["ft", "feet"], 0.3048), (&["km", "kilometers"], 1000.0), (&["NM", "nmi", "nauticalmiles"], 1852.0), (&["mm", "millimeters"], 0.001), (&["cm", "centimeters"], 0.01), (&["mi", "miles"], 1609.344), (&["m", "meters"], 1.0)];
pub fn unit(name: &str) -> Res<f64> { UNITS.iter().find(|u| u.0.contains(&name)).map(|u| u.1).ok_or_else(|| EsError::bad(format!("No distance unit match [{name}]"))) }
/// "2km" in metres. A number alone is in `unit`.
pub fn length(v: &Value, unit: f64) -> Res<f64> {
    let s = crate::mapping::plain_text(v).filter(|_| !v.is_boolean()).ok_or_else(|| EsError::parse(format!("a distance must be a number or text, not {v}")))?;
    let (number, unit) = UNITS.iter().flat_map(|(names, size)| names.iter().map(move |n| (n, *size))).find_map(|(n, size)| Some((s.strip_suffix(*n)?, size))).unwrap_or((&s, unit));
    let n: f64 = java_double(number).ok_or_else(|| EsError::new(400, "number_format_exception", format!("For input string: \"{number}\"")))?;
    Ok(if unit == 1.0 { n } else { n * unit })
}
/// A distance in metres, in another unit.
pub fn in_unit(meters: f64, unit: f64) -> f64 { if unit == 1.0 { meters } else { meters / unit } }
/// As Java reads it, where "3d" is a number too.
pub fn java_double(s: &str) -> Option<f64> {
    let s = s.trim();
    if s.to_ascii_lowercase().contains("inf") { return None }
    s.parse().ok().or_else(|| s.strip_suffix(['d', 'D', 'f', 'F']).filter(|s| s.ends_with(|c: char| c.is_ascii_digit() || c == '.'))?.parse().ok())
}

// ---- reading ----

/// Which corner of its square a geohash stands for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Corner { BottomLeft, TopLeft, TopRight, BottomRight }

fn bad(why: impl Into<String>) -> EsError { EsError::new(400, "parse_exception", why) }
/// A point in one of the ways to write them: an object, "lat,lon", a geohash, WKT, or [lon, lat].
pub fn point(v: &Value, height: bool) -> Res<Point> { corner(v, height, Corner::BottomLeft) }
pub fn corner(v: &Value, height: bool, corner: Corner) -> Res<Point> {
    let high = |z: f64| if height { Ok(()) } else { Err(bad(format!("Exception parsing coordinates: found Z value [{}] but [ignore_z_value] parameter is [false]", crate::numbers::java_number(z)))) };
    let list = |a: &[Value]| -> Res<Point> {
        if a.len() > 3 { return Err(bad("geo_point expected")) }
        let n = a.iter().map(|v| v.as_f64().ok_or_else(|| bad("numeric value expected"))).collect::<Res<Vec<f64>>>()?;
        if let Some(z) = n.get(2) { high(*z)? }
        match n[..] { [lon, lat, ..] => Ok(Point { lat, lon }), _ => Err(EsError::bad("a point needs a longitude and a latitude")) }
    };
    match v {
        Value::Object(o) => {
            if let Some(k) = o.keys().find(|k| !["lon", "lat", "z", "type", "coordinates"].contains(&k.as_str())) { return Err(bad(format!("field [{k}] not supported - must be one of: lon, lat, z, type, coordinates"))) }
            let number = |k: &str, name: &str| -> Res<Option<f64>> {
                match o.get(k) { None => Ok(None), Some(Value::Number(n)) => Ok(n.as_f64()), Some(Value::String(s)) => java_double(s).map(Some).ok_or_else(|| bad(format!("[{name}] must be a valid double value"))), Some(_) => Err(bad(format!("{name} must be a number"))) }
            };
            if o.contains_key("type") || o.contains_key("coordinates") {
                if let Some(k) = ["lat", "lon", "z"].iter().find(|k| o.contains_key(**k)) { return Err(bad(format!("field [{k}] can't stand beside [type] and [coordinates]"))) }
                let kind = o.get("type").ok_or_else(|| bad("Required [type]"))?;
                let at = o.get("coordinates").ok_or_else(|| bad("Required [coordinates]"))?;
                if !kind.as_str().is_some_and(|k| k.eq_ignore_ascii_case("point")) { return Err(bad("[type] for geo_point can only be 'Point'")) }
                return list(at.as_array().ok_or_else(|| bad("coordinates must be an array"))?)
            }
            if o.is_empty() { return Err(bad("field must be either lat/lon, geohash string or type/coordinates")) }
            if let Some(z) = number("z", "z")? { high(z)? }
            match (number("lat", "latitude")?, number("lon", "longitude")?) { (Some(lat), Some(lon)) => Ok(Point { lat, lon }), (None, _) => Err(bad("Required [lat]")), _ => Err(bad("Required [lon]")) }
        }
        Value::Array(a) => list(a),
        Value::String(s) => {
            if s.to_lowercase().contains("point") {
                return match crate::shapes::wkt(s).map_err(|e| bad(e.reason))? { crate::shapes::Shape::Point(p) => { if let Some(z) = p.z { high(z)? } Ok(Point { lat: p.y, lon: p.x }) } _ => Err(bad("[geo_point] supports only POINT among WKT primitives")) }
            }
            if s.contains(',') {
                let parts: Vec<&str> = s.split(',').collect();
                if parts.len() > 3 { return Err(bad(format!("failed to parse [{s}], expected 2 or 3 coordinates but found: [{}]", parts.len()))) }
                let number = |i: usize, name: &str| java_double(parts[i]).ok_or_else(|| bad(format!("{name} must be a number")));
                let p = Point { lat: number(0, "latitude")?, lon: number(1, "longitude")? };
                if parts.len() > 2 { high(java_double(parts[2]).ok_or_else(|| EsError::doc(format!("For input string: \"{}\"", parts[2])))?)? }
                return Ok(p)
            }
            let (low, high) = hash_bounds(s)?;
            Ok(match corner { Corner::BottomLeft => low, Corner::TopLeft => Point { lat: high.lat, lon: low.lon }, Corner::TopRight => high, Corner::BottomRight => Point { lat: low.lat, lon: high.lon } })
        }
        _ => Err(bad("geo_point expected")),
    }
}
/// The points in a field of a record. `Ok(None)` is one that's null.
pub fn points(v: &Value, height: bool) -> Vec<Res<Option<Point>>> {
    let one = |v: &Value| if v.is_null() { Ok(None) } else { point(v, height).map(Some) };
    match v {
        Value::Array(a) if !a.first().is_some_and(Value::is_number) => a.iter().map(one).collect(),
        // The second number can be text, only here.
        Value::Array(a) if let Some(Value::String(s)) = a.get(1) => {
            let mut a = a.clone();
            let Ok(n) = s.trim().parse::<f64>() else { return vec![Err(EsError::doc(format!("failed to parse: For input string: \"{s}\"")))] };
            a[1] = serde_json::json!(n);
            vec![one(&Value::Array(a))]
        }
        v => vec![one(v)],
    }
}

/// What to do with a point in a query that's not on the map.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Strict { Yes, Coerce, Ignore }
impl Strict {
    pub fn parse(o: &Map<String, Value>) -> Res<Strict> {
        match o.get("validation_method").filter(|v| !v.is_null()).map(|v| v.as_str().unwrap_or_default().to_uppercase()).as_deref() {
            None | Some("STRICT") => Ok(Strict::Yes), Some("COERCE") => Ok(Strict::Coerce), Some("IGNORE_MALFORMED") => Ok(Strict::Ignore),
            Some(m) => Err(EsError::bad(format!("operator needs to be either [COERCE, IGNORE_MALFORMED, STRICT], but not [{}]", m.to_lowercase()))),
        }
    }
}

// ---- squares with a name ----

const LETTERS: &[u8; 32] = b"0123456789bcdefghjkmnpqrstuvwxyz";
/// The rows and columns of a square, the last ones included.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Square { pub low: (i64, i64), pub high: (i64, i64) }

/// A point's geohash, with 12 letters, as a number.
pub fn hash_code(code: i64) -> u64 {
    let flip = |v: i32| u64::from(v as u32 ^ 0x8000_0000);
    let (lat, lon) = (flip((code >> 32) as i32), flip(code as i32));
    let spread = |mut v: u64| { for (shift, mask) in [(16, 0x0000_FFFF_0000_FFFFu64), (8, 0x00FF_00FF_00FF_00FF), (4, 0x0F0F_0F0F_0F0F_0F0F), (2, 0x3333_3333_3333_3333), (1, 0x5555_5555_5555_5555)] { v = (v | (v << shift)) & mask } v };
    (spread(lat) | spread(lon) << 1) >> 4
}
/// The first letters of a geohash.
pub fn hash_text(hash: u64, letters: usize) -> String { (0..letters).map(|i| LETTERS[(hash >> (55 - 5 * i)) as usize & 31] as char).collect() }
pub fn hash_square(s: &str) -> Res<Square> {
    if s.is_empty() { return Err(bad("empty geohash")) }
    let (mut code, mut n) = (0u64, 0);
    for c in s.chars() {
        let i = LETTERS.iter().position(|l| *l as char == c).ok_or_else(|| bad(format!("unsupported symbol [{c}] in geohash [{s}]")))?;
        if n < 12 { code |= (i as u64) << (59 - 5 * n); n += 1 }
    }
    // The first bit is one of the longitude.
    let gather = |v: u64| (0..32).fold(0i64, |out, i| out | (((v >> (2 * i)) & 1) as i64) << i);
    let (lat, lon) = (gather(code) - (1 << 31), gather(code >> 1) - (1 << 31));
    let bits = 5 * n;
    let size = |bits: usize| (1i64 << (32 - bits)) - 1;
    Ok(Square { low: (lat, lon), high: (lat + size(bits / 2), lon + size(bits - bits / 2)) })
}
fn hash_bounds(s: &str) -> Res<(Point, Point)> {
    let q = hash_square(s)?;
    Ok((Point { lat: q.low.0 as f64 * LAT, lon: q.low.1 as f64 * LON }, Point { lat: (q.high.0 + 1) as f64 * LAT, lon: (q.high.1 + 1) as f64 * LON }))
}
/// How many letters a geohash needs for its squares to be no larger than so many metres.
pub fn hash_letters(meters: f64) -> usize {
    if meters == 0.0 { return 12 }
    let (equator, pole) = (2.0 * std::f64::consts::PI * 6_378_137.0, std::f64::consts::PI * 6_356_752.314_245);
    let ratio = 1.0 + pole / equator;
    let width = (meters * meters / (ratio * ratio)).sqrt();
    let part = (equator / width).ceil();
    let bits = (64 - (part as u64).leading_zeros()) as usize;
    let (full, left) = (bits / 5, bits % 5);
    full + usize::from(left > 0) + full + usize::from(left > 3)
}

/// The tile of a map that a point is in: its column and row, of `1 << zoom` each.
pub fn tile(p: Point, zoom: u32) -> (u32, u32) {
    let tiles = f64::from(1u32 << zoom);
    let clip = |v: f64| if v < 0.0 { 0 } else if v >= tiles { tiles as u32 - 1 } else { v as u32 };
    let x = if p.lon == -180.0 { 0 } else { clip(((p.lon + 180.0) / 360.0 * tiles).floor()) };
    let sin = cos(std::f64::consts::FRAC_PI_2 - p.lat * RADIANS);
    let y = (0.5 - ((1.0 + sin) / (1.0 - sin)).ln() / (4.0 * std::f64::consts::PI)) * tiles;
    (x, clip(y.floor()))
}
/// The left side of a column of tiles, and the upper side of a row.
pub fn tile_west(x: u32, zoom: u32) -> f64 { f64::from(x) / f64::from(1u32 << zoom) * 360.0 - 180.0 }
pub fn tile_north(y: u32, zoom: u32) -> f64 { (std::f64::consts::PI - 2.0 * std::f64::consts::PI * f64::from(y) / f64::from(1u32 << zoom)).sinh().atan().to_degrees() }
pub fn tile_square(x: u32, y: u32, zoom: u32) -> Square {
    // The first column and the first row that's in it: rows go up, and tiles go down.
    let find = |mut low: i64, mut high: i64, is: &dyn Fn(i64) -> bool| { while low < high { let m = (low + high).div_euclid(2); if is(m) { high = m } else { low = m + 1 } } low };
    let (least, most) = (i64::from(i32::MIN), i64::from(i32::MAX) + 1);
    let at_col = |c: i64| tile(Point { lat: 0.0, lon: c as f64 * LON }, zoom).0;
    let at_row = |r: i64| tile(Point { lat: r as f64 * LAT, lon: 0.0 }, zoom).1;
    let (left, right) = (find(least, most, &|c| at_col(c) >= x), find(least, most, &|c| at_col(c) > x));
    let (bottom, top) = (find(least, most, &|r| at_row(r) <= y), find(least, most, &|r| at_row(r) < y));
    Square { low: (bottom, left), high: (top - 1, right - 1) }
}
/// "zoom/x/y"
pub fn tile_name(s: &str) -> Res<(u32, u32, u32)> {
    let wrong = || EsError::bad(format!("Invalid geotile_grid hash string of {s}. Must be three integers in a form \"zoom/x/y\"."));
    let n = s.split('/').map(|p| p.parse::<u32>().map_err(|_| wrong())).collect::<Res<Vec<_>>>()?;
    let [zoom, x, y] = n[..] else { return Err(wrong()) };
    if zoom > 29 { return Err(EsError::bad(format!("Invalid geotile_grid precision of {zoom}. Must be between 0 and 29."))) }
    if x >= 1 << zoom || y >= 1 << zoom { return Err(EsError::bad(format!("Zoom/X/Y combination is not valid: {s}"))) }
    Ok((zoom, x, y))
}

/// A box from a request, with the names of its corners or sides.
#[derive(Clone, Copy, Debug)]
pub struct Bounds { pub top: f64, pub left: f64, pub bottom: f64, pub right: f64 }
impl Bounds {
    pub const KEYS: [&'static str; 9] = ["top_left", "bottom_right", "top_right", "bottom_left", "top", "left", "bottom", "right", "wkt"];
    pub fn parse(v: &Value) -> Res<Bounds> {
        let wrong = |why: String| bad(format!("failed to parse bounding box. {why}"));
        let o = v.as_object().ok_or_else(|| wrong("expected an object".into()))?;
        if let Some(k) = o.keys().find(|k| !Self::KEYS.contains(&k.as_str())) { return Err(wrong(format!("unexpected field [{k}]"))) }
        if let Some(w) = o.get("wkt") {
            return match crate::shapes::wkt(w.as_str().unwrap_or_default()).map_err(|e| bad(e.reason))? { crate::shapes::Shape::Box([left, top, right, bottom]) => Ok(Bounds { top, left, bottom, right }), s => Err(bad(format!("failed to parse WKT bounding box. [{}] found. expected [ENVELOPE]", s.name().to_uppercase()))) }
        }
        let mut b = Bounds { top: f64::NAN, left: f64::NAN, bottom: f64::NAN, right: f64::NAN };
        for (k, v) in o {
            let number = || v.as_f64().or_else(|| v.as_str().and_then(java_double)).ok_or_else(|| wrong(format!("[{k}] must be a number")));
            match k.as_str() {
                "top" => b.top = number()?, "left" => b.left = number()?, "bottom" => b.bottom = number()?, "right" => b.right = number()?,
                "top_left" => { let p = corner(v, true, Corner::TopLeft)?; (b.top, b.left) = (p.lat, p.lon) }
                "bottom_right" => { let p = corner(v, true, Corner::BottomRight)?; (b.bottom, b.right) = (p.lat, p.lon) }
                "top_right" => { let p = corner(v, true, Corner::TopRight)?; (b.top, b.right) = (p.lat, p.lon) }
                _ => { let p = corner(v, true, Corner::BottomLeft)?; (b.bottom, b.left) = (p.lat, p.lon) }
            }
        }
        Ok(b)
    }
    pub fn corners(&self) -> [Point; 2] { [Point { lat: self.top, lon: self.left }, Point { lat: self.bottom, lon: self.right }] }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn distances() {
        // As Elasticsearch gives them.
        let from = Point { lat: 52.37, lon: 4.9 };
        let to = Point { lat: 52.369219, lon: 4.901618 }.snapped();
        assert_eq!(distance(from, to), 140.02937506748194);
        assert_eq!(in_unit(flat(from, to), unit("mi").unwrap()), 0.08701022052624745);
        assert_eq!(length(&json!("2 kilometers"), 1.0).unwrap(), 2000.0);
        assert_eq!(length(&json!("3"), 1609.344).unwrap(), 3.0 * 1609.344);
        assert!(length(&json!("2KM"), 1.0).is_err() && unit("zz").is_err());
        let c = Circle::new(from, 141.0);
        assert!(c.has(to) && !Circle::new(from, 140.0).has(to));
        // The other side of the world.
        let sydney = Point { lat: -33.8688, lon: 151.2093 };
        assert!(Circle::new(from, 17e6).has(sydney) && !Circle::new(from, 16e6).has(sydney));
    }
    #[test]
    fn reading() {
        let p = |v: Value| point(&v, true).map(|p| (p.lat, p.lon));
        for v in [json!({"lat": 1, "lon": "2"}), json!("1,2"), json!([2, 1]), json!("POINT (2 1)"), json!({"type": "point", "coordinates": [2, 1, 3]})] { assert_eq!(p(v.clone()).unwrap(), (1.0, 2.0), "{v}") }
        assert_eq!(p(json!("u173")).unwrap(), (52.20703125, 4.5703125));
        for v in [json!({"lat": 1}), json!("x,y"), json!("!!"), json!(5), json!([1]), json!({"geohash": "u1"}), json!("")] { assert!(p(v.clone()).is_err(), "{v}") }
        let around = |lat, lon| { let p = Point { lat, lon }.around(); (p.lat, p.lon) };
        assert_eq!([around(95.0, 1.0), around(0.0, -540.0), around(91.0, 5.0), around(5.0, 200.0)], [(85.0, -179.0), (0.0, 180.0), (89.0, -175.0), (5.0, -160.0)]);
    }
    #[test]
    fn squares() {
        let at = Point { lat: 52.374081, lon: 4.912350 };
        assert_eq!(hash_text(hash_code(at.code()), 12), "u173zy3j4h3d");
        assert_eq!(hash_text(hash_code(Point { lat: 90.0, lon: 180.0 }.code()), 5), "zzzzz");
        let q = hash_square("u173").unwrap();
        assert!(q.low.0 <= row(at.lat) && row(at.lat) <= q.high.0 && q.low.1 <= col(at.lon) && col(at.lon) <= q.high.1);
        assert_eq!((tile(at.snapped(), 8), tile(at.snapped(), 0), tile(at.snapped(), 29)), ((131, 84), (0, 0), (275_761_283, 176_426_620)));
        let t = tile_square(131, 84, 8);
        assert!(t.low.0 <= row(at.lat) && row(at.lat) <= t.high.0 && t.low.1 <= col(at.lon) && col(at.lon) <= t.high.1);
        assert_eq!(tile_square(0, 0, 0), Square { low: (i32::MIN.into(), i32::MIN.into()), high: (i32::MAX.into(), i32::MAX.into()) });
        assert_eq!([0.0, 0.1, 1000.0, 5000.0, 20_000.0, 100_000.0, 1e6, 2e6, 1e8].map(hash_letters), [12, 12, 7, 6, 5, 4, 3, 2, 1]);
        assert!(tile_name("8/1").is_err() && tile_name("1/2/0").is_err());
    }
}
