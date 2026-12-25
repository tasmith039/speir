//! Reading the values of keyword fields back, for sorting and aggregations.
use crate::error::Res;
use crate::mapping::{FieldDef, Precision, Type};
use std::ops::Range;
use std::sync::Arc;
use tantivy::columnar::{Column, ColumnValues, StrColumn};
use tantivy::{DocId, SegmentReader};

/// Where the values of each nested object are: those of object `n` are in the rows from `starts[n]` up to `starts[n + 1]`.
/// Objects are numbered through all records of a segment.
pub type Starts = Arc<Vec<u32>>;

/// The numbers of a field in one segment, for each record or for each object of a nested field.
#[derive(Clone)]
pub struct Nums<T> { pub column: Column<T>, starts: Option<Starts> }
impl<T: PartialOrd + Copy + Default + std::fmt::Debug + Send + Sync + 'static> Nums<T> {
    pub fn new(column: Column<T>, starts: Option<Starts>) -> Self { Nums { column, starts } }
    #[inline]
    fn rows(&self, d: DocId) -> Range<u32> { match &self.starts { None => self.column.index.value_row_ids(d), Some(s) => s[d as usize]..s[d as usize + 1] } }
    pub fn of(&self, d: DocId) -> impl Iterator<Item = T> + '_ { self.rows(d).map(|r| self.column.values.get_val(r)) }
    pub fn first(&self, d: DocId) -> Option<T> { self.of(d).next() }
    /// Something worked out from each value, instead of the value.
    pub fn through<U: PartialOrd + Copy + Default + std::fmt::Debug + Send + Sync + 'static>(&self, of: impl Fn(T) -> U + Send + Sync + 'static) -> Nums<U> { Nums { column: Column { index: self.column.index.clone(), values: Arc::new(Through { values: self.column.values.clone(), of }) }, starts: self.starts.clone() } }
    /// Whether one can have several.
    pub fn many(&self) -> bool { self.starts.is_some() || self.column.get_cardinality().is_multivalue() }
}
struct Through<T, F> { values: Arc<dyn ColumnValues<T>>, of: F }
impl<T: PartialOrd + Copy + Default + std::fmt::Debug + Send + Sync + 'static, U: PartialOrd + Copy + Default + std::fmt::Debug + Send + Sync + 'static, F: Fn(T) -> U + Send + Sync + 'static> ColumnValues<U> for Through<T, F> {
    fn get_val(&self, row: u32) -> U { (self.of)(self.values.get_val(row)) }
    // Nobody asks for these: only counting goes through here.
    fn min_value(&self) -> U { U::default() }
    fn max_value(&self) -> U { U::default() }
    fn num_vals(&self) -> u32 { self.values.num_vals() }
}
/// The decimals of a `scaled_float` field, which are whole numbers of steps. Elasticsearch multiplies those by the size of a step,
/// so 328 steps of 0.01 are 3.2800000000000002 there, though 3.28 is what's stored.
struct Steps<T> { values: Arc<dyn ColumnValues<T>>, scale: f64 }
pub fn steps(n: f64, scale: f64) -> f64 { (n * scale).round() * (1.0 / scale) }
impl ColumnValues<f64> for Steps<f64> {
    fn get_val(&self, row: u32) -> f64 { steps(self.values.get_val(row), self.scale) }
    fn min_value(&self) -> f64 { steps(self.values.min_value(), self.scale) }
    fn max_value(&self) -> f64 { steps(self.values.max_value(), self.scale) }
    fn num_vals(&self) -> u32 { self.values.num_vals() }
}
/// The same, as numbers in the same order.
impl ColumnValues<u64> for Steps<u64> {
    fn get_val(&self, row: u32) -> u64 { f64_key(steps(key_f64(self.values.get_val(row)), self.scale)) }
    fn min_value(&self) -> u64 { f64_key(steps(key_f64(self.values.min_value()), self.scale)) }
    fn max_value(&self) -> u64 { f64_key(steps(key_f64(self.values.max_value()), self.scale)) }
    fn num_vals(&self) -> u32 { self.values.num_vals() }
}
/// How many steps of a type's decimals are in one, if it has any.
pub fn scale(ty: &Type) -> Option<f64> { match ty { Type::Float(Precision::Scaled(s)) => Some(*s), _ => None } }
pub fn floats(reader: &SegmentReader, slot: &str, ty: &Type) -> tantivy::Result<Option<Column<f64>>> {
    Ok(reader.fast_fields().column_opt::<f64>(slot)?.map(|c| match scale(ty) { None => c, Some(scale) => Column { index: c.index, values: Arc::new(Steps { values: c.values, scale }) } }))
}
/// Any kind of number, as whole numbers in the same order.
pub fn keys(reader: &SegmentReader, slot: &str, scale: Option<f64>) -> tantivy::Result<Option<Column<u64>>> {
    Ok(reader.fast_fields().u64_lenient(slot)?.map(|(c, _)| match scale { None => c, Some(scale) => Column { index: c.index, values: Arc::new(Steps { values: c.values, scale }) } }))
}
pub fn i64_key(v: i64) -> u64 { (v as u64) ^ (1 << 63) }
pub fn f64_key(v: f64) -> u64 { let b = v.to_bits(); if v.is_sign_negative() { !b } else { b ^ (1 << 63) } }
pub fn key_f64(k: u64) -> f64 { f64::from_bits(if k >> 63 == 1 { k ^ (1 << 63) } else { !k }) }

/// `first` has the number of each record's first object, and `objects` says which of its objects each value is of.
pub fn starts(objects: &Column<i64>, first: &[u32]) -> Starts {
    let mut starts = vec![0u32; first.last().map_or(0, |n| *n as usize) + 1];
    for (d, first) in first[..first.len() - 1].iter().enumerate() { for o in objects.values_for_doc(d as u32) { starts[*first as usize + o as usize + 1] += 1 } }
    let mut end = 0;
    for s in &mut starts { end += *s; *s = end }
    Arc::new(starts)
}

/// The words of a field in one segment, by their number in alphabetical order. For one key of a `flattened` field,
/// which shares its column with the other keys, only that key's words.
#[derive(Clone)]
pub struct Words { column: StrColumn, starts: Option<Starts>, pub range: Range<u64>, skip: usize, whole: bool, /** Whether a record can have the same word several times, when a script gave them. */ pub again: bool }

impl Words {
    pub fn open(reader: &SegmentReader, f: &FieldDef, slot: &str) -> tantivy::Result<Option<Words>> {
        let Some(column) = reader.fast_fields().str(slot)? else { return Ok(None) };
        let all = column.num_terms() as u64;
        let Some(key) = &f.key else { return Ok(Some(Words { range: 0..all, column, starts: None, skip: 0, whole: true, again: false })) };
        let first = |word: String| -> tantivy::Result<u64> { Ok(match column.dictionary().term_ord_or_next(word)? { tantivy::columnar::TermOrdHit::Exact(o) | tantivy::columnar::TermOrdHit::Next(o) => o.min(all) }) };
        Ok(Some(Words { range: first(format!("{key}\0"))?..first(format!("{key}\u{1}"))?, skip: key.len() + 1, column: column.clone(), starts: None, whole: false, again: false }))
    }
    /// Those that were worked out for a search.
    pub fn made(column: StrColumn) -> Self { Words { range: 0..column.num_terms() as u64, column, starts: None, skip: 0, whole: true, again: true } }
    /// The words of objects instead of records.
    pub fn within(self, starts: Option<Starts>) -> Self { Words { starts, ..self } }
    /// Whether a record can have several.
    pub fn many(&self) -> bool { !self.whole || self.starts.is_some() || self.column.ords().get_cardinality().is_multivalue() }
    /// An object can have the same word twice. In records, each is there once.
    pub fn repeats(&self) -> bool { self.again || self.starts.is_some() }
    pub fn of(&self, d: DocId) -> impl Iterator<Item = u64> + '_ {
        let ords = self.column.ords();
        let rows = match &self.starts { None => ords.index.value_row_ids(d), Some(s) => s[d as usize]..s[d as usize + 1] };
        rows.map(|r| ords.values.get_val(r)).filter(|o| self.whole || self.range.contains(o))
    }
    pub fn has(&self, d: DocId) -> bool { self.of(d).next().is_some() }
    pub fn ords(&self) -> &tantivy::columnar::Column<u64> { self.column.ords() }
    pub fn len(&self) -> usize { self.column.num_terms() }
    pub fn text(&self, ord: u64) -> std::io::Result<String> { let mut s = String::new(); self.column.ord_to_str(ord, &mut s)?; Ok(s.split_off(self.skip)) }
    /// The number of a word, or of the first one after it.
    pub fn find(&self, f: &FieldDef, word: &str) -> std::io::Result<Result<u64, u64>> {
        Ok(match self.column.dictionary().term_ord_or_next(f.word(word))? { tantivy::columnar::TermOrdHit::Exact(o) => Ok(o), tantivy::columnar::TermOrdHit::Next(o) => Err(o.min(self.range.end)) })
    }
    /// The words with these numbers, which must be in order. Much faster than looking up each one.
    pub fn each(&self, ords: impl Iterator<Item = u64> + Clone, mut f: impl FnMut(u64, &str)) -> Res<()> {
        let mut at = ords.clone();
        self.column.dictionary().sorted_ords_to_term_cb(ords, |t| { f(at.next().unwrap(), std::str::from_utf8(&t[self.skip..]).map_err(std::io::Error::other)?); Ok(()) })?;
        Ok(())
    }
}
