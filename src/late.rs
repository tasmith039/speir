//! Queries that can only tell by looking at each record, and that take long to look or may fail: scripts, and scores with a
//! minimum. They're asked last, about the records that match everything else.
use std::fmt::Debug;
use std::sync::Arc;
use tantivy::query::{EnableScoring, Explanation, Query, Scorer, Weight};
use tantivy::{DocId, DocSet, Score, SegmentReader, TERMINATED, TantivyError};

pub trait Check: Debug + Send + Sync { fn weight(&self, scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Ready>>; }
pub trait Ready: Send + Sync { fn open(&self, reader: &SegmentReader, boost: Score) -> tantivy::Result<Box<dyn Tell>>; }
pub trait Tell: Send {
    /// What a record scores, if it matches. `before` is what it scored up to here.
    fn tell(&mut self, doc: DocId, before: &mut dyn FnMut() -> Score) -> Option<f64>;
    /// Which of a record's objects to tell about from now on, when it's about those.
    fn about(&mut self, _object: i64) {}
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum When { Must, Not, Maybe }
/// What gives a record another score than the one it had, and the lowest one that counts.
#[derive(Clone, Debug)]
pub struct Turn { pub by: Arc<dyn Check>, pub least: Option<f32>, /** Whether a boost is for the score it works with, rather than the one it gives. */ pub inside: bool }

#[derive(Clone, Debug)]
pub struct Late { first: Arc<dyn Query>, then: Vec<(When, Arc<dyn Check>)>, turn: Option<Turn>, boost: f32, always: Option<f32> }
impl Late {
    /// The records of `first`, as far as the others agree. What those score is added.
    pub fn new(first: Box<dyn Query>, then: Vec<(When, Arc<dyn Check>)>) -> Late { Late { first: first.into(), then, turn: None, boost: 1.0, always: None } }
    pub fn turned(first: Box<dyn Query>, turn: Turn) -> Late { Late { turn: Some(turn), ..Late::new(first, vec![]) } }
    pub fn boosted(self, by: f32) -> Late { Late { boost: self.boost * by, ..self } }
    /// The same records, with this score each.
    pub fn always(self, score: f32) -> Late { Late { always: Some(score), boost: 1.0, turn: self.turn.filter(|t| t.least.is_some()), ..self } }
    fn weigh(&self, scoring: EnableScoring<'_>) -> tantivy::Result<LateWeight> {
        // A lowest score needs the score, even where nothing else does.
        let least = self.turn.as_ref().is_some_and(|t| t.least.is_some());
        let (scored, off) = match scoring { EnableScoring::Enabled { searcher, .. } => (true, EnableScoring::disabled_from_searcher(searcher)), off => (false, off) };
        let all = scored && self.always.is_none();
        let first = match scoring { EnableScoring::Disabled { searcher_opt: Some(s), .. } if least => self.first.weight(EnableScoring::enabled_from_searcher(s))?, on if least || all => self.first.weight(on)?, _ => self.first.weight(off)? };
        let then = self.then.iter().map(|(w, a)| Ok((*w, a.weight(if all && *w != When::Not { scoring } else { off })?))).filter(|t| all || !matches!(t, Ok((When::Maybe, _)))).collect::<tantivy::Result<_>>()?;
        let turn = self.turn.as_ref().filter(|_| least || all).map(|t| Ok::<_, TantivyError>((t.by.weight(off)?, t.least, t.inside))).transpose()?;
        Ok(LateWeight { first, then, turn, boost: self.boost, always: self.always })
    }
}
impl Query for Late { fn weight(&self, scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> { Ok(Box::new(self.weigh(scoring)?)) } }
impl Check for Late { fn weight(&self, scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Ready>> { Ok(Box::new(self.weigh(scoring)?)) } }

type Turned<T> = Option<(Box<T>, Option<f32>, bool)>;
pub struct LateWeight { first: Box<dyn Weight>, then: Vec<(When, Box<dyn Ready>)>, turn: Turned<dyn Ready>, boost: f32, always: Option<f32> }
impl LateWeight {
    fn looking(&self, reader: &SegmentReader, boost: Score) -> tantivy::Result<Looking> {
        // One that's the same for every record has nothing to do with what they score inside.
        let (always, boost) = match self.always { Some(s) => (Some(s * boost * self.boost), 1.0), None => (None, boost * self.boost) };
        // A boost goes to the innermost queries, as it can be lost on the way there.
        let (inside, boost) = if self.turn.as_ref().is_none_or(|t| t.2) { (boost, 1.0) } else { (1.0, boost) };
        Ok(Looking {
            first: self.first.scorer(reader, inside)?,
            then: self.then.iter().map(|(w, r)| Ok((*w, r.open(reader, inside)?))).collect::<tantivy::Result<_>>()?,
            turn: self.turn.as_ref().map(|(r, least, _)| Ok::<_, TantivyError>((r.open(reader, 1.0)?, *least))).transpose()?,
            boost, always, added: 0.0, score: None,
        })
    }
}
impl Weight for LateWeight {
    fn scorer(&self, reader: &SegmentReader, boost: Score) -> tantivy::Result<Box<dyn Scorer>> {
        let mut s = self.looking(reader, boost)?;
        s.settle();
        Ok(Box::new(s))
    }
    fn explain(&self, reader: &SegmentReader, doc: DocId) -> tantivy::Result<Explanation> {
        let mut s = self.looking(reader, 1.0)?;
        if !s.has(doc) { return Err(TantivyError::InvalidArgument(format!("document {doc} doesn't match"))) }
        Ok(Explanation::new("score", s.score()))
    }
}
impl Ready for LateWeight { fn open(&self, reader: &SegmentReader, boost: Score) -> tantivy::Result<Box<dyn Tell>> { Ok(Box::new(self.looking(reader, boost)?)) } }

pub struct Looking { first: Box<dyn Scorer>, then: Vec<(When, Box<dyn Tell>)>, turn: Option<(Box<dyn Tell>, Option<f32>)>, boost: f32, always: Option<f32>, added: f64, score: Option<f32> }
impl Looking {
    /// Whether the record that `first` is at really matches.
    fn check(&mut self) -> bool {
        let doc = self.first.doc();
        (self.added, self.score) = (0.0, None);
        for (when, t) in &mut self.then {
            let first = &mut self.first;
            match (*when, t.tell(doc, &mut || first.score())) { (When::Must, None) | (When::Not, Some(_)) => return false, (When::Not, None) | (When::Maybe, None) => {} (_, Some(s)) => self.added += s }
        }
        if let Some(least) = self.turn.as_ref().and_then(|t| t.1) { return self.turned() >= least }
        true
    }
    fn settle(&mut self) -> DocId {
        loop { let doc = self.first.doc(); if doc == TERMINATED || self.check() { return doc } self.first.advance(); }
    }
    fn has(&mut self, doc: DocId) -> bool { (if self.first.doc() < doc { self.first.seek(doc) } else { self.first.doc() }) == doc && self.check() }
    /// What it is before `always`, which a lowest score is compared with.
    fn turned(&mut self) -> f32 {
        if let Some(s) = self.score { return s }
        let (added, doc) = (self.added, self.first.doc());
        let first = &mut self.first;
        let mut before = || (f64::from(first.score()) + added) as f32;
        let s = match &mut self.turn { None => before(), Some((t, _)) => t.tell(doc, &mut before).unwrap_or(0.0) as f32 } * self.boost;
        self.score = Some(s);
        s
    }
}
impl DocSet for Looking {
    fn advance(&mut self) -> DocId { self.first.advance(); self.settle() }
    fn seek(&mut self, target: DocId) -> DocId { if target <= self.first.doc() { return self.first.doc() } self.first.seek(target); self.settle() }
    fn doc(&self) -> DocId { self.first.doc() }
    fn size_hint(&self) -> u32 { self.first.size_hint() }
    fn cost(&self) -> u64 { self.first.cost().saturating_mul(100) }
}
impl Scorer for Looking { fn score(&mut self) -> Score { if let Some(s) = self.always { return s } self.turned() } }
impl Tell for Looking { fn tell(&mut self, doc: DocId, _: &mut dyn FnMut() -> Score) -> Option<f64> { self.has(doc).then(|| f64::from(self.score())) } }

/// Any query, to ask about some records without looking at others in between.
pub enum Each { Plain(Box<dyn Weight>), Late(LateWeight) }
pub enum EachOpen { Plain(Box<dyn Scorer>), Late(Looking) }
impl Each {
    pub fn new(q: &dyn Query, scoring: EnableScoring<'_>) -> tantivy::Result<Each> { Ok(match q.downcast_ref::<Late>() { Some(l) => Each::Late(l.weigh(scoring)?), None => Each::Plain(q.weight(scoring)?) }) }
    pub fn open(&self, reader: &SegmentReader) -> tantivy::Result<EachOpen> { Ok(match self { Each::Plain(w) => EachOpen::Plain(w.scorer(reader, 1.0)?), Each::Late(w) => EachOpen::Late(w.looking(reader, 1.0)?) }) }
}
impl EachOpen {
    /// Whether a record matches. They have to be asked about in order.
    pub fn has(&mut self, doc: DocId) -> bool { match self { EachOpen::Plain(s) => (if s.doc() < doc { s.seek(doc) } else { s.doc() }) == doc, EachOpen::Late(l) => l.has(doc) } }
    /// What the last one that matched scores.
    pub fn score(&mut self) -> Score { match self { EachOpen::Plain(s) => s.score(), EachOpen::Late(l) => l.score() } }
}
