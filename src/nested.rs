//! The `nested` query: conditions that one object in a list must meet together.
//!
//! Elasticsearch stores each object as a hidden record. Here a field inside a nested object is a normal field with a
//! companion that says which object each value came from. The index first finds records that meet every condition
//! somewhere, then each of those is checked object by object.
use std::ops::Bound;
use std::sync::Arc;
use tantivy::columnar::{Column, StrColumn};
use tantivy::query::{EnableScoring, Explanation, Query, Scorer, Weight};
use tantivy::{DocId, DocSet, Score, SegmentReader, TERMINATED, TantivyError};

/// A field's column, and the column that says which object each value came from.
#[derive(Clone, Debug)]
pub struct Place { pub values: String, pub objects: String }

#[derive(Clone, Debug)]
pub enum Test {
    Always,
    Never,
    /// Any value at all, given the column that says which object each value came from.
    Exists(String),
    Words(Place, Vec<String>),
    /// Whole numbers, dates and booleans in any of these ranges.
    Ints(Place, Vec<(Bound<i64>, Bound<i64>)>),
    Floats(Place, Vec<(Bound<f64>, Bound<f64>)>),
    Every(Vec<Test>),
    AtLeast(usize, Vec<Test>),
    Not(Box<Test>),
}

#[derive(Clone, Debug)]
pub struct Nested { pub candidates: Arc<dyn Query>, pub test: Test, pub count: String }
impl Query for Nested {
    fn weight(&self, scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> {
        let off = match scoring { EnableScoring::Enabled { searcher, .. } => EnableScoring::disabled_from_searcher(searcher), off => off };
        Ok(Box::new(NestedWeight { candidates: self.candidates.weight(off)?, query: self.clone() }))
    }
}
struct NestedWeight { candidates: Box<dyn Weight>, query: Nested }
impl Weight for NestedWeight {
    fn scorer(&self, reader: &SegmentReader, _: Score) -> tantivy::Result<Box<dyn Scorer>> {
        let mut s = NestedScorer { candidates: self.candidates.scorer(reader, 1.0)?, check: Check::open(&self.query.test, reader)?, count: reader.fast_fields().column_opt(&self.query.count)? };
        s.settle();
        Ok(Box::new(s))
    }
    fn explain(&self, reader: &SegmentReader, doc: DocId) -> tantivy::Result<Explanation> {
        let mut scorer = self.scorer(reader, 1.0)?;
        if scorer.doc() > doc || scorer.seek(doc) != doc { return Err(TantivyError::InvalidArgument(format!("document {doc} doesn't match"))) }
        Ok(Explanation::new("nested", 1.0))
    }
}

struct NestedScorer { candidates: Box<dyn Scorer>, check: Check, count: Option<Column<i64>> }
impl NestedScorer {
    fn matches(&self, doc: DocId) -> bool { (0..self.count.as_ref().and_then(|c| c.first(doc)).unwrap_or(0)).any(|object| self.check.passes(doc, object)) }
    /// Move on until the current candidate really matches.
    fn settle(&mut self) -> DocId {
        loop {
            let doc = self.candidates.doc();
            if doc == TERMINATED || self.matches(doc) { return doc }
            self.candidates.advance();
        }
    }
}
impl DocSet for NestedScorer {
    fn advance(&mut self) -> DocId { self.candidates.advance(); self.settle() }
    fn seek(&mut self, target: DocId) -> DocId { if target > self.doc() { self.candidates.seek(target); } self.settle() }
    fn doc(&self) -> DocId { self.candidates.doc() }
    fn size_hint(&self) -> u32 { self.candidates.size_hint() }
}
impl Scorer for NestedScorer { fn score(&mut self) -> Score { 1.0 } }

/// A test with its columns opened on one segment.
enum Check {
    Always,
    Never,
    Exists(Column<i64>),
    Words(StrColumn, Column<i64>, Vec<u64>),
    Ints(Column<i64>, Column<i64>, Vec<(Bound<i64>, Bound<i64>)>),
    Floats(Column<f64>, Column<i64>, Vec<(Bound<f64>, Bound<f64>)>),
    Every(Vec<Check>),
    AtLeast(usize, Vec<Check>),
    Not(Box<Check>),
}
fn within<T: PartialOrd>(v: T, ranges: &[(Bound<T>, Bound<T>)]) -> bool {
    ranges.iter().any(|(low, high)| (match low { Bound::Included(x) => v >= *x, Bound::Excluded(x) => v > *x, Bound::Unbounded => true }) && (match high { Bound::Included(x) => v <= *x, Bound::Excluded(x) => v < *x, Bound::Unbounded => true }))
}
/// Whether this object has a value that passes. The two columns list a record's values in the same order.
fn has<T: PartialOrd + Copy + std::fmt::Debug + Send + Sync + 'static>(values: &Column<T>, objects: &Column<i64>, doc: DocId, object: i64, test: impl Fn(T) -> bool) -> bool {
    values.values_for_doc(doc).zip(objects.values_for_doc(doc)).any(|(v, o)| o == object && test(v))
}
impl Check {
    fn open(test: &Test, reader: &SegmentReader) -> tantivy::Result<Check> {
        let fast = reader.fast_fields();
        let all = |tests: &[Test]| tests.iter().map(|t| Check::open(t, reader)).collect::<tantivy::Result<Vec<_>>>();
        Ok(match test {
            Test::Always => Check::Always,
            Test::Never => Check::Never,
            Test::Exists(objects) => fast.column_opt(objects)?.map_or(Check::Never, Check::Exists),
            Test::Words(place, words) => match fast.str(&place.values)? {
                None => Check::Never,
                Some(column) => {
                    let mut ids = vec![];
                    for w in words { ids.extend(column.dictionary().term_ord(w)?) }
                    let Some(objects) = fast.column_opt(&place.objects)? else { return Ok(Check::Never) };
                    Check::Words(column, objects, ids)
                }
            },
            Test::Ints(place, ranges) => match (fast.column_opt(&place.values)?, fast.column_opt(&place.objects)?) { (Some(v), Some(o)) => Check::Ints(v, o, ranges.clone()), _ => Check::Never },
            Test::Floats(place, ranges) => match (fast.column_opt(&place.values)?, fast.column_opt(&place.objects)?) { (Some(v), Some(o)) => Check::Floats(v, o, ranges.clone()), _ => Check::Never },
            Test::Every(t) => Check::Every(all(t)?),
            Test::AtLeast(n, t) => Check::AtLeast(*n, all(t)?),
            Test::Not(t) => Check::Not(Box::new(Check::open(t, reader)?)),
        })
    }
    fn passes(&self, doc: DocId, object: i64) -> bool {
        match self {
            Check::Always => true,
            Check::Never => false,
            Check::Exists(objects) => objects.values_for_doc(doc).any(|o| o == object),
            Check::Words(values, objects, ids) => !ids.is_empty() && has(values.ords(), objects, doc, object, |v| ids.contains(&v)),
            Check::Ints(values, objects, ranges) => has(values, objects, doc, object, |v| within(v, ranges)),
            Check::Floats(values, objects, ranges) => has(values, objects, doc, object, |v| within(v, ranges)),
            Check::Every(c) => c.iter().all(|c| c.passes(doc, object)),
            Check::AtLeast(n, c) => c.iter().filter(|c| c.passes(doc, object)).count() >= *n,
            Check::Not(c) => !c.passes(doc, object),
        }
    }
}
