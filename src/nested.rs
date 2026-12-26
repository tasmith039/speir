//! The `nested` query: conditions that one object in a list must meet together.
//!
//! Elasticsearch stores each object as a hidden record. Here a field inside a nested object is a normal field with a
//! companion that says which object each value came from. The index first finds records that meet every condition
//! somewhere, then each of those is checked object by object.
use crate::error::Res;
use crate::late;
use crate::look::{Look, See};
use crate::score::Failed;
use std::collections::HashMap;
use std::ops::Bound;
use std::sync::{Arc, Mutex};
use tantivy::index::SegmentId;
use tantivy::columnar::{Column, StrColumn, TermOrdHit};
use tantivy::query::{EnableScoring, Explanation, Query, Scorer, Weight};
use tantivy::schema::IndexRecordOption;
use tantivy::{DocId, DocSet, Score, Searcher, SegmentReader, TERMINATED, TantivyError, Term};

/// A field's column, and the column that says which object each value came from.
#[derive(Clone, Debug)]
pub struct Place { pub values: String, pub objects: String }

/// For each object of a nested field, the number of the one it's in, in a nested field around it. The columns lead from one
/// to the next. A record's objects are numbered in order, so those in one object come one after the other.
pub struct Up(Vec<Column<i64>>);
impl Up {
    /// `None` when the segment has no such objects.
    pub fn open(columns: &[String], reader: &SegmentReader) -> tantivy::Result<Option<Self>> { Ok(columns.iter().map(|c| reader.fast_fields().column_opt(c)).collect::<tantivy::Result<Option<Vec<_>>>>()?.map(Up)) }
    pub fn of(&self, doc: DocId, object: i64) -> Option<i64> {
        self.0.iter().try_fold(object, |n, c| { let rows = c.index.value_row_ids(doc); u32::try_from(n).ok().filter(|n| *n < rows.end - rows.start).map(|n| c.values.get_val(rows.start + n)) })
    }
    /// The objects that are in this one.
    pub fn within(&self, doc: DocId, object: i64) -> std::ops::Range<i64> {
        let n = self.0.first().map_or(0, |c| { let r = c.index.value_row_ids(doc); i64::from(r.end - r.start) });
        let first = |of: i64| { let (mut low, mut high) = (0, n); while low < high { let mid = (low + high) / 2; if self.of(doc, mid).is_some_and(|o| o < of) { low = mid + 1 } else { high = mid } } low };
        first(object)..first(object + 1)
    }
}

/// Some records, by segment.
#[derive(Clone, Debug)]
pub struct Among(Arc<HashMap<SegmentId, Vec<DocId>>>);
impl Among { pub fn new(searcher: &Searcher, all: &crate::search::Matches) -> Self { Among(Arc::new(searcher.segment_readers().iter().zip(all).map(|(r, docs)| (r.segment_id(), docs.iter().collect())).collect())) } }

#[derive(Clone, Debug)]
pub enum Test {
    Always,
    Never,
    /// Any value at all, given the column that says which object each value came from.
    Exists(String),
    Words(Place, Vec<String>),
    /// Words that look like this, given the field that has them.
    Like(Place, tantivy::schema::Field, Arc<tantivy_fst::Regex>),
    /// Words in any of these ranges.
    Between(Place, Vec<(Bound<String>, Bound<String>)>),
    /// Whole numbers, dates and booleans in any of these ranges.
    Ints(Place, Vec<(Bound<i64>, Bound<i64>)>),
    Floats(Place, Vec<(Bound<f64>, Bound<f64>)>),
    Every(Vec<Test>),
    AtLeast(usize, Vec<Test>),
    Not(Box<Test>),
    /// What an object that passes scores. The rest score nothing.
    Worth(Box<Test>, f32),
    /// Something that looks at the values itself, given the column that says which object each is from. What it finds is
    /// multiplied by the number.
    Look(Arc<dyn Look>, String, f32),
    /// Whether it's in one of these records.
    Record(Among),
    /// Any of these, which scores as the best one, and so much of what the others score.
    Best(Vec<Test>, f32),
    /// The objects in this one, given the columns that lead from them to it.
    Under(Box<Test>, Vec<String>, Join),
    /// The object that this one is in, given the columns that lead to it.
    Above(Box<Test>, Vec<String>),
    /// Those that pass a test, as far as something agrees that has to look at each of them and may fail, such as a script.
    Late(Box<Test>, Asked),
}
/// Something that's asked about objects last.
#[derive(Clone, Debug)]
pub struct Asked { pub by: Arc<dyn late::Check>, /** Whether it says which ones pass, or only what they score. */ pub decides: bool, pub least: Option<f32>, pub boost: f32, /** Whether the boost is for the score it works with, rather than the one it gives. */ pub inside: bool, pub failed: Failed }

impl Test {
    /// The same test, where what's looked at scores so many times as much.
    pub fn times(&self, more: f32) -> Test {
        match self { Test::Look(look, objects, n) => Test::Look(look.clone(), objects.clone(), n * more), Test::Every(t) => Test::Every(t.iter().map(|t| t.times(more)).collect()), t => t.clone() }
    }
    /// The same test, with so many times the score.
    pub fn boosted(&self, by: f32) -> Test {
        let all = |t: &[Test]| t.iter().map(|t| t.boosted(by)).collect();
        match self { Test::Look(look, objects, n) => Test::Look(look.clone(), objects.clone(), n * by), Test::Every(t) => Test::Every(all(t)), Test::AtLeast(n, t) => Test::AtLeast(*n, all(t)), Test::Best(t, tie) => Test::Best(all(t), *tie), Test::Worth(t, s) => Test::Worth(t.clone(), s * by), Test::Under(t, up, join) => Test::Under(Box::new(t.boosted(by)), up.clone(), *join), Test::Late(t, a) => Test::Late(t.clone(), Asked { boost: a.boost * by, ..a.clone() }), t => t.clone() }
    }
    /// What says that something in it went wrong, if anything can.
    fn failed(&self) -> Option<&Failed> {
        match self { Test::Late(_, a) => Some(&a.failed), Test::Every(t) | Test::AtLeast(_, t) | Test::Best(t, _) => t.iter().find_map(Test::failed), Test::Not(t) | Test::Worth(t, _) | Test::Under(t, ..) | Test::Above(t, _) => t.failed(), _ => None }
    }
    /// Whether it's better asked last.
    pub fn is_slow(&self) -> bool { self.failed().is_some() }
    /// The same test, for showing which objects are like what was asked for: see `Look::wide`.
    pub fn wide(&self) -> Test {
        let all = |t: &[Test]| t.iter().map(Test::wide).collect();
        match self { Test::Look(look, _, more) if let Some(t) = look.wide() => t.times(*more), Test::Every(t) => Test::Every(all(t)), Test::AtLeast(n, t) => Test::AtLeast(*n, all(t)), Test::Best(t, tie) => Test::Best(all(t), *tie), Test::Worth(t, s) => Test::Worth(Box::new(t.wide()), *s), Test::Under(t, up, join) => Test::Under(Box::new(t.wide()), up.clone(), *join), Test::Late(t, a) => Test::Late(Box::new(t.wide()), a.clone()), t => t.clone() }
    }
}

/// What a record scores for the objects that match.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Join { Avg, Sum, Max, Min, None }

#[derive(Clone, Debug)]
pub struct Nested { pub candidates: Arc<dyn Query>, pub test: Test, pub count: String, pub join: Join }
impl Query for Nested {
    fn weight(&self, scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> {
        let off = match scoring { EnableScoring::Enabled { searcher, .. } => EnableScoring::disabled_from_searcher(searcher), off => off };
        Ok(Box::new(NestedWeight { candidates: self.candidates.weight(off)?, query: self.clone() }))
    }
}
/// For tests that may fail, which are only to be asked about records that match everything else.
impl late::Check for Nested { fn weight(&self, _: EnableScoring<'_>) -> tantivy::Result<Box<dyn late::Ready>> { Ok(Box::new(self.clone())) } }
impl late::Ready for Nested { fn open(&self, reader: &SegmentReader, boost: Score) -> tantivy::Result<Box<dyn late::Tell>> { Ok(Box::new(NestedTell { objects: Objects::open(&self.test, Some(&self.count), reader)?, join: self.join, boost })) } }
struct NestedTell { objects: Objects, join: Join, boost: f32 }
impl late::Tell for NestedTell { fn tell(&mut self, doc: DocId, _: &mut dyn FnMut() -> Score) -> Option<f64> { if self.join == Join::None { return self.objects.any(doc).then_some(1.0) } self.objects.joined(doc, self.join, self.boost).map(f64::from) } }
struct NestedWeight { candidates: Box<dyn Weight>, query: Nested }
impl Weight for NestedWeight {
    fn scorer(&self, reader: &SegmentReader, boost: Score) -> tantivy::Result<Box<dyn Scorer>> {
        let mut s = NestedScorer { candidates: self.candidates.scorer(reader, 1.0)?, objects: Objects::open(&self.query.test, Some(&self.query.count), reader)?, join: self.query.join, boost };
        s.settle();
        Ok(Box::new(s))
    }
    fn explain(&self, reader: &SegmentReader, doc: DocId) -> tantivy::Result<Explanation> {
        let mut scorer = self.scorer(reader, 1.0)?;
        if scorer.doc() > doc || scorer.seek(doc) != doc { return Err(TantivyError::InvalidArgument(format!("document {doc} doesn't match"))) }
        Ok(Explanation::new("nested", scorer.score()))
    }
}

/// The objects in one segment that pass a test.
pub struct Objects { check: Check, count: Option<Column<i64>>, failed: Option<Failed> }
impl Objects {
    pub fn open(test: &Test, count: Option<&str>, reader: &SegmentReader) -> tantivy::Result<Self> { Ok(Objects { failed: test.failed().cloned(), check: Check::open(test, reader)?, count: count.map(|c| reader.fast_fields().column_opt(c)).transpose()?.flatten() }) }
    fn all(&self, doc: DocId) -> std::ops::Range<i64> { 0..self.count.as_ref().and_then(|c| c.first(doc)).unwrap_or(0) }
    pub fn any(&self, doc: DocId) -> bool { self.all(doc).any(|object| self.check.passes(doc, object)) }
    /// A record's objects that pass, and what each scores.
    pub fn of(&self, doc: DocId) -> impl Iterator<Item = (i64, f32)> + '_ { self.all(doc).filter_map(move |object| Some((object, self.score(doc, object)?))) }
    /// What a record scores, if it has an object that passes.
    fn joined(&self, doc: DocId, join: Join, boost: f32) -> Option<f32> {
        // Each part of the query gets the boost, as that's where Lucene rounds.
        joined(self.all(doc).filter_map(|object| self.check.score(doc, object, boost)), join)
    }
    /// What went wrong with one of them, once they've been looked at.
    pub fn check(&self) -> Res<()> { self.failed.as_ref().map_or(Ok(()), crate::score::Failed::check) }
    pub fn score(&self, doc: DocId, object: i64) -> Option<f32> { self.check.score(doc, object, 1.0).map(|s| s as f32) }
}

fn joined(scores: impl Iterator<Item = f64>, join: Join) -> Option<f32> {
    let (mut n, mut all) = (0u32, 0.0f64);
    for s in scores {
        let s = s as f32 as f64;
        all = match join { _ if n == 0 => s, Join::Max => all.max(s), Join::Min => all.min(s), _ => all + s };
        n += 1;
    }
    (n > 0).then(|| (if join == Join::Avg { all / n as f64 } else { all }) as f32)
}

struct NestedScorer { candidates: Box<dyn Scorer>, objects: Objects, join: Join, boost: f32 }
impl NestedScorer {
    /// Move on until the current candidate really matches.
    fn settle(&mut self) -> DocId {
        loop {
            let doc = self.candidates.doc();
            if doc == TERMINATED || self.objects.any(doc) { return doc }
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
impl Scorer for NestedScorer {
    fn score(&mut self) -> Score {
        if self.join == Join::None { return 1.0 }
        self.objects.joined(self.doc(), self.join, self.boost).unwrap_or(0.0)
    }
}

/// A test with its columns opened on one segment.
enum Check {
    Always,
    Never,
    Exists(Column<i64>),
    Words(StrColumn, Column<i64>, Vec<u64>),
    Between(StrColumn, Column<i64>, Vec<(Bound<u64>, Bound<u64>)>),
    Ints(Column<i64>, Column<i64>, Vec<(Bound<i64>, Bound<i64>)>),
    Floats(Column<f64>, Column<i64>, Vec<(Bound<f64>, Bound<f64>)>),
    Every(Vec<Check>),
    AtLeast(usize, Vec<Check>),
    Not(Box<Check>),
    Worth(Box<Check>, f32),
    Look(Box<dyn See>, Column<i64>, f32),
    Record(Among, SegmentId),
    Best(Vec<Check>, f32),
    Under(Box<Check>, Up, Join),
    Above(Box<Check>, Up),
    Late(Box<Check>, Mutex<Box<dyn late::Tell>>, Asked),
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
                    ids.sort_unstable();
                    Check::Words(column, objects, ids)
                }
            },
            Test::Like(place, field, like) => {
                let words = crate::within::like_this(&*reader.inverted_index(*field)?, *field, like)?;
                return Check::open(&Test::Words(place.clone(), words.iter().filter_map(|w| w.value().as_str().map(str::to_string)).collect()), reader)
            }
            Test::Between(place, ranges) => {
                let (Some(column), Some(objects)) = (fast.str(&place.values)?, fast.column_opt(&place.objects)?) else { return Ok(Check::Never) };
                // The number of a word, or of the first one after it.
                let at = |w: &String| column.dictionary().term_ord_or_next(w).map(|hit| match hit { TermOrdHit::Exact(o) => (o, true), TermOrdHit::Next(o) => (o, false) });
                let ranges = ranges.iter().map(|(low, high)| Ok((
                    match low { Bound::Unbounded => Bound::Unbounded, Bound::Included(w) => Bound::Included(at(w)?.0), Bound::Excluded(w) => { let (o, there) = at(w)?; if there { Bound::Excluded(o) } else { Bound::Included(o) } } },
                    match high { Bound::Unbounded => Bound::Unbounded, Bound::Excluded(w) => Bound::Excluded(at(w)?.0), Bound::Included(w) => { let (o, there) = at(w)?; if there { Bound::Included(o) } else { Bound::Excluded(o) } } },
                ))).collect::<tantivy::Result<_>>()?;
                Check::Between(column, objects, ranges)
            }
            Test::Ints(place, ranges) => match (fast.column_opt(&place.values)?, fast.column_opt(&place.objects)?) { (Some(v), Some(o)) => Check::Ints(v, o, ranges.clone()), _ => Check::Never },
            Test::Floats(place, ranges) => match (fast.column_opt(&place.values)?, fast.column_opt(&place.objects)?) { (Some(v), Some(o)) => Check::Floats(v, o, ranges.clone()), _ => Check::Never },
            // Those that take long are asked last, about what's left.
            Test::Every(t) => { let mut t: Vec<&Test> = t.iter().collect(); t.sort_by_key(|t| t.is_slow()); Check::Every(t.into_iter().map(|t| Check::open(t, reader)).collect::<tantivy::Result<_>>()?) }
            Test::Best(t, tie) => Check::Best(all(t)?, *tie),
            Test::Under(t, up, join) => match Up::open(up, reader)? { Some(up) => Check::Under(Box::new(Check::open(t, reader)?), up, *join), None => Check::Never },
            Test::Above(t, up) => match Up::open(up, reader)? { Some(up) => Check::Above(Box::new(Check::open(t, reader)?), up), None => Check::Never },
            Test::Late(t, a) => Check::Late(Box::new(Check::open(t, reader)?), Mutex::new(a.by.weight(EnableScoring::disabled_from_schema(reader.schema()))?.open(reader, 1.0)?), a.clone()),
            Test::AtLeast(n, t) => Check::AtLeast(*n, all(t)?),
            Test::Not(t) => Check::Not(Box::new(Check::open(t, reader)?)),
            Test::Look(look, objects, times) => match (look.open(reader)?, fast.column_opt(objects)?) { (Some(see), Some(o)) => Check::Look(see, o, *times), _ => Check::Never },
            Test::Record(among) => Check::Record(among.clone(), reader.segment_id()),
            Test::Worth(t, score) => Check::Worth(Box::new(Check::open(t, reader)?), *score),
        })
    }
    fn passes(&self, doc: DocId, object: i64) -> bool {
        match self {
            Check::Always => true,
            Check::Never => false,
            Check::Exists(objects) => objects.values_for_doc(doc).any(|o| o == object),
            Check::Words(values, objects, ids) => !ids.is_empty() && has(values.ords(), objects, doc, object, |v| ids.binary_search(&v).is_ok()),
            Check::Between(values, objects, ranges) => has(values.ords(), objects, doc, object, |v| within(v, ranges)),
            Check::Ints(values, objects, ranges) => has(values, objects, doc, object, |v| within(v, ranges)),
            Check::Floats(values, objects, ranges) => has(values, objects, doc, object, |v| within(v, ranges)),
            Check::Every(c) => c.iter().all(|c| c.passes(doc, object)),
            Check::Best(c, _) => c.iter().any(|c| c.passes(doc, object)),
            Check::Under(c, up, _) => up.within(doc, object).any(|o| c.passes(doc, o)),
            Check::Above(c, up) => up.of(doc, object).is_some_and(|o| c.passes(doc, o)),
            Check::Late(first, _, a) if !a.decides && a.least.is_none() => first.passes(doc, object),
            Check::Late(..) => self.score(doc, object, 1.0).is_some(),
            Check::AtLeast(n, c) => *n == 0 || c.iter().filter(|c| c.passes(doc, object)).count() >= *n,
            Check::Not(c) => !c.passes(doc, object),
            Check::Worth(c, _) => c.passes(doc, object),
            Check::Look(..) => self.seen(doc, object).is_some(),
            Check::Record(among, segment) => among.0.get(segment).is_some_and(|docs| docs.binary_search(&doc).is_ok()),
        }
    }
    fn seen(&self, doc: DocId, object: i64) -> Option<f64> { let Check::Look(see, objects, _) = self else { return None }; see.see(doc, &|i| objects.values_for_doc(doc).nth(i) == Some(object)) }
    /// What an object scores, or `None` if it doesn't pass.
    fn score(&self, doc: DocId, object: i64, boost: f32) -> Option<f64> {
        match self {
            Check::Every(c) => c.iter().map(|c| c.score(doc, object, boost)).sum(),
            Check::AtLeast(n, c) => { let found: Vec<f64> = c.iter().filter_map(|c| c.score(doc, object, boost)).collect(); (found.len() >= *n).then(|| found.iter().sum()) }
            Check::Best(c, tie) => { let found: Vec<f64> = c.iter().filter_map(|c| c.score(doc, object, boost)).collect(); let most = found.iter().copied().reduce(f64::max)?; Some(most + (found.iter().sum::<f64>() - most) * f64::from(*tie)) }
            Check::Under(c, up, join) if *join != Join::None => joined(up.within(doc, object).filter_map(|o| c.score(doc, o, boost)), *join).map(f64::from),
            // (Only objects have a number: nothing is asked about what's no object.)
            Check::Late(first, by, a) => {
                let by_all = a.boost * boost;
                let before = first.score(doc, object, if a.inside { by_all } else { 1.0 }).filter(|_| object >= 0 && a.failed.get().is_none())? as f32;
                let mut by = by.lock().expect("nothing panics with it");
                by.about(object);
                let s = by.tell(doc, &mut || before)? as f32 * if a.inside { 1.0 } else { by_all };
                (a.failed.get().is_none() && a.least.is_none_or(|l| s >= l)).then_some(f64::from(s))
            }
            Check::Worth(c, score) => c.passes(doc, object).then_some((*score * boost) as f64),
            Check::Look(see, objects, times) => see.score(doc, &|i| objects.values_for_doc(doc).nth(i) == Some(object), *times * boost),
            other => other.passes(doc, object).then_some(0.0),
        }
    }
}

/// How many objects in a segment have a value, and how many different ones they have together. Deleted records count
/// until their file is merged, as they do for Lucene.
pub fn counts(reader: &SegmentReader, values: &str, objects: &str) -> tantivy::Result<(u64, u64)> {
    let (Some((values, _)), Some(objects)) = (reader.fast_fields().u64_lenient(values)?, reader.fast_fields().column_opt::<i64>(objects)?) else { return Ok((0, 0)) };
    let (mut having, mut different, mut all) = (0, 0, vec![]);
    for doc in 0..reader.max_doc() {
        all.clear();
        all.extend(objects.values_for_doc(doc).zip(values.values_for_doc(doc)));
        all.sort_unstable();
        all.dedup();
        different += all.len() as u64;
        having += all.chunk_by(|a, b| a.0 == b.0).count() as u64;
    }
    Ok((having, different))
}
/// How many objects in a segment have this value.
pub fn having(reader: &SegmentReader, values: &str, objects: &str, word: &Term) -> tantivy::Result<u64> {
    let fast = reader.fast_fields();
    let Some(objects) = fast.column_opt::<i64>(objects)? else { return Ok(0) };
    let Some(mut docs) = reader.inverted_index(word.field())?.read_postings(word, IndexRecordOption::Basic)? else { return Ok(0) };
    let mut count = |has: &dyn Fn(DocId) -> usize| { let mut n = 0; while docs.doc() != TERMINATED { n += has(docs.doc()); docs.advance(); } n as u64 };
    fn each<T: PartialEq + PartialOrd + Copy + std::fmt::Debug + Send + Sync + 'static>(v: &Column<T>, objects: &Column<i64>, doc: DocId, value: T) -> usize {
        let mut of: Vec<i64> = v.values_for_doc(doc).zip(objects.values_for_doc(doc)).filter(|(v, _)| *v == value).map(|(_, o)| o).collect();
        of.dedup();
        of.len()
    }
    if let Some(s) = word.value().as_str() {
        let Some(words) = fast.str(values)? else { return Ok(0) };
        let Some(ord) = words.dictionary().term_ord(s)? else { return Ok(0) };
        return Ok(count(&|doc| each(words.ords(), &objects, doc, ord)));
    }
    let (Some(numbers), Some(n)) = (fast.column_opt::<i64>(values)?, word.value().as_i64()) else { return Ok(0) };
    Ok(count(&|doc| each(&numbers, &objects, doc, n)))
}
