//! `dense_vector` fields: lists of numbers that say what a text or a picture is about, and finding the nearest ones.
//!
//! Each vector is kept twice: as whole numbers from -127 to 127, a byte each, and as it was sent. A search goes through
//! all of the small ones, which says how near each could be at best, and only looks at the full one when that's near
//! enough to matter. So it needs no graph in memory, and what it finds are the nearest ones, not just near ones.
use crate::error::{EsError, Res, token};
use crate::fields::single;
use crate::look::{Look, See};
use crate::mapping::{self, FieldDef, Mapping};
use crate::nested::{Objects, Test};
use crate::search::Matches;
use base64::Engine;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig, general_purpose::STANDARD};
use serde_json::{Map, Value, json};
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use std::fmt::Debug;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};
use tantivy::columnar::Column;
use tantivy::directory::OwnedBytes;
use tantivy::index::SegmentId;
use tantivy::query::{EmptyScorer, EnableScoring, Explanation, Query, Scorer, Weight};
use tantivy::{DocAddress, DocId, DocSet, Score, Searcher, SegmentReader, TERMINATED};

/// What each number of a vector is: a decimal of 32 bits or of 16, a byte, or eight bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Element { Float, Half, Byte, Bit }
/// Base64 as Java reads it: with or without the `=` at the end, and whatever the last bits are.
const LENIENT: GeneralPurpose = GeneralPurpose::new(&alphabet::STANDARD, GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent).with_decode_allow_trailing_bits(true));

/// How two vectors are compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Like { Cosine, Dot, L2, Inner }
/// Which vectors a field has. `dims` is 0 until the first record says how long they are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Space { pub dims: usize, pub element: Element, pub like: Like, pub indexed: bool, pub flat: Flat }
/// Whether Elasticsearch would go through all of the vectors for a `knn` query. If so, everything with a vector matches it,
/// however many it asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flat { No, Yes, /** Unless it finds more than it needs with fewer bits, and then looks again. */ Unless { again: bool } }

impl Element {
    pub const NAMES: [&str; 4] = ["byte", "float", "bit", "bfloat16"];
    pub fn named(s: &str) -> Option<Self> { Some(match s { "float" => Element::Float, "bfloat16" => Element::Half, "byte" => Element::Byte, "bit" => Element::Bit, _ => return None }) }
    fn name(self) -> &'static str { match self { Element::Float => "float", Element::Half => "bfloat16", Element::Byte => "byte", Element::Bit => "bit" } }
    pub fn whole(self) -> bool { matches!(self, Element::Byte | Element::Bit) }
}
impl Like {
    pub const NAMES: [&str; 4] = ["l2_norm", "cosine", "dot_product", "max_inner_product"];
    fn name(self) -> &'static str { match self { Like::Cosine => "cosine", Like::Dot => "dot_product", Like::L2 => "l2_norm", Like::Inner => "max_inner_product" } }
    pub fn named(s: &str) -> Option<Self> { Some(match s { "cosine" => Like::Cosine, "dot_product" => Like::Dot, "l2_norm" => Like::L2, "max_inner_product" => Like::Inner, _ => return None }) }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Vector { Floats(Vec<f32>), Bytes(Vec<i8>) }
impl Vector {
    pub fn len(&self) -> usize { match self { Vector::Floats(v) => v.len(), Vector::Bytes(v) => v.len() } }
    pub fn json(&self) -> Value { match self { Vector::Floats(v) => v.iter().map(|x| single(*x)).collect(), Vector::Bytes(v) => json!(v) } }
    /// As base64, with the first byte of each number first.
    pub fn text(&self) -> String {
        STANDARD.encode(match self {
            Vector::Floats(v) => v.iter().flat_map(|x| x.to_be_bytes()).collect::<Vec<u8>>(),
            Vector::Bytes(v) => v.iter().map(|b| *b as u8).collect(),
        })
    }
    /// The first few numbers, for a message.
    fn preview(&self) -> String {
        let (shown, n): (Vec<String>, usize) = match self { Vector::Floats(v) => (v.iter().take(5).map(|x| crate::numbers::java_single(*x)).collect(), v.len()), Vector::Bytes(v) => (v.iter().take(5).map(i8::to_string).collect(), v.len()) };
        format!("Preview of invalid vector: [{}{}]", shown.join(", "), if n > 5 { ", ..." } else { "" })
    }
}
/// A decimal of 32 bits as the nearest one of 16.
fn half(v: f32) -> u16 {
    let bits = v.to_bits();
    let (kept, rest) = ((bits >> 16) as u16, bits & 0xffff);
    if rest > 0x8000 || rest == 0x8000 && kept & 1 == 1 { kept + 1 } else { kept }
}
fn whole(v: u16) -> f32 { f32::from_bits(u32::from(v) << 16) }

/// Something about each pair of numbers, added up. Eight at a time, which a processor can do at once.
fn added(a: &[f32], b: &[f32], each: impl Fn(f64, f64) -> f64) -> f64 {
    let (x, y) = (a.chunks_exact(8), b.chunks_exact(8));
    let rest: f64 = x.remainder().iter().zip(y.remainder()).map(|(a, b)| each(f64::from(*a), f64::from(*b))).sum();
    let mut sums = [0f64; 8];
    for (a, b) in x.zip(y) { for i in 0..8 { sums[i] += each(f64::from(a[i]), f64::from(b[i])) } }
    sums.iter().sum::<f64>() + rest
}
pub fn dot(a: &[f32], b: &[f32]) -> f64 { added(a, b, |a, b| a * b) }

/// What's wrong with a vector that isn't about how it's written.
#[derive(Debug)]
pub enum Wrong { Parse(String), Dims(usize), Value(String) }

impl Space {
    /// What a field's definition says, once `definition` has been over it.
    pub fn of(def: &Value) -> Self {
        let element = def["element_type"].as_str().and_then(Element::named).unwrap_or(Element::Float);
        let like = def["similarity"].as_str().and_then(Like::named).unwrap_or(if element == Element::Bit { Like::L2 } else { Like::Cosine });
        let options = &def["index_options"];
        let flat = match options["type"].as_str() { Some("flat") => Flat::Yes, Some(t) if t.ends_with("_flat") => Flat::Unless { again: options["rescore_vector"]["oversample"].as_f64().is_some_and(|n| n > 0.0) }, _ => Flat::No };
        Space { dims: def["dims"].as_u64().unwrap_or(0) as usize, element, like, indexed: def["index"] != false, flat }
    }
    /// Whether everything with a vector matches a `knn` query, which may say for itself whether to look again.
    pub fn takes_all(&self, again: Option<bool>) -> bool { match self.flat { Flat::No => false, Flat::Yes => true, Flat::Unless { again: usual } => !again.unwrap_or(usual) } }
    pub fn has_decimals(&self) -> bool { !self.element.whole() }
    /// How many numbers a vector has in JSON.
    pub fn len(&self) -> usize { if self.element == Element::Bit { self.dims / 8 } else { self.dims } }

    /// A vector as a record or a query has it. `texts` says whether numbers may be written as text, as in a query.
    pub fn read(&self, v: &Value, texts: bool) -> Result<Vector, Wrong> {
        let list = match v {
            Value::Array(a) => a,
            Value::String(s) => return self.decode(s, texts),
            Value::Object(_) => return Err(Wrong::Parse("Expected text but found START_OBJECT".into())),
            v => return Err(Wrong::Parse(format!("Unsupported type [{}] for provided value [{v}]", token(v)))),
        };
        let numbers = list.iter().map(|v| match v {
            Value::Number(n) => Ok(n.as_f64().unwrap_or(f64::NAN)),
            Value::String(s) if texts && let Ok(n) = s.trim().parse::<f64>() => Ok(n),
            v => Err(Wrong::Parse(format!("Failed to parse object: expecting token of type [VALUE_NUMBER] but found [{}]", token(v)))),
        }).collect::<Result<Vec<f64>, _>>()?;
        let out = if self.element.whole() {
            // A query's are decimals to begin with, and it says what they all are.
            let shown = |n: f64| if texts { format!("{n:?}") } else { n.to_string() };
            let all = || if texts { format!(" {}", Vector::Floats(numbers.iter().map(|n| *n as f32).collect()).preview()) } else { String::new() };
            Vector::Bytes(numbers.iter().enumerate().map(|(i, n)| {
                if n.fract() != 0.0 { return Err(Wrong::Value(format!("element_type [{}] vectors only support non-decimal values but found decimal value [{n:?}] at dim [{i}];{}", self.element.name(), all()))) }
                if !(-128.0..=127.0).contains(n) { return Err(Wrong::Value(format!("element_type [{}] vectors only support integers between [-128, 127] but found [{}] at dim [{i}];{}", self.element.name(), shown(*n), all()))) }
                Ok(*n as i8)
            }).collect::<Result<_, _>>()?)
        } else { Vector::Floats(numbers.into_iter().map(|n| n as f32).collect()) };
        let n = list.len();
        if self.dims > 0 && n != self.len() || n == 0 { return Err(Wrong::Dims(if self.element == Element::Bit { n * 8 } else { n })) }
        self.check(out, texts)
    }
    /// A vector written as text: base64, or for bytes also two letters for each. A query can have bytes for any field.
    fn decode(&self, s: &str, asked: bool) -> Result<Vector, Wrong> {
        let (n, bad) = (self.len(), |why: String| Err(Wrong::Parse(format!("failed to decode vector: {why}"))));
        let hex = |s: &str| -> Option<Vec<u8>> { if !s.is_ascii() || s.len() % 2 != 0 { return None } (0..s.len() / 2).map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()).collect() };
        let bytes = |b: Vec<u8>| Vector::Bytes(b.into_iter().map(|b| b as i8).collect());
        let pairs = hex(s).filter(|b| !b.is_empty() && (asked || self.element.whole()));
        if let Some(b) = pairs.clone().filter(|b| b.len() == n || n == 0 && self.element.whole()) { return self.check(if self.element.whole() { bytes(b) } else { Vector::Floats(b.into_iter().map(|b| f32::from(b as i8)).collect()) }, asked) }
        let other = |b: &[u8]| format!("hex-decoded vector has a different number of dimensions [{}] than the expected [{}]", if self.element == Element::Bit { b.len() * 8 } else { b.len() }, self.dims);
        let read = LENIENT.decode(s);
        // Bits that aren't as many as they should be as pairs of letters can still be so as base64.
        if self.element == Element::Bit && n > 0 && let Some(b) = &pairs && read.as_ref().map_or(0, Vec::len) != n { return bad(other(b)) }
        let Ok(read) = read else { return bad(if self.element.whole() { "value must be a valid base64 or hex string" } else { "value must be a valid base64 string" }.into()) };
        let size = read.len();
        let why = |why: String| bad(pairs.as_deref().map_or(why, other));
        if self.element.whole() {
            if size != n && n > 0 || size == 0 { return why(format!("Base64 decoded vector byte length [{size}] does not match the expected length of [{n}] for dimension count [{}]", self.dims)) }
            return self.check(bytes(read), asked);
        }
        if n > 0 && size != n * 4 && size != n * 2 || size == 0 || n == 0 && size % 4 != 0 { return why(format!("Base64 decoded vector byte length [{size}] does not match the expected length of [{}] or [{}] for dimension count [{n}]", n * 4, n * 2)) }
        self.check(Vector::Floats(if n > 0 && size == n * 2 { read.chunks_exact(2).map(|b| whole(u16::from_be_bytes([b[0], b[1]]))).collect() } else { read.chunks_exact(4).map(|b| f32::from_be_bytes([b[0], b[1], b[2], b[3]])).collect() }), asked)
    }
    /// Whether vectors like this can be compared with others.
    fn check(&self, v: Vector, asked: bool) -> Result<Vector, Wrong> {
        let zero = |v: &Vector| Wrong::Value(format!("The [cosine] similarity does not support vectors with zero magnitude. {}", v.preview()));
        let Vector::Floats(f) = &v else { return if self.indexed && self.like == Like::Cosine && self.element == Element::Byte && matches!(&v, Vector::Bytes(b) if b.iter().all(|x| *x == 0)) { Err(zero(&v)) } else { Ok(v) } };
        if let Some(i) = f.iter().position(|x| !x.is_finite()) {
            let (what, x) = if f[i].is_nan() { ("NaN", "NaN") } else if f[i] > 0.0 { ("infinite", "Infinity") } else { ("infinite", "-Infinity") };
            return Err(Wrong::Value(format!("element_type [{}] vectors do not support {what} values but found [{x}] at dim [{i}]; {}", self.element.name(), v.preview())));
        }
        if !self.indexed && asked { return Ok(v) }
        let size = dot(f, f) as f32;
        match self.like {
            like if !size.is_finite() && (!asked || matches!(like, Like::Cosine | Like::Dot)) => Err(Wrong::Value(format!("NaN or Infinite magnitude detected, this usually means the vector values are too extreme to fit within a float. {}", v.preview()))),
            _ if !self.indexed => Ok(v),
            Like::Cosine if size == 0.0 => Err(zero(&v)),
            Like::Dot if (size - 1.0).abs() > self.slack() => Err(Wrong::Value(format!("The [dot_product] similarity can only be used with unit-length vectors. {}", v.preview()))),
            _ => Ok(v),
        }
    }

    /// How many words of 8 bytes a vector takes in the first slot, before its numbers.
    fn head(&self) -> usize { if self.element.whole() { 2 } else { 4 } }
    fn words(&self) -> usize { self.head() + self.len().div_ceil(8) }
    fn full_words(&self) -> usize { 2 + self.dims.div_ceil(if self.element == Element::Half { 4 } else { 2 }) }
    /// Whether Elasticsearch takes a vector to be of length 1, and leaves out its length: when it's compared by the angle, and
    /// that's nearly so. `long` is the square of it.
    fn is_unit(&self, long: f64) -> bool { self.like == Like::Cosine && self.indexed && !self.element.whole() && (long as f32 - 1.0).abs() < self.slack() }
    /// How far the square of a length may be from 1 to be taken as that.
    fn slack(&self) -> f32 { if self.element == Element::Half { 0.02 } else { 1e-3 } }
    /// Whether what's kept is of length 1, and its real length beside it. Elasticsearch only does that where it shows.
    fn made_unit(&self) -> bool { self.element == Element::Half && self.like == Like::Cosine && self.indexed }

    /// What to put in the two slots. The first two words are the largest and the smallest number there are, so that
    /// Tantivy finds nothing to gain by packing them, and they can be read as they are: see `Words`.
    pub fn store(&self, v: &Vector) -> (Vec<u64>, Vec<u64>) {
        let pack = |b: &mut dyn Iterator<Item = u8>, out: &mut Vec<u64>| loop {
            let mut word = [0u8; 8];
            let n = word.iter_mut().zip(&mut *b).map(|(w, b)| *w = b).count();
            if n > 0 { out.push(u64::from_le_bytes(word)) }
            if n < 8 { break }
        };
        let mut small = vec![u64::MAX, 0];
        match v {
            Vector::Bytes(b) => { pack(&mut b.iter().map(|b| *b as u8), &mut small); (small, vec![]) }
            Vector::Floats(f) => {
                let long = if self.is_unit(dot(f, f)) { 1.0 } else { dot(f, f).sqrt() };
                let unit: Vec<f32>;
                let f = if self.made_unit() { unit = f.iter().map(|x| whole(half((f64::from(*x) / long) as f32))).collect(); &unit } else if self.element == Element::Half { unit = f.iter().map(|x| whole(half(*x))).collect(); &unit } else { f };
                let step = f.iter().fold(0f32, |m, x| m.max(x.abs())) / 127.0;
                let codes: Vec<i8> = f.iter().map(|x| if step > 0.0 { (x / step).round().clamp(-127.0, 127.0) as i8 } else { 0 }).collect();
                let off = f.iter().zip(&codes).map(|(x, c)| (f64::from(*x) - f64::from(step) * f64::from(*c)).powi(2)).sum::<f64>().sqrt();
                // Rounded up, as what's skipped depends on it.
                let off = (off * 1.000_001) as f32;
                small.push(u64::from(step.to_bits()) | u64::from(off.next_up().to_bits()) << 32);
                small.push(u64::from((dot(f, f).sqrt() as f32).to_bits()) | u64::from((long as f32).to_bits()) << 32);
                pack(&mut codes.iter().map(|c| *c as u8), &mut small);
                let mut full = vec![u64::MAX, 0];
                if self.element == Element::Half { pack(&mut f.iter().flat_map(|x| half(*x).to_le_bytes()), &mut full) } else { pack(&mut f.iter().flat_map(|x| x.to_le_bytes()), &mut full) }
                (small, full)
            }
        }
    }

    /// What there is of a vector once it's stored: fewer digits, for some.
    pub fn kept(&self, v: Vector) -> Vector {
        match v {
            Vector::Floats(f) if self.element == Element::Half => { let long = if self.made_unit() && !self.is_unit(dot(&f, &f)) { dot(&f, &f).sqrt() } else { 1.0 }; Vector::Floats(f.iter().map(|x| whole(half((f64::from(*x) / long) as f32)) * long as f32).collect()) }
            v => v,
        }
    }
    /// How many of a column's values the largest of its vectors take.
    pub fn most_words(&self) -> usize { if self.has_decimals() { self.words().max(self.full_words()) } else { self.words() } }

    /// What a similarity that a request gives as the least comes to as a score.
    pub fn least(&self, s: f32) -> f32 {
        match (self.element, self.like) {
            (Element::Bit, _) => (self.dims as f32 - s) / self.dims as f32,
            (Element::Byte, Like::Dot) => 0.5 + s / (self.dims * (1 << 15)) as f32,
            (_, Like::L2) => 1.0 / (1.0 + s * s),
            (_, Like::Inner) => inner(s),
            _ => (1.0 + s) / 2.0,
        }
    }
}
fn inner(dot: f32) -> f32 { if dot < 0.0 { 1.0 / (1.0 - dot) } else { dot + 1.0 } }

/// A column's values as bytes. Where Tantivy kept them as they are, they are read from the file without copying.
pub struct Words { column: Column<u64>, plain: Option<OwnedBytes> }
impl Words {
    fn open(reader: &SegmentReader, slot: &str) -> tantivy::Result<Option<Self>> {
        let fast = reader.fast_fields();
        let Some(column) = fast.column_opt::<u64>(slot)? else { return Ok(None) };
        let plain = match fast.dynamic_column_handles(slot)?.first() { Some(h) => plain(h.file_slice().read_bytes()?, &column), None => None };
        Ok(Some(Words { column, plain }))
    }
    fn get<'b>(&'b self, rows: Range<u32>, room: &'b mut Vec<u8>) -> &'b [u8] {
        if let Some(b) = &self.plain { return &b[rows.start as usize * 8..rows.end as usize * 8] }
        room.clear();
        for r in rows { room.extend(self.column.values.get_val(r).to_le_bytes()) }
        room
    }
    /// The files are opened as something to be read here and there. This is for reading all of it.
    fn read_ahead(&self) {
        #[cfg(unix)]
        if let Some(b) = &self.plain {
            let page = 1 << 16;
            let (from, to) = ((b.as_ptr() as usize).next_multiple_of(page), (b.as_ptr() as usize + b.len()) / page * page);
            // Only advice: nothing changes when it isn't taken.
            if to > from { unsafe { libc::madvise(from as *mut libc::c_void, to - from, libc::MADV_NORMAL); } }
        }
    }
}
/// The values in a column's file, if they are there one after the other, 8 bytes each. See `serialize_column_mappable_to_u64`
/// in tantivy-columnar for how it's laid out: how records map to values, the values, and the length of the first part.
fn plain(file: OwnedBytes, column: &Column<u64>) -> Option<OwnedBytes> {
    let n = column.values.num_vals();
    let end = file.len().checked_sub(4)?;
    let mut at = u32::from_le_bytes(file[end..].try_into().ok()?) as usize;
    if n == 0 || *file.get(at)? != 0 { return None }
    at += 1;
    // The smallest value, what they can all be divided by, the largest, and how many there are.
    for want in [0, 1, u64::MAX, u64::from(n)] {
        let (mut v, mut shift) = (0u64, 0);
        loop { let b = *file.get(at)?; at += 1; v |= u64::from(b & 127).checked_shl(shift)?; shift += 7; if b & 128 != 0 { break } }
        if v != want { return None }
    }
    if at + n as usize * 8 > end { return None }
    let values = file.slice(at..at + n as usize * 8);
    let same = |r: u32| values[r as usize * 8..][..8] == column.values.get_val(r).to_le_bytes();
    (0..8).map(|i| (u64::from(n - 1) * i / 7) as u32).all(same).then_some(values)
}

/// The vectors of a field in one segment.
pub struct Stored { pub space: Space, small: Words, full: Option<Words> }
impl Stored {
    pub fn open(reader: &SegmentReader, f: &FieldDef, space: Space) -> tantivy::Result<Option<Self>> {
        let Some(slot) = f.slot.as_deref().filter(|_| space.dims > 0) else { return Ok(None) };
        let Some(small) = Words::open(reader, slot)? else { return Ok(None) };
        let full = f.sides.first().map(|s| Words::open(reader, s)).transpose()?.flatten();
        Ok(Some(Stored { space, small, full }))
    }
    /// Which of the vectors in the segment are a record's.
    fn of(&self, doc: DocId) -> Range<u32> { let (r, n) = (self.small.column.index.value_row_ids(doc), self.space.words() as u32); r.start / n..r.end / n }
    fn small<'b>(&'b self, i: u32, room: &'b mut Vec<u8>) -> &'b [u8] { let n = self.space.words() as u32; self.small.get(i * n..(i + 1) * n, room) }
    /// The numbers as they're kept, which isn't always as they were sent.
    fn kept(&self, i: u32) -> Vector {
        let mut room = vec![];
        let Some(full) = &self.full else { let b = &self.small(i, &mut room)[16..][..self.space.len()]; return Vector::Bytes(b.iter().map(|b| *b as i8).collect()) };
        let n = self.space.full_words() as u32;
        let b = &full.get(i * n..(i + 1) * n, &mut room)[16..];
        Vector::Floats(if self.space.element == Element::Half { b.chunks_exact(2).take(self.space.dims).map(|b| whole(u16::from_le_bytes([b[0], b[1]]))).collect() } else { b.chunks_exact(4).take(self.space.dims).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect() })
    }
    /// One of a record's vectors, as it was sent.
    pub fn get(&self, doc: DocId, nth: usize) -> Option<Vector> {
        let i = self.of(doc).nth(nth)?;
        Some(match self.kept(i) {
            Vector::Floats(v) if self.space.made_unit() => { let mut room = vec![]; let long = f32_at(self.small(i, &mut room), 28); Vector::Floats(v.into_iter().map(|x| x * long).collect()) }
            v => v,
        })
    }
}
fn f32_at(b: &[u8], at: usize) -> f32 { f32::from_le_bytes(b[at..at + 4].try_into().expect("4 bytes")) }

/// A vector to compare others with.
#[derive(Debug)]
pub struct Asked { space: Space, vector: Vector, long: f64, codes: Vec<i16>, step: f64, off: f64 }
impl Asked {
    /// How fine its own whole numbers are. With this many, the sum for the longest vectors still fits in 32 bits.
    const FINE: f32 = 2047.0;
    pub fn new(space: Space, vector: Vector) -> Self {
        let (long, codes, step, off) = match &vector {
            Vector::Bytes(b) => (b.iter().map(|x| i64::from(*x).pow(2)).sum::<i64>() as f64, b.iter().map(|x| i16::from(*x)).collect(), 1.0, 0.0),
            Vector::Floats(f) => {
                let step = f64::from(f.iter().fold(0f32, |m, x| m.max(x.abs())) / Self::FINE);
                let codes: Vec<i16> = f.iter().map(|x| if step > 0.0 { (f64::from(*x) / step).round() as i16 } else { 0 }).collect();
                let off = f.iter().zip(&codes).map(|(x, c)| (f64::from(*x) - step * f64::from(*c)).powi(2)).sum::<f64>().sqrt();
                (dot(f, f), codes, step, off * 1.000_001)
            }
        };
        Asked { space, vector, long: if space.is_unit(long) { 1.0 } else { long.sqrt() }, codes, step, off }
    }
    /// The score for how near two vectors are, given what their numbers multiplied come to, how long the other is, and
    /// the square of how far apart they are.
    fn score(&self, dot: f64, long: f64, apart: impl Fn() -> f64) -> f32 {
        let s = match self.space.like {
            Like::L2 => 1.0 / (1.0 + apart() as f32),
            Like::Inner => inner(dot as f32),
            Like::Dot if self.space.element == Element::Byte => 0.5 + dot as f32 / (self.space.dims * (1 << 15)) as f32,
            Like::Dot => (1.0 + dot as f32) / 2.0,
            Like::Cosine => (1.0 + (dot / (self.long * long)) as f32) / 2.0,
        };
        s.max(0.0)
    }
    /// What the numbers of two vectors multiplied come to.
    fn times(&self, codes: &[u8]) -> i32 { self.codes.iter().zip(codes).map(|(a, b)| i32::from(*a) * i32::from(*b as i8)).sum() }
    /// The score of one of a segment's vectors, or `None` when it's sure to be lower than `least`.
    fn near(&self, of: &Stored, i: u32, least: f32, room: &mut Vec<u8>) -> Option<f32> {
        let b = of.small(i, room);
        match (&self.vector, self.space.element) {
            (Vector::Bytes(q), Element::Bit) => {
                let differ: u32 = q.iter().zip(&b[16..]).map(|(a, b)| (*a as u8 ^ b).count_ones()).sum();
                return Some((self.space.dims as f32 - differ as f32) / self.space.dims as f32)
            }
            (Vector::Bytes(_), _) => {
                let codes = &b[16..][..self.space.dims];
                let (dot, long) = (f64::from(self.times(codes)), f64::from(codes.iter().map(|c| i32::from(*c as i8).pow(2)).sum::<i32>()));
                return Some(self.score(dot, long.sqrt(), || self.long * self.long + long - 2.0 * dot))
            }
            _ => {}
        }
        let (step, off, long) = (f64::from(f32_at(b, 16)), f64::from(f32_at(b, 20)), f64::from(f32_at(b, 24)));
        if least > 0.0 {
            // How far this can be off: what rounding the one lost times how long the other is, and the other way around.
            let far = self.long * off + self.off * (long + off);
            let most = f64::from(self.times(&b[32..][..self.space.dims])) * step * self.step + far;
            let most = most + (self.long * long) * 1e-6;
            if self.score(most, self.length(of, long * long), || (self.long * self.long + long * long - 2.0 * most).max(0.0) * (1.0 - 1e-6)) < least { return None }
        }
        Some(self.exact(of, i, long))
    }
    /// The length to divide by, given the square of it. What was made to be of length 1 isn't quite, once it has fewer digits.
    fn length(&self, of: &Stored, square: f64) -> f64 { if of.space.made_unit() || of.space.is_unit(square) { 1.0 } else { square.sqrt() } }
    fn exact(&self, of: &Stored, i: u32, long: f64) -> f32 {
        let (Vector::Floats(q), Vector::Floats(v)) = (&self.vector, of.kept(i)) else { return 0.0 };
        let long = if self.space.like == Like::Cosine { self.length(of, dot(&v, &v)) } else { long };
        if self.space.like == Like::Cosine && (long == 0.0 || self.long == 0.0) { return 0.0 }
        self.score(if self.space.like == Like::L2 { 0.0 } else { dot(q, &v) }, long, || added(q, &v, |a, b| (a - b) * (a - b)))
    }
}

/// A field to look for vectors in, with what to compare them with.
#[derive(Clone, Debug)]
pub struct Near {
    pub field: Arc<FieldDef>,
    pub space: Space,
    pub asked: Arc<Asked>,
    /// Scores below this don't count.
    pub least: Option<f32>,
}
impl Near {
    /// `like`: another way to compare than the field's own.
    pub fn new(field: Arc<FieldDef>, space: Space, vector: Vector, like: Option<Like>, least: Option<f32>) -> Self {
        let asked = Asked::new(Space { like: like.unwrap_or(space.like), ..space }, vector);
        Near { field, space, asked: Arc::new(asked), least }
    }
}
impl Look for Near {
    fn open(&self, reader: &SegmentReader) -> tantivy::Result<Option<Box<dyn See>>> {
        Ok(Stored::open(reader, &self.field, self.space)?.map(|stored| Box::new(NearSee { stored, asked: self.asked.clone(), least: self.least }) as Box<dyn See>))
    }
}
/// The same for nested objects, of which only the nearest one of each record counts. `of` is the slot that says which object
/// each vector is of, and `like` what those must be like.
#[derive(Debug)]
pub struct NearestObject { near: Near, of: String, like: Test, wide: Test }
impl NearestObject {
    pub fn new(near: Near, of: &str, like: Test) -> Self { NearestObject { wide: Test::Every(vec![like.clone(), Test::Look(Arc::new(near.clone()), of.into(), 1.0)]), near, of: of.into(), like } }
}
impl Look for NearestObject {
    fn open(&self, reader: &SegmentReader) -> tantivy::Result<Option<Box<dyn See>>> {
        let (Some(stored), Some(of)) = (Stored::open(reader, &self.near.field, self.near.space)?, reader.fast_fields().column_opt::<i64>(&self.of)?) else { return Ok(None) };
        Ok(Some(Box::new(ObjectSee { near: NearSee { stored, asked: self.near.asked.clone(), least: self.near.least }, of, like: Objects::open(&self.like, None, reader)? })))
    }
    fn wide(&self) -> Option<&Test> { Some(&self.wide) }
}
struct ObjectSee { near: NearSee, of: Column<i64>, like: Objects }
impl See for ObjectSee {
    fn see(&self, doc: DocId, mine: &dyn Fn(usize) -> bool) -> Option<f64> {
        let best = (0..self.near.stored.of(doc).len()).filter(|n| self.of.values_for_doc(doc).nth(*n).is_some_and(|o| self.like.score(doc, o).is_some())).filter_map(|n| Some((n, self.near.see(doc, &|i| i == n)?)));
        // Of two that are as near, the first.
        let (nth, score) = best.reduce(|a, b| if b.1 > a.1 { b } else { a })?;
        mine(nth).then_some(score)
    }
}
struct NearSee { stored: Stored, asked: Arc<Asked>, least: Option<f32> }
impl See for NearSee {
    fn see(&self, doc: DocId, mine: &dyn Fn(usize) -> bool) -> Option<f64> {
        let mut room = vec![];
        self.stored.of(doc).enumerate().filter(|(n, _)| mine(*n)).filter_map(|(_, i)| self.asked.near(&self.stored, i, 0.0, &mut room)).filter(|s| self.least.is_none_or(|l| *s >= l)).max_by(f32::total_cmp).map(f64::from)
    }
}

/// One of the nearest: a record, its best vector, and how near that is.
#[derive(Clone, Debug)]
pub struct Best { pub score: f32, pub seq: u64, pub at: DocAddress, pub nth: u32 }
/// The nearer one first and, of two that are as near, the one that was written first.
impl Ord for Best { fn cmp(&self, o: &Self) -> Ordering { o.score.total_cmp(&self.score).then(self.seq.cmp(&o.seq)).then(self.at.cmp(&o.at)) } }
impl PartialOrd for Best { fn partial_cmp(&self, o: &Self) -> Option<Ordering> { Some(self.cmp(o)) } }
impl PartialEq for Best { fn eq(&self, o: &Self) -> bool { self.cmp(o) == Ordering::Equal } }
impl Eq for Best {}

/// How many records one thread looks at before it takes the next ones.
const TURN: usize = 4096;
/// With less than this many bytes to go through, one thread is quicker.
const WORTH: usize = 8 << 20;

/// The `k` nearest records. `among`: only these ones, if it isn't all of them. `objects`: the slot that says which nested
/// object each vector is of, and what those must be like.
pub fn nearest(searcher: &Searcher, near: &Near, k: usize, among: Option<&Matches>, objects: Option<(&str, &Test)>) -> Res<Vec<Best>> {
    struct Segment<'s> { ord: u32, reader: &'s SegmentReader, stored: Stored, seq: Column<u64>, objects: Option<(Column<i64>, Objects)>, list: Option<Vec<DocId>> }
    let mut segments = vec![];
    for (ord, reader) in searcher.segment_readers().iter().enumerate() {
        let Some(stored) = Stored::open(reader, &near.field, near.space)? else { continue };
        let list = among.map(|m| m[ord].iter().collect::<Vec<DocId>>());
        if list.as_ref().is_some_and(Vec::is_empty) { continue }
        let objects = match objects { None => None, Some((slot, test)) => match reader.fast_fields().column_opt::<i64>(slot)? { Some(c) => Some((c, Objects::open(test, None, reader)?)), None => continue } };
        if list.as_ref().is_none_or(|l| l.len() * 20 > reader.max_doc() as usize) { stored.small.read_ahead() }
        segments.push(Segment { ord: ord as u32, reader, stored, seq: reader.fast_fields().u64(mapping::SEQ)?, objects, list });
    }
    // The work, a few thousand records at a time.
    let turns: Vec<(usize, Range<usize>)> = segments.iter().enumerate().flat_map(|(s, seg)| { let n = seg.list.as_ref().map_or(seg.reader.max_doc() as usize, Vec::len); (0..n).step_by(TURN).map(move |from| (s, from..(from + TURN).min(n))) }).collect();
    let (next, least) = (AtomicUsize::new(0), AtomicU32::new(near.least.unwrap_or(0.0).max(0.0).to_bits()));
    let work = || {
        let (mut heap, mut room): (BinaryHeap<Best>, Vec<u8>) = (BinaryHeap::new(), vec![]);
        while let Some((s, range)) = turns.get(next.fetch_add(1, Relaxed)) {
            let seg = &segments[*s];
            for i in range.clone() {
                let doc = seg.list.as_ref().map_or(i as DocId, |l| l[i]);
                if seg.list.is_none() && seg.reader.is_deleted(doc) { continue }
                let mut best: Option<(f32, u32)> = None;
                for (nth, v) in seg.stored.of(doc).enumerate() {
                    if let Some((of, test)) = &seg.objects && !of.values_for_doc(doc).nth(nth).is_some_and(|o| test.score(doc, o).is_some()) { continue }
                    let enough = f32::from_bits(least.load(Relaxed));
                    if let Some(s) = near.asked.near(&seg.stored, v, enough, &mut room) && s >= enough && best.is_none_or(|(b, _)| s > b) { best = Some((s, nth as u32)) }
                }
                let Some((score, nth)) = best else { continue };
                heap.push(Best { score, seq: seg.seq.first(doc).unwrap_or(0), at: DocAddress::new(seg.ord, doc), nth });
                if heap.len() > k { heap.pop(); }
                // What's below the worst of k can't be one of them, whoever found those.
                if heap.len() == k { least.fetch_max(heap.peek().expect("k isn't 0").score.to_bits(), Relaxed); }
            }
        }
        heap.into_vec()
    };
    let size: usize = turns.iter().map(|(s, r)| r.len() * segments[*s].stored.space.words() * 8).sum();
    let threads = if size < WORTH { 1 } else { std::thread::available_parallelism().map_or(1, |n| n.get()).min(8).min(turns.len()) };
    let mut all = if threads == 1 { work() } else {
        std::thread::scope(|s| { let others: Vec<_> = (1..threads).map(|_| s.spawn(work)).collect(); let mut all = work(); for o in others { all.extend(o.join().expect("only reads")) } all })
    };
    all.sort_unstable();
    all.truncate(k);
    Ok(all)
}

/// Records found beforehand, with what each scores and which of its vectors that's for.
#[derive(Clone, Debug, Default)]
pub struct Fixed {
    by_segment: Arc<Found>,
    /// For `inner_hits`, which has all the objects that were looked at.
    wide: Option<Box<Test>>,
}
type Found = HashMap<SegmentId, Vec<(DocId, f32, u32)>>;
impl Fixed {
    pub fn new(searcher: &Searcher, best: &[Best], wide: Option<Test>) -> Self {
        let mut by_segment = Found::new();
        for b in best { by_segment.entry(searcher.segment_reader(b.at.segment_ord).segment_id()).or_default().push((b.at.doc_id, b.score, b.nth)) }
        for list in by_segment.values_mut() { list.sort_unstable_by_key(|f| f.0) }
        Fixed { by_segment: Arc::new(by_segment), wide: wide.map(Box::new) }
    }
    pub fn is_empty(&self) -> bool { self.by_segment.is_empty() }
}
impl Look for Fixed {
    fn open(&self, reader: &SegmentReader) -> tantivy::Result<Option<Box<dyn See>>> { Ok(self.by_segment.contains_key(&reader.segment_id()).then(|| Box::new(FixedSee { all: self.clone(), of: reader.segment_id() }) as Box<dyn See>)) }
    fn wide(&self) -> Option<&Test> { self.wide.as_deref() }
}
struct FixedSee { all: Fixed, of: SegmentId }
impl See for FixedSee {
    fn see(&self, doc: DocId, mine: &dyn Fn(usize) -> bool) -> Option<f64> {
        let list = &self.all.by_segment[&self.of];
        let (_, score, nth) = list[list.binary_search_by_key(&doc, |f| f.0).ok()?];
        mine(nth as usize).then_some(f64::from(score))
    }
}
impl Query for Fixed { fn weight(&self, _: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> { Ok(Box::new(self.clone())) } }
impl Weight for Fixed {
    fn scorer(&self, reader: &SegmentReader, boost: Score) -> tantivy::Result<Box<dyn Scorer>> {
        if !self.by_segment.contains_key(&reader.segment_id()) { return Ok(Box::new(EmptyScorer)) }
        Ok(Box::new(FixedScorer { all: self.by_segment.clone(), of: reader.segment_id(), at: 0, boost }))
    }
    fn explain(&self, reader: &SegmentReader, doc: DocId) -> tantivy::Result<Explanation> {
        let mut s = self.scorer(reader, 1.0)?;
        if s.doc() > doc || s.seek(doc) != doc { return Err(tantivy::TantivyError::InvalidArgument(format!("document {doc} doesn't match"))) }
        Ok(Explanation::new("nearest", s.score()))
    }
}
struct FixedScorer { all: Arc<Found>, of: SegmentId, at: usize, boost: f32 }
impl FixedScorer { fn list(&self) -> &[(DocId, f32, u32)] { &self.all[&self.of] } }
impl DocSet for FixedScorer {
    fn advance(&mut self) -> DocId { self.at += 1; self.doc() }
    fn seek(&mut self, target: DocId) -> DocId { if target > self.doc() { self.at += self.list()[self.at..].partition_point(|f| f.0 < target); } self.doc() }
    fn doc(&self) -> DocId { self.list().get(self.at).map_or(TERMINATED, |f| f.0) }
    fn size_hint(&self) -> u32 { self.list().len() as u32 }
}
impl Scorer for FixedScorer { fn score(&mut self) -> Score { self.list()[self.at].1 * self.boost } }

/// The fields that have a vector that was copied to them, and what was.
fn copied<'a>(m: &'a Mapping, source: &'a Value) -> Vec<(&'a str, Value)> {
    if !m.fields().any(|f| !f.copy_to.is_empty()) { return vec![] }
    m.vectors().filter_map(|f| {
        let mut own = vec![];
        crate::fields::whole_values_at(source, &f.path, &mut own);
        if f.nested.is_some() || !own.is_empty() { return None }
        for from in m.fields().filter(|s| s.copy_to.contains(&f.path)) { crate::fields::values_at(source, &from.path, &mut own) }
        own.into_iter().find(|v| v.is_string()).map(|v| (f.path.as_str(), v.clone()))
    }).collect()
}
/// Put a value in a record under a name with dots, as far as there are objects for the parts of it.
fn place(at: &mut Value, path: &str, v: Value) {
    if let Some((first, rest)) = path.split_once('.') && at[first].is_object() { return place(&mut at[first], rest, v) }
    if let Some(o) = at.as_object_mut() { o.insert(path.into(), v); }
}

/// A record without its vectors, each of which is replaced by its number among those that the field has in it. They are kept
/// beside the record already, and would take most of the room.
pub fn take_out(m: &Mapping, source: &Value) -> Option<Value> {
    if !m.hides_vectors() { return None }
    fn walk(m: &Mapping, v: &Value, path: &str, seen: &mut HashMap<String, usize>) -> Value {
        match v {
            Value::Object(o) => Value::Object(o.iter().map(|(k, v)| {
                let p = if path.is_empty() { k.clone() } else { format!("{path}.{k}") };
                if m.space(&p).is_some() && !v.is_null() { let n = seen.entry(p).or_insert(0); *n += 1; return (k.clone(), json!(*n - 1)) }
                (k.clone(), walk(m, v, &p, seen))
            }).collect()),
            Value::Array(a) if a.iter().any(|v| v.is_object() || v.is_array()) => a.iter().map(|v| walk(m, v, path, seen)).collect(),
            v => v.clone(),
        }
    }
    let mut seen = HashMap::new();
    let mut out = walk(m, source, "", &mut seen);
    for (path, _) in copied(m, source) { seen.insert(path.into(), 1); place(&mut out, path, json!(0)) }
    (!seen.is_empty()).then_some(out)
}
/// Do something with each vector field in a record: put another value in its place, or take it out.
pub fn each_vector(m: &Mapping, v: &mut Value, path: &str, with: &mut dyn FnMut(&FieldDef, &Value) -> Option<Value>) {
    match v {
        Value::Object(o) => o.retain(|k, v| {
            let p = if path.is_empty() { k.clone() } else { format!("{path}.{k}") };
            let Some(f) = m.own(&p).filter(|f| f.is_vector()) else { each_vector(m, v, &p, with); return true };
            match with(f, v) { Some(new) => { *v = new; true } None => false }
        }),
        Value::Array(a) => for v in a { each_vector(m, v, path, with) },
        _ => {}
    }
}
/// Put a record's vectors back where they were, or leave them out: those that `show` isn't true for.
pub fn put_back(m: &Mapping, reader: &SegmentReader, doc: DocId, source: &mut Value, show: &dyn Fn(&FieldDef) -> bool) -> Res<()> {
    if !m.hides_vectors() { return Ok(()) }
    let mut open: HashMap<String, Option<Stored>> = HashMap::new();
    let mut failed = None;
    each_vector(m, source, "", &mut |f, v| {
        if !show(f) { return None }
        // Only what was there is put back, so a null goes.
        if v.is_null() { return None }
        let (Some(space), Some(n)) = (f.space(), v.as_u64()) else { return Some(v.clone()) };
        if !open.contains_key(&f.path) { match Stored::open(reader, f, space) { Ok(s) => { open.insert(f.path.clone(), s); } Err(e) => { failed = Some(e); return None } } }
        open[&f.path].as_ref().and_then(|s| s.get(doc, n as usize)).map(|v| v.json())
    });
    match failed { Some(e) => Err(e.into()), None => Ok(()) }
}

/// The vectors of a record that has just been written, the way they'll be read back.
pub fn as_kept(m: &Mapping, source: &mut Value) {
    if !m.hides_vectors() { return }
    let more: Vec<(String, Value)> = copied(m, source).into_iter().map(|(path, v)| (path.into(), v)).collect();
    for (path, v) in more { place(source, &path, v) }
    each_vector(m, source, "", &mut |f, v| Some(f.space().and_then(|s| Some(s.kept(s.read(v, false).ok()?).json())).unwrap_or_else(|| v.clone())))
}

/// The field to look for near vectors in, and the vector to compare those with, for a query. `None` when there's no such field.
pub fn asked_vector(space: &Space, v: &Value) -> Res<Vector> {
    // A single number is a vector with one of them.
    let one = json!([v]);
    space.read(if v.is_number() { &one } else { v }, true).map_err(|w| match w {
        Wrong::Dims(n) => crate::query::cant(format!("The query vector has a different number of dimensions [{n}] than the document vectors [{}].", space.dims)),
        Wrong::Parse(why) if why.starts_with("failed to decode") => crate::query::cant(why),
        Wrong::Parse(why) => EsError::new(400, "parsing_exception", why),
        Wrong::Value(why) => crate::query::cant(why),
    })
}

/// Ways to index vectors, what each can be given, and which others it can be changed to. Speir has only one way, which finds
/// the nearest ones, but shows what it's told.
const WAYS: [(&str, &[&str], &[&str]); 9] = [
    ("hnsw", &["m", "ef_construction", "flat_index_threshold"], &["hnsw", "int8_hnsw", "int4_hnsw", "bbq_hnsw"]),
    ("int8_hnsw", &["m", "ef_construction", "confidence_interval", "rescore_vector", "on_disk_rescore", "flat_index_threshold"], &["int8_hnsw", "int4_hnsw", "bbq_hnsw"]),
    ("int4_hnsw", &["m", "ef_construction", "confidence_interval", "rescore_vector", "on_disk_rescore", "flat_index_threshold"], &["int4_hnsw", "bbq_hnsw"]),
    ("bbq_hnsw", &["m", "ef_construction", "rescore_vector", "on_disk_rescore", "flat_index_threshold"], &["bbq_hnsw"]),
    ("flat", &[], &["hnsw", "int8_hnsw", "int4_hnsw", "bbq_hnsw", "flat", "int8_flat", "int4_flat", "bbq_flat", "bbq_disk"]),
    ("int8_flat", &["confidence_interval", "rescore_vector"], &["hnsw", "int8_hnsw", "int4_hnsw", "bbq_hnsw", "int8_flat", "int4_flat", "bbq_flat"]),
    ("int4_flat", &["confidence_interval", "rescore_vector"], &["hnsw", "int8_hnsw", "int4_hnsw", "bbq_hnsw", "int4_flat", "bbq_flat"]),
    ("bbq_flat", &["rescore_vector"], &["bbq_flat", "bbq_hnsw"]),
    ("bbq_disk", &["cluster_size", "flat_index_threshold", "default_visit_percentage", "rescore_vector", "on_disk_rescore", "bits"], &["bbq_disk"]),
];
/// Whether a field's `index_options` can be changed to others.
pub fn may_become(old: &Value, new: &Value) -> bool {
    let (Some(from), Some(to)) = (old["type"].as_str(), new["type"].as_str()) else { return true };
    let links = |v: &Value| v["m"].as_i64().unwrap_or(i64::MAX);
    WAYS.iter().any(|w| w.0 == from && w.2.contains(&to)) && (links(old) == i64::MAX || links(old) <= links(new))
}
/// A field's definition, in the form Elasticsearch shows it. `others` has what isn't about vectors.
pub fn definition(path: &str, def: &Map<String, Value>, others: Map<String, Value>) -> Res<Value> {
    let bad = |why: String| EsError::mapping(format!("Failed to parse mapping: {why}"));
    let plain = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_string);
    if let Some(k) = ["dims", "element_type", "index"].iter().find(|k| def.get(**k).is_some_and(Value::is_null)) { return Err(bad(format!("[{k}] on mapper [{path}] of type [dense_vector] must not have a [null] value"))) }
    let element = def.get("element_type").map_or(Ok(Element::Float), |v| Element::named(&plain(v)).ok_or_else(|| bad(format!("invalid element_type [{}]; available types are [{}]", plain(v), Element::NAMES.join(", ")))))?;
    let mut out = json!({"type": "dense_vector"});
    if element != Element::Float { out["element_type"] = json!(element.name()) }
    let mut dims = None;
    if let Some(v) = def.get("dims") {
        let n = v.as_i64().filter(|n| i32::try_from(*n).is_ok()).ok_or_else(|| bad(format!("Property [dims] on field [{path}] must be an integer but got [{}]", plain(v))))?;
        let (least, most) = if element == Element::Bit { (8, 32_768) } else { (1, 4096) };
        if n < least || n > most { return Err(bad(format!("The number of dimensions should be in the range [{least}, {most}] but was [{n}]"))) }
        if element == Element::Bit && n % 8 != 0 { return Err(bad(format!("The number of dimensions for should be a multiple of 8 but was [{n}]"))) }
        (dims, out["dims"]) = (Some(n), json!(n));
    }
    if let Some(k) = def.keys().find(|k| !["type", "element_type", "dims", "index", "similarity", "index_options"].contains(&k.as_str()) && !["meta", "copy_to", "fields"].contains(&k.as_str())) { return Err(bad(format!("unknown parameter [{k}] on mapper [{path}] of type [dense_vector]"))) }
    let indexed = match def.get("index") { None | Some(Value::Bool(true)) => true, Some(Value::Bool(false)) => false, Some(v) if v == "true" || v == "false" => v == "true", Some(v) => return Err(bad(format!("Failed to parse value [{}] as only [true] or [false] are allowed.", plain(v)))) };
    out["index"] = json!(indexed);
    let options = def.get("index_options").filter(|v| !v.is_null());
    if !indexed && let Some(k) = def.get("similarity").map(|_| "similarity").or(options.map(|_| "index_options")) { return Err(bad(format!("Field [{k}] can only be specified for a field of type [dense_vector] when it is indexed"))) }
    if indexed {
        let like = match def.get("similarity").filter(|v| !v.is_null()) {
            None => if element == Element::Bit { Like::L2 } else { Like::Cosine },
            Some(v) => Like::named(&plain(v)).ok_or_else(|| bad(format!("Unknown value [{}] for field [similarity] - accepted values are [{}]", plain(v), Like::NAMES.join(", "))))?,
        };
        if element == Element::Bit && like != Like::L2 { return Err(bad("The [l2_norm] similarity is the only supported similarity for bit vectors".into())) }
        out["similarity"] = json!(like.name());
        match (options, dims) {
            _ if options.is_none() && def.contains_key("index_options") => {}
            (Some(v), _) => out["index_options"] = options_of(path, v, element, dims).map_err(bad)?,
            (None, Some(n)) if !element.whole() => out["index_options"] = options_of(path, &json!({"type": if n < 384 { "int8_hnsw" } else { "bbq_hnsw" }}), element, dims).map_err(bad)?,
            _ => {}
        }
    }
    let shown = out.as_object_mut().expect("it's an object");
    for (k, v) in others { shown.insert(k, v); }
    Ok(out)
}
fn options_of(path: &str, v: &Value, element: Element, dims: Option<i64>) -> Result<Value, String> {
    let plain = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_string);
    let o = v.as_object().ok_or("[index_options] must be an object")?;
    let name = plain(o.get("type").ok_or("[index_options] requires field [type] to be configured")?);
    let Some((name, allowed, _)) = WAYS.iter().find(|w| w.0 == name) else { return Err(format!("Unknown vector index options type [{name}] for field [{path}]")) };
    let (bits, graph, disk) = (o.get("bits").map_or(Some(1), Value::as_u64), name.ends_with("hnsw"), *name == "bbq_disk");
    if let Some(n) = dims {
        if name.starts_with("bbq") && !disk && n < 64 { return Err(format!("{name} does not support dimensions fewer than 64; provided={n}")) }
        if name.starts_with("int4") && n % 2 != 0 { return Err(format!("{name} only supports even dimensions; provided={n}")) }
    }
    if element.whole() && !["hnsw", "flat"].contains(name) { return Err(format!("[element_type] cannot be [{}] when using index type [{name}]", element.name())) }
    let mut out = json!({"type": name});
    let whole = |k: &str, default: i64| o.get(k).map_or(Ok(default), |v| v.as_i64().or_else(|| v.as_str()?.parse().ok()).ok_or_else(|| format!("{} is not an integer value", plain(v))));
    let decimal = |k: &str| o.get(k).filter(|v| !v.is_null()).map(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()).ok_or_else(|| format!("[{k}] must be a number, got [{}]", plain(v)))).transpose();
    let yes = |k: &str| match o.get(k) { None | Some(Value::Null | Value::Bool(false)) => Ok(false), Some(Value::Bool(true)) => Ok(true), Some(v) if v == "true" || v == "false" => Ok(v == "true"), Some(v) => Err(format!("Failed to parse value [{}] as only [true] or [false] are allowed.", plain(v))) };
    let (on_disk, merged_there) = (yes("on_disk_rescore")?, yes("on_disk_merge")?);
    if on_disk && !allowed.contains(&"on_disk_rescore") { return Err("on_disk_rescore is only supported for indexed and quantized vector types".into()) }
    let unknown: Vec<String> = o.iter().filter(|(k, _)| !["type", "on_disk_rescore", "on_disk_merge"].contains(&k.as_str()) && !allowed.contains(&k.as_str())).map(|(k, v)| format!(" [{k} : {}]", if let Value::Object(o) = v { format!("{{{}}}", o.iter().map(|(k, v)| format!("{k}={}", plain(v))).collect::<Vec<_>>().join(", ")) } else { plain(v) })).collect();
    if !unknown.is_empty() { return Err(format!("Mapping definition for [{path}] has unsupported parameters: {}", unknown.concat())) }
    if graph { (out["m"], out["ef_construction"]) = (json!(whole("m", 16)?), json!(whole("ef_construction", 100)?)) }
    if let Some(n) = decimal("confidence_interval")? { out["confidence_interval"] = json!(n) }
    let flat = whole("flat_index_threshold", -1)?;
    if disk {
        let (size, visit) = (whole("cluster_size", 384)?, decimal("default_visit_percentage")?.unwrap_or(0.0));
        if !(64..=65_536).contains(&size) { return Err(format!("cluster_size must be between 64 and 65536, got: {size}")) }
        if flat < -1 { return Err(format!("flat_index_threshold must be -1 or greater, got: {flat} for field [{path}]")) }
        if !(0.0..=100.0).contains(&visit) { return Err(format!("default_visit_percentage must be between 0.0 and 100.0, got: {visit:?} for field [{path}]")) }
        if ![Some(1), Some(2), Some(4), Some(7)].contains(&bits) { return Err(format!("'bits' must be 1, 2, 4 or 7, got: {} for field [{path}]", plain(&o["bits"]))) }
        (out["cluster_size"], out["flat_index_threshold"], out["default_visit_percentage"], out["bits"]) = (json!(size), json!(flat), json!(visit), json!(bits));
    } else if flat >= 0 { out["flat_index_threshold"] = json!(flat) }
    if on_disk { out["on_disk_rescore"] = json!(true) }
    if merged_there { out["on_disk_merge"] = json!(true) }
    let over = match o.get("rescore_vector").filter(|v| !v.is_null()) {
        Some(v) => Some(v["oversample"].as_f64().or_else(|| v["oversample"].as_str()?.parse().ok()).ok_or("Invalid rescore_vector value. Missing required field oversample")?),
        None if disk && bits == Some(2) => Some(1.5),
        None => (name.starts_with("bbq") && bits == Some(1)).then_some(3.0),
    };
    if let Some(n) = over {
        if n > 10.0 { return Err("oversample must be less than or equal to 10".into()) }
        if n < 1.0 && n != 0.0 { return Err("oversample must be greater than 1 or exactly 0".into()) }
        out["rescore_vector"] = json!({"oversample": n});
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    const PLAIN: Space = Space { dims: 3, element: Element::Float, like: Like::Cosine, indexed: true, flat: Flat::No };

    #[test]
    fn read_and_checked() {
        let read = |s: Space, v: Value| s.read(&v, false).map_err(|w| match w { Wrong::Parse(_) => "parse", Wrong::Dims(_) => "dims", Wrong::Value(_) => "value" });
        for (v, want) in [(json!([1, 2, 3]), Ok(vec![1.0, 2.0, 3.0])), (json!("P4AAAEAAAABAQAAA"), Ok(vec![1.0, 2.0, 3.0])), (json!([1, 2]), Err("dims")), (json!([1, 2, "3"]), Err("parse")), (json!([0, 0, 0]), Err("value")), (json!([1e-25, 0, 0]), Err("value")), (json!([1, 2, 1e39]), Err("value")), (json!("abc"), Err("parse")), (json!(5), Err("parse"))] { assert_eq!(read(PLAIN, v.clone()), want.map(Vector::Floats), "{v}") }
        let bytes = Space { element: Element::Byte, ..PLAIN };
        for (v, want) in [(json!([1, -128, 3.0]), Ok(vec![1, -128, 3])), (json!("ff0203"), Ok(vec![-1, 2, 3])), (json!("0102"), Ok(vec![-45, 93, 54])), (json!([1.5, 2, 3]), Err("value")), (json!([128, 2, 3]), Err("value")), (json!("AQI="), Err("parse"))] { assert_eq!(read(bytes, v.clone()), want.map(Vector::Bytes), "{v}") }
        assert_eq!(read(Space { like: Like::Dot, ..PLAIN }, json!([0.6, 0.9, 0])), Err("value"));
        assert_eq!([0.1f32, 1.00390625, 1.01171875].map(|x| whole(half(x))), [0.100097656, 1.0, 1.015625]);
    }
    #[test]
    fn small_numbers_never_rule_out_a_nearer_one() {
        // A simple generator is enough for numbers that look like nothing.
        let mut seed = 7u64;
        let mut next = move || { seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (seed >> 40) as f32 / (1 << 23) as f32 - 1.0 };
        for like in [Like::Cosine, Like::L2, Like::Inner] {
            for dims in [1, 7, 8, 33, 200] {
                let space = Space { dims, element: Element::Float, like, indexed: true, flat: Flat::No };
                let mut make = || Vector::Floats((0..dims).map(|i| next() * if i % 5 == 0 { 9.0 } else { 0.3 }).collect());
                let asked = Asked::new(space, make());
                for _ in 0..50 {
                    let v = make();
                    let (small, full) = space.store(&v);
                    assert_eq!((small.len(), full.len()), (space.words(), space.full_words()));
                    let column = |w: Vec<u64>| Words { plain: Some(OwnedBytes::new(w.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>())), column: Column { index: tantivy::columnar::ColumnIndex::Full, values: Arc::new(tantivy::columnar::column_values::VecColumn::from(w)) } };
                    let stored = Stored { space, small: column(small), full: Some(column(full)) };
                    assert_eq!(stored.kept(0), v);
                    let score = asked.near(&stored, 0, 0.0, &mut vec![]).unwrap();
                    assert_eq!(asked.near(&stored, 0, score, &mut vec![]), Some(score), "{like:?} {dims}");
                }
            }
        }
    }
}
