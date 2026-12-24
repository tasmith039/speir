//! Reading the values of keyword fields back, for sorting and aggregations.
use crate::error::Res;
use crate::mapping::FieldDef;
use std::ops::Range;
use tantivy::columnar::StrColumn;
use tantivy::{DocId, SegmentReader};

/// The words of a field in one segment, by their number in alphabetical order. For one key of a `flattened` field,
/// which shares its column with the other keys, only that key's words.
#[derive(Clone)]
pub struct Words { column: StrColumn, pub range: Range<u64>, skip: usize, whole: bool }

impl Words {
    pub fn open(reader: &SegmentReader, f: &FieldDef, slot: &str) -> tantivy::Result<Option<Words>> {
        let Some(column) = reader.fast_fields().str(slot)? else { return Ok(None) };
        let all = column.num_terms() as u64;
        let Some(key) = &f.key else { return Ok(Some(Words { range: 0..all, column, skip: 0, whole: true })) };
        let first = |word: String| -> tantivy::Result<u64> { Ok(match column.dictionary().term_ord_or_next(word)? { tantivy::columnar::TermOrdHit::Exact(o) | tantivy::columnar::TermOrdHit::Next(o) => o.min(all) }) };
        Ok(Some(Words { range: first(format!("{key}\0"))?..first(format!("{key}\u{1}"))?, skip: key.len() + 1, column: column.clone(), whole: false }))
    }
    /// Whether a record can have several.
    pub fn many(&self) -> bool { !self.whole || self.column.ords().get_cardinality().is_multivalue() }
    pub fn of(&self, d: DocId) -> impl Iterator<Item = u64> + '_ { self.column.ords().values_for_doc(d).filter(|o| self.whole || self.range.contains(o)) }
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
