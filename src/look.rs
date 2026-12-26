//! Queries that look at the values of each record that might match, because the index alone can't tell: whether a place
//! is within so many kilometres, or a range overlaps another one.
use std::fmt::Debug;
use std::sync::Arc;
use tantivy::query::{EmptyScorer, EnableScoring, Explanation, Query, Scorer, Weight};
use tantivy::{DocId, DocSet, Score, SegmentReader, TERMINATED, TantivyError};

/// What to look for in a field.
pub trait Look: Debug + Send + Sync {
    /// Start on one segment. `None` when nothing in it has a value.
    fn open(&self, reader: &SegmentReader) -> tantivy::Result<Option<Box<dyn See>>>;
    /// What to show the objects of a record with, when that's not only the ones that made it match.
    fn wide(&self) -> Option<&crate::nested::Test> { None }
}
pub trait See: Send + Sync {
    /// What a record scores, if it matches. `mine` says which of its values count, by their place among them.
    fn see(&self, doc: DocId, mine: &dyn Fn(usize) -> bool) -> Option<f64>;
    /// The same with a boost, for those that have to round after it.
    fn score(&self, doc: DocId, mine: &dyn Fn(usize) -> bool, boost: f32) -> Option<f64> { self.see(doc, mine).map(|s| f64::from((f64::from(boost) * s) as f32)) }
}

#[derive(Clone, Debug)]
pub struct Scan { pub candidates: Arc<dyn Query>, pub look: Arc<dyn Look> }
impl Query for Scan {
    fn weight(&self, scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> {
        let off = match scoring { EnableScoring::Enabled { searcher, .. } => EnableScoring::disabled_from_searcher(searcher), off => off };
        Ok(Box::new(ScanWeight { candidates: self.candidates.weight(off)?, look: self.look.clone() }))
    }
}
struct ScanWeight { candidates: Box<dyn Weight>, look: Arc<dyn Look> }
impl Weight for ScanWeight {
    fn scorer(&self, reader: &SegmentReader, boost: Score) -> tantivy::Result<Box<dyn Scorer>> {
        let Some(see) = self.look.open(reader)? else { return Ok(Box::new(EmptyScorer)) };
        let mut s = ScanScorer { candidates: self.candidates.scorer(reader, 1.0)?, see, score: 0.0, boost };
        s.settle();
        Ok(Box::new(s))
    }
    fn explain(&self, reader: &SegmentReader, doc: DocId) -> tantivy::Result<Explanation> {
        let mut scorer = self.scorer(reader, 1.0)?;
        if scorer.doc() > doc || scorer.seek(doc) != doc { return Err(TantivyError::InvalidArgument(format!("document {doc} doesn't match"))) }
        Ok(Explanation::new("values", scorer.score()))
    }
}
struct ScanScorer { candidates: Box<dyn Scorer>, see: Box<dyn See>, score: f64, boost: f32 }
impl ScanScorer {
    /// Move on until the current candidate really matches.
    fn settle(&mut self) -> DocId {
        loop {
            let doc = self.candidates.doc();
            if doc == TERMINATED { return doc }
            if let Some(s) = self.see.see(doc, &|_| true) { self.score = s; return doc }
            self.candidates.advance();
        }
    }
}
impl DocSet for ScanScorer {
    fn advance(&mut self) -> DocId { self.candidates.advance(); self.settle() }
    fn seek(&mut self, target: DocId) -> DocId { if target > self.doc() { self.candidates.seek(target); return self.settle() } self.doc() }
    fn doc(&self) -> DocId { self.candidates.doc() }
    fn size_hint(&self) -> u32 { self.candidates.size_hint() }
}
impl Scorer for ScanScorer {
    fn score(&mut self) -> Score { (f64::from(self.boost) * self.score) as f32 }
}
