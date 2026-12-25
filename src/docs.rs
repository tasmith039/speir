//! Sets of records in one segment, for counting. A large one is one bit per record, so a million records take 125 KB.
use std::sync::Arc;
use tantivy::query::{EmptyScorer, EnableScoring, Explanation, Query, Scorer, Weight};
use tantivy::{DocId, DocSet, Score, SegmentReader, TERMINATED};
use tantivy::index::SegmentId;

pub const BATCH: usize = 256;

#[derive(Clone, Debug)]
pub struct Docs { max: u32, len: u32, set: Set }
#[derive(Clone, Debug)]
enum Set { List(Vec<DocId>), Bits(Vec<u64>) }

impl Docs {
    /// An empty set, for a segment with this many records.
    pub fn new(max: u32) -> Self { Docs { max, len: 0, set: Set::List(vec![]) } }
    pub fn empty_like(&self) -> Self { Docs::new(self.max) }
    pub fn len(&self) -> u32 { self.len }
    /// How many the segment has.
    pub fn most(&self) -> u32 { self.max }
    /// Add a record. They must come in order; adding the last one again does nothing.
    pub fn push(&mut self, doc: DocId) {
        match &mut self.set {
            Set::List(list) => {
                if list.last() == Some(&doc) { return }
                debug_assert!(list.last().is_none_or(|last| *last < doc));
                if list.len() < self.max as usize / 32 { list.push(doc) } else {
                    let mut bits = vec![0u64; self.max as usize / 64 + 1];
                    for d in list.iter().chain([&doc]) { bits[*d as usize / 64] |= 1 << (d % 64) }
                    self.set = Set::Bits(bits);
                }
            }
            Set::Bits(bits) => {
                let (word, bit) = (&mut bits[doc as usize / 64], 1 << (doc % 64));
                if *word & bit != 0 { return }
                *word |= bit;
            }
        }
        self.len += 1;
    }
    pub fn iter(&self) -> Iter<'_> { match &self.set { Set::List(list) => Iter::List(list.iter()), Set::Bits(bits) => Iter::Bits { bits, at: 0, word: bits[0] } } }

    /// The records, a batch at a time.
    pub fn batches(&self, mut f: impl FnMut(&[DocId])) {
        let bits = match &self.set { Set::List(list) => return list.chunks(BATCH).for_each(f), Set::Bits(bits) => bits };
        let (mut batch, mut n) = ([0; BATCH], 0);
        for (i, word) in bits.iter().enumerate() {
            let (mut word, base) = (*word, i as u32 * 64);
            if n + 64 > BATCH { f(&batch[..n]); n = 0 }
            while word != 0 { batch[n] = base + word.trailing_zeros(); n += 1; word &= word - 1 }
        }
        if n > 0 { f(&batch[..n]) }
    }

    /// Call `hit` with each record that a query matches too. Only looks at records in both, whichever is the smaller.
    pub fn each_match(&self, scorer: &mut dyn Scorer, mut hit: impl FnMut(DocId)) {
        let (mut from, mut found) = (0, scorer.doc());
        while found < TERMINATED && let Some(doc) = self.at_or_after(found, &mut from) {
            found = if doc == found { hit(doc); scorer.advance() } else { scorer.seek(doc) };
        }
    }
    /// Those that are in both.
    pub fn both(&self, other: &Docs) -> Docs {
        let (mut out, mut at) = (self.empty_like(), (0, 0));
        let mut next = self.at_or_after(0, &mut at.0);
        while let Some(d) = next && let Some(o) = other.at_or_after(d, &mut at.1) {
            next = if o == d { out.push(d); self.at_or_after(d + 1, &mut at.0) } else { self.at_or_after(o, &mut at.0) };
        }
        out
    }
    /// The first record from `target` on. `from` remembers where the last search ended.
    fn at_or_after(&self, target: DocId, from: &mut usize) -> Option<DocId> {
        match &self.set {
            Set::List(list) => {
                // Gallop: usually it's close by.
                let mut step = 1;
                while list.get(*from + step).is_some_and(|d| *d < target) { *from += step; step *= 2 }
                let end = (*from + step + 1).min(list.len());
                *from += list[*from..end].partition_point(|d| *d < target);
                list.get(*from).copied()
            }
            Set::Bits(bits) => {
                let mut i = target as usize / 64;
                let mut word = bits.get(i)? & (!0 << (target % 64));
                while word == 0 { i += 1; word = *bits.get(i)? }
                Some(i as u32 * 64 + word.trailing_zeros())
            }
        }
    }
}

pub enum Iter<'a> { List(std::slice::Iter<'a, DocId>), Bits { bits: &'a [u64], at: usize, word: u64 } }
impl Iterator for Iter<'_> {
    type Item = DocId;
    #[inline]
    fn next(&mut self) -> Option<DocId> {
        match self {
            Iter::List(i) => i.next().copied(),
            Iter::Bits { bits, at, word } => {
                while *word == 0 { *at += 1; *word = *bits.get(*at)? }
                let bit = word.trailing_zeros();
                *word &= *word - 1;
                Some(*at as u32 * 64 + bit)
            }
        }
    }
}
impl<'a> IntoIterator for &'a Docs {
    type Item = DocId;
    type IntoIter = Iter<'a>;
    fn into_iter(self) -> Iter<'a> { self.iter() }
}

/// These records as a query, to narrow down another one.
#[derive(Clone, Debug)]
pub struct Among(pub Arc<Vec<(SegmentId, Docs)>>);
impl Query for Among {
    fn weight(&self, _: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> { Ok(Box::new(self.clone())) }
}
impl Weight for Among {
    fn scorer(&self, reader: &SegmentReader, _: Score) -> tantivy::Result<Box<dyn Scorer>> {
        let Some(segment) = self.0.iter().position(|(id, _)| *id == reader.segment_id()) else { return Ok(Box::new(EmptyScorer)) };
        let mut s = AmongScorer { docs: self.0.clone(), segment, from: 0, doc: 0 };
        s.go(0);
        Ok(Box::new(s))
    }
    fn explain(&self, _: &SegmentReader, _: DocId) -> tantivy::Result<Explanation> { Ok(Explanation::new("among", 1.0)) }
}
struct AmongScorer { docs: Arc<Vec<(SegmentId, Docs)>>, segment: usize, from: usize, doc: DocId }
impl AmongScorer {
    fn go(&mut self, target: DocId) -> DocId { self.doc = self.docs[self.segment].1.at_or_after(target, &mut self.from).unwrap_or(TERMINATED); self.doc }
}
impl DocSet for AmongScorer {
    fn advance(&mut self) -> DocId { if self.doc < TERMINATED { self.go(self.doc + 1) } else { TERMINATED } }
    fn seek(&mut self, target: DocId) -> DocId { if target > self.doc { self.go(target) } else { self.doc } }
    fn doc(&self) -> DocId { self.doc }
    fn size_hint(&self) -> u32 { self.docs[self.segment].1.len() }
}
impl Scorer for AmongScorer { fn score(&mut self) -> Score { 1.0 } }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lists_and_bits_behave_the_same() {
        for step in [1, 3, 31, 33, 640] {
            let want: Vec<u32> = (0..10_000).step_by(step).collect();
            let mut docs = Docs::new(10_000);
            for d in &want { docs.push(*d); docs.push(*d) }
            assert_eq!((docs.iter().collect::<Vec<_>>(), docs.len()), (want.clone(), want.len() as u32));
            assert_eq!(matches!(docs.set, Set::Bits(_)), step < 32);
            let mut batched: Vec<u32> = vec![];
            docs.batches(|b| batched.extend(b));
            assert_eq!(batched, want);
            for jump in [1, 7, 500, 9_000] {
                let (mut from, mut target) = (0, 0);
                while target < 10_100 { assert_eq!(docs.at_or_after(target, &mut from), want.iter().copied().find(|d| *d >= target), "{step} {target}"); target += jump }
            }
        }
        assert_eq!(Docs::new(5).at_or_after(0, &mut 0), None);
    }
}
