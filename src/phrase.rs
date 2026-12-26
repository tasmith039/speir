//! Words and phrases scored the way Lucene does it, where Tantivy has nothing for it or scores them differently: words
//! that may be apart (`slop`: the further apart, the less a match counts), phrases with several words that will do in one
//! place, synonyms, and everything in a field whose length isn't its number of words.
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use tantivy::fieldnorm::FieldNormReader;
use tantivy::postings::{Postings, SegmentPostings};
use tantivy::query::{Bm25StatisticsProvider, EmptyScorer, EnableScoring, Explanation, Query, Scorer, Weight};
use tantivy::schema::{Field, IndexRecordOption};
use tantivy::{DocId, DocSet, Score, SegmentReader, TERMINATED, TantivyError, Term};

/// At least two positions, each with the words that may be there.
#[derive(Clone, Debug)]
pub struct Phrase { pub field: Field, pub lengths: Field, pub parts: Vec<(usize, Vec<Term>)>, pub slop: u32 }

impl Query for Phrase {
    fn weight(&self, scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> {
        let bm25 = match scoring {
            EnableScoring::Enabled { statistics_provider: stats, .. } => Some(Bm25::new(stats, self.field, self.parts.iter().flat_map(|(_, terms)| terms))?),
            _ => None,
        };
        Ok(Box::new(PhraseWeight { phrase: self.clone(), bm25 }))
    }
}

/// The score of something made of several words: as rare as all of them together.
#[derive(Clone, Copy, Debug)]
pub struct Bm25 { weight: f32, average: f32 }
impl Bm25 {
    pub fn new<'t>(stats: &dyn Bm25StatisticsProvider, field: Field, words: impl Iterator<Item = &'t Term>) -> tantivy::Result<Self> {
        Ok(Bm25::of(stats.total_num_docs()?, stats.total_num_tokens(field)?, words.map(|t| stats.doc_freq(t)).collect::<tantivy::Result<Vec<_>>>()?))
    }
    /// The same from how many records there are, how many words they have together, and how many have each of these.
    pub fn of(docs: u64, tokens: u64, having: impl IntoIterator<Item = u64>) -> Self {
        let idf: f64 = having.into_iter().filter(|n| *n > 0).map(|n| (1.0 + (docs.saturating_sub(n) as f64 + 0.5) / (n as f64 + 0.5)).ln() as f32 as f64).sum();
        Bm25 { weight: idf as f32 * 2.2, average: tokens as f32 / docs as f32 }
    }
    /// For words that count as one: as rare as the most common of them.
    fn as_one(stats: &dyn Bm25StatisticsProvider, field: Field, words: &[Term]) -> tantivy::Result<Self> {
        let mut most: Option<(u64, &Term)> = None;
        for t in words { let n = stats.doc_freq(t)?; if most.is_none_or(|m| n > m.0) { most = Some((n, t)) } }
        Bm25::new(stats, field, most.map(|m| m.1).into_iter())
    }
    pub fn boosted(self, boost: f32) -> Self { Bm25 { weight: self.weight * boost, ..self } }
    /// In this form to round like Lucene.
    pub fn score(self, often: f32, length: u32) -> f32 { self.weight - self.weight / (1.0 + often * (1.0 / (1.2 * (0.25 + 0.75 * length as f32 / self.average)))) }
}
struct PhraseWeight { phrase: Phrase, bm25: Option<Bm25> }

impl Weight for PhraseWeight {
    fn scorer(&self, reader: &SegmentReader, boost: Score) -> tantivy::Result<Box<dyn Scorer>> {
        let index = reader.inverted_index(self.phrase.field)?;
        let mut parts = vec![];
        for (offset, terms) in &self.phrase.parts {
            let mut postings = vec![];
            for t in terms { postings.extend(index.read_postings(t, IndexRecordOption::WithFreqsAndPositions)?) }
            if postings.is_empty() { return Ok(Box::new(EmptyScorer)) }
            parts.push(Part { offset: *offset as i64, postings, positions: vec![] });
        }
        let bm25 = self.bm25.map(|b| b.boosted(boost));
        let mut scorer = PhraseScorer { parts, slop: self.phrase.slop as i64, norms: reader.get_fieldnorms_reader(self.phrase.lengths)?, bm25, doc: 0, frequency: 0.0, buffer: vec![] };
        scorer.find(0);
        Ok(Box::new(scorer))
    }

    fn explain(&self, reader: &SegmentReader, doc: DocId) -> tantivy::Result<Explanation> {
        let mut scorer = self.scorer(reader, 1.0)?;
        if scorer.doc() > doc || scorer.seek(doc) != doc { return Err(TantivyError::InvalidArgument(format!("document {doc} doesn't match"))) }
        Ok(Explanation::new("phrase", scorer.score()))
    }
}

pub struct Part { pub offset: i64, pub postings: Vec<SegmentPostings>, pub positions: Vec<i64> }
struct PhraseScorer { parts: Vec<Part>, slop: i64, norms: FieldNormReader, bm25: Option<Bm25>, doc: DocId, frequency: f32, buffer: Vec<u32> }

impl PhraseScorer {
    /// Go to the first matching record from `target` on.
    fn find(&mut self, mut target: DocId) -> DocId {
        'next: while target < TERMINATED {
            for part in &mut self.parts {
                let doc = part.postings.iter_mut().map(|p| if p.doc() < target { p.seek(target) } else { p.doc() }).min().unwrap_or(TERMINATED);
                if doc > target { target = doc; continue 'next }
            }
            for part in &mut self.parts {
                part.positions.clear();
                for p in part.postings.iter_mut().filter(|p| p.doc() == target) {
                    p.positions(&mut self.buffer);
                    part.positions.extend(self.buffer.iter().map(|x| *x as i64 - part.offset));
                }
                if part.postings.len() > 1 { part.positions.sort_unstable() }
            }
            self.frequency = if self.slop == 0 { exact(&self.parts) } else { sloppy(&self.parts, self.slop) };
            if self.frequency > 0.0 { break }
            target += 1;
        }
        self.doc = target.min(TERMINATED);
        self.doc
    }
}

pub fn exact(parts: &[Part]) -> f32 {
    parts[0].positions.iter().filter(|p| parts[1..].iter().all(|other| other.positions.binary_search(p).is_ok())).count() as f32
}

/// Lucene's `SloppyPhraseMatcher` for phrases without a repeated word. Always move the word that is furthest behind,
/// and count each closest arrangement as 1 / (1 + how far apart it is).
pub fn sloppy(parts: &[Part], slop: i64) -> f32 {
    let mut end = parts.iter().map(|p| p.positions[0]).max().unwrap();
    let mut queue: BinaryHeap<_> = parts.iter().enumerate().map(|(i, p)| Reverse((p.positions[0], p.offset, i))).collect();
    let (mut at, mut total) = (vec![0; parts.len()], 0.0);
    let count = |length: i64| if length <= slop { 1.0 / (1.0 + length as f32) } else { 0.0 };
    loop {
        let Reverse((start, offset, i)) = queue.pop().unwrap();
        let Reverse((next, ..)) = *queue.peek().unwrap();
        let mut length = end - start;
        loop {
            at[i] += 1;
            let Some(&position) = parts[i].positions.get(at[i]) else { return total + count(length) };
            end = end.max(position);
            if position > next { queue.push(Reverse((position, offset, i))); total += count(length); break }
            length = length.min(end - position);
        }
    }
}

impl DocSet for PhraseScorer {
    fn advance(&mut self) -> DocId { if self.doc < TERMINATED { self.find(self.doc + 1) } else { TERMINATED } }
    fn seek(&mut self, target: DocId) -> DocId { if target > self.doc { self.find(target) } else { self.doc } }
    fn doc(&self) -> DocId { self.doc }
    fn size_hint(&self) -> u32 { self.parts.iter().map(|p| p.postings.iter().map(|x| x.size_hint()).sum()).min().unwrap_or(0) }
}

impl Scorer for PhraseScorer {
    fn score(&mut self) -> Score {
        self.bm25.map_or(1.0, |b| b.score(self.frequency, self.norms.fieldnorm(self.doc)))
    }
}

/// Any of these words, which count as if they were the same one. Also a single word, when the length of its field is kept
/// apart.
#[derive(Clone, Debug)]
pub struct Same { pub field: Field, pub lengths: Field, pub words: Vec<Term> }
impl Query for Same {
    fn weight(&self, scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> {
        let bm25 = match scoring { EnableScoring::Enabled { statistics_provider: stats, .. } => Some(Bm25::as_one(stats, self.field, &self.words)?), _ => None };
        Ok(Box::new(SameWeight { query: self.clone(), bm25 }))
    }
}
struct SameWeight { query: Same, bm25: Option<Bm25> }
impl Weight for SameWeight {
    fn scorer(&self, reader: &SegmentReader, boost: Score) -> tantivy::Result<Box<dyn Scorer>> {
        let index = reader.inverted_index(self.query.field)?;
        let mut postings = vec![];
        for t in &self.query.words { postings.extend(index.read_postings(t, if self.bm25.is_some() { IndexRecordOption::WithFreqs } else { IndexRecordOption::Basic })?) }
        if postings.is_empty() { return Ok(Box::new(EmptyScorer)) }
        let doc = postings.iter().map(|p| p.doc()).min().unwrap_or(TERMINATED);
        Ok(Box::new(SameScorer { postings, norms: reader.get_fieldnorms_reader(self.query.lengths)?, bm25: self.bm25.map(|b| b.boosted(boost)), doc }))
    }
    fn explain(&self, reader: &SegmentReader, doc: DocId) -> tantivy::Result<Explanation> {
        let mut scorer = self.scorer(reader, 1.0)?;
        if scorer.doc() > doc || scorer.seek(doc) != doc { return Err(TantivyError::InvalidArgument(format!("document {doc} doesn't match"))) }
        Ok(Explanation::new("words", scorer.score()))
    }
}
struct SameScorer { postings: Vec<SegmentPostings>, norms: FieldNormReader, bm25: Option<Bm25>, doc: DocId }
impl DocSet for SameScorer {
    fn advance(&mut self) -> DocId {
        if self.doc == TERMINATED { return TERMINATED }
        let now = self.doc;
        self.doc = self.postings.iter_mut().map(|p| if p.doc() == now { p.advance() } else { p.doc() }).min().unwrap_or(TERMINATED);
        self.doc
    }
    fn seek(&mut self, target: DocId) -> DocId {
        if target > self.doc { self.doc = self.postings.iter_mut().map(|p| if p.doc() < target { p.seek(target) } else { p.doc() }).min().unwrap_or(TERMINATED) }
        self.doc
    }
    fn doc(&self) -> DocId { self.doc }
    fn size_hint(&self) -> u32 { self.postings.iter().map(|p| p.size_hint()).max().unwrap_or(0) }
}
impl Scorer for SameScorer {
    fn score(&mut self) -> Score {
        let Some(bm25) = self.bm25 else { return 1.0 };
        let often: u32 = self.postings.iter().filter(|p| p.doc() == self.doc).map(|p| p.term_freq()).sum();
        bm25.score(often as f32, self.norms.fieldnorm(self.doc))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(positions: &[&[i64]]) -> Vec<Part> {
        positions.iter().enumerate().map(|(i, p)| Part { offset: i as i64, postings: vec![], positions: p.iter().map(|x| x - i as i64).collect() }).collect()
    }

    #[test]
    fn closer_words_count_more() {
        assert_eq!(sloppy(&parts(&[&[3], &[4]]), 2), 1.0); // next to each other
        assert_eq!(sloppy(&parts(&[&[3], &[5]]), 2), 0.5); // one word between
        assert_eq!(sloppy(&parts(&[&[4], &[3]]), 2), 1.0 / 3.0); // the other way round
        assert_eq!(sloppy(&parts(&[&[4], &[3]]), 1), 0.0);
        assert_eq!(sloppy(&parts(&[&[0, 9], &[2, 10]]), 2), 1.5);
        assert_eq!(exact(&parts(&[&[0, 9], &[2, 10]])), 1.0);
    }
}
