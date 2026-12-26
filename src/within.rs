//! Words in the texts of nested objects.
//!
//! To the index, the texts that a record's objects have in a field are one text, one after the other. A column beside it says
//! where each of them starts and how long it is, so that every object can be searched, and scored, as the record that it is to
//! Elasticsearch.
use crate::look::{Look, See};
use crate::phrase::{Bm25, Part, exact, sloppy};
use std::sync::{Arc, Mutex};
use tantivy::columnar::Column;
use tantivy::fieldnorm::FieldNormReader;
use tantivy::postings::{Postings, SegmentPostings};
use tantivy::query::{EnableScoring, Query, Weight};
use tantivy::schema::{Field, IndexRecordOption};
use tantivy::tokenizer::{PreTokenizedString, TextAnalyzer, Token, TokenStream};
use tantivy::{DocId, DocSet, InvertedIndexReader, SegmentReader, TERMINATED, Term};

/// The texts of a record's objects in the form Tantivy takes, and where each starts and how long it is.
pub fn written(analyzer: &mut TextAnalyzer, texts: &[String]) -> (PreTokenizedString, Vec<i64>) {
    let (mut tokens, mut spans, mut start): (Vec<Token>, _, usize) = (vec![], vec![], 0);
    for text in texts {
        let (mut last, mut places, mut end) = (None, 0i64, start);
        let mut stream = analyzer.token_stream(text);
        while stream.advance() {
            let t = stream.token();
            // As for Lucene, words in the same place count once for how long a text is.
            if last != Some(t.position) { (last, places) = (Some(t.position), places + 1) }
            end = end.max(start + t.position + 1);
            tokens.push(Token { position: start + t.position, text: t.text.clone(), ..Token::default() });
        }
        spans.push((start as i64) << 32 | places);
        start = end + 1;
    }
    (PreTokenizedString { text: String::new(), tokens }, spans)
}
fn start(span: i64) -> i64 { span >> 32 }
fn length(span: i64) -> u32 { span as u32 }

/// A query on the objects of a nested field: one that finds every record that might match, and what tells for an object.
#[derive(Clone, Debug)]
pub struct OfObjects { pub candidates: Arc<dyn Query>, pub test: crate::nested::Test }
impl Query for OfObjects { fn weight(&self, on: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> { self.candidates.weight(on) } }

/// What to look for: any of some words, words in some places, or words that look like something.
#[derive(Clone, Debug)]
pub enum What { Words(Vec<Term>), Phrase(Vec<(usize, Vec<Term>)>, u32), Like(Arc<tantivy_fst::Regex>) }
#[derive(Clone, Debug)]
pub struct InText { pub field: Field, pub spans: String, pub what: What, pub bm25: Option<Bm25> }

struct Reading { offset: i64, words: Vec<(Term, SegmentPostings)>, places: Vec<i64> }
struct SeeText { index: Arc<InvertedIndexReader>, spans: Column<i64>, slop: u32, phrase: bool, bm25: Option<Bm25>, now: Mutex<(Option<DocId>, Vec<Reading>)> }
impl Look for InText {
    fn open(&self, reader: &SegmentReader) -> tantivy::Result<Option<Box<dyn See>>> {
        let Some(spans) = reader.fast_fields().column_opt(&self.spans)? else { return Ok(None) };
        let index = reader.inverted_index(self.field)?;
        let (parts, slop) = match &self.what {
            What::Words(words) => (vec![(0, words.clone())], 0),
            What::Phrase(parts, slop) => (parts.clone(), *slop),
            What::Like(like) => (vec![(0, like_this(&index, self.field, like)?)], 0),
        };
        let mut all = vec![];
        for (offset, terms) in parts {
            let mut words = vec![];
            for t in terms { if let Some(p) = index.read_postings(&t, IndexRecordOption::WithFreqsAndPositions)? { words.push((t, p)) } }
            if words.is_empty() { return Ok(None) }
            all.push(Reading { offset: offset as i64, words, places: vec![] });
        }
        Ok(Some(Box::new(SeeText { index, spans, slop, phrase: matches!(self.what, What::Phrase(..)), bm25: self.bm25, now: Mutex::new((None, all)) })))
    }
}
/// The words of a field that look like something, in one segment.
pub fn like_this(index: &InvertedIndexReader, field: Field, like: &tantivy_fst::Regex) -> tantivy::Result<Vec<Term>> {
    let (mut found, mut s) = (vec![], index.terms().search(like).into_stream()?);
    while s.advance() { if let Ok(w) = std::str::from_utf8(s.key()) { found.push(Term::from_field_text(field, w)) } }
    Ok(found)
}
impl SeeText {
    /// Where a record has each of the words.
    fn go(&self, doc: DocId, back: bool, parts: &mut [Reading]) {
        let mut own = vec![];
        for part in parts {
            part.places.clear();
            for (term, postings) in &mut part.words {
                // It only goes forward, but the hits to show are in another order.
                if back && postings.doc() > doc { let Ok(Some(p)) = self.index.read_postings(term, IndexRecordOption::WithFreqsAndPositions) else { continue }; *postings = p }
                if postings.doc() < doc { postings.seek(doc); }
                if postings.doc() != doc { continue }
                postings.positions(&mut own);
                part.places.extend(own.iter().map(|p| i64::from(*p)));
            }
            if part.words.len() > 1 { part.places.sort_unstable() }
        }
    }
}
impl See for SeeText {
    fn see(&self, doc: DocId, mine: &dyn Fn(usize) -> bool) -> Option<f64> { self.score(doc, mine, 1.0) }
    fn score(&self, doc: DocId, mine: &dyn Fn(usize) -> bool, boost: f32) -> Option<f64> {
        let mut now = self.now.lock().expect("nothing panics here");
        let (last, parts) = &mut *now;
        if *last != Some(doc) { self.go(doc, last.is_some_and(|l| l > doc), parts); *last = Some(doc) }
        if now.1.iter().any(|p| p.places.is_empty()) { return None }
        let mut spans = self.spans.values_for_doc(doc).enumerate().skip_while(|(i, _)| !mine(*i)).map(|s| s.1);
        let span = spans.next()?;
        let (from, to) = (start(span), spans.next().map_or(i64::MAX, start));
        let within = |p: &[i64]| p.partition_point(|x| *x < from)..p.partition_point(|x| *x < to);
        let often = if !self.phrase { within(&now.1[0].places).len() as f32 } else {
            let mut parts = vec![];
            for p in &now.1 {
                let places = &p.places[within(&p.places)];
                if places.is_empty() { return None }
                parts.push(Part { offset: p.offset, postings: vec![], positions: places.iter().map(|x| x - p.offset).collect() });
            }
            if self.slop == 0 { exact(&parts) } else { sloppy(&parts, i64::from(self.slop)) }
        };
        if often <= 0.0 { return None }
        // How long a text is, is kept in one byte, as Lucene does.
        Some(self.bm25.map_or(0.0, |b| f64::from(b.boosted(boost).score(often, FieldNormReader::id_to_fieldnorm(FieldNormReader::fieldnorm_to_id(length(span)))))))
    }
}

/// How many objects in a segment have words in a text. Deleted records count until their file is merged, as they do for Lucene.
pub fn having_any(reader: &SegmentReader, spans: &str) -> tantivy::Result<u64> {
    let Some(spans) = reader.fast_fields().column_opt::<i64>(spans)? else { return Ok(0) };
    Ok((0..reader.max_doc()).map(|d| spans.values_for_doc(d).filter(|s| length(*s) > 0).count() as u64).sum())
}
/// How many of them have this word.
pub fn having(reader: &SegmentReader, spans: &str, word: &Term) -> tantivy::Result<u64> {
    let Some(spans) = reader.fast_fields().column_opt::<i64>(spans)? else { return Ok(0) };
    let Some(mut docs) = reader.inverted_index(word.field())?.read_postings(word, IndexRecordOption::WithFreqsAndPositions)? else { return Ok(0) };
    let (mut n, mut places, mut starts) = (0, vec![], vec![]);
    while docs.doc() != TERMINATED {
        docs.positions(&mut places);
        starts.clear();
        starts.extend(spans.values_for_doc(docs.doc()).map(start));
        let mut last = None;
        for p in &places { let at = Some(starts.partition_point(|s| *s <= i64::from(*p))); if at != last { n += 1; last = at } }
        docs.advance();
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn texts_one_after_the_other() {
        let mut a = TextAnalyzer::from(tantivy::tokenizer::WhitespaceTokenizer::default());
        let (text, spans) = written(&mut a, &["one two".into(), "".into(), "three".into()]);
        assert_eq!(text.tokens.iter().map(|t| (t.text.as_str(), t.position)).collect::<Vec<_>>(), [("one", 0), ("two", 1), ("three", 4)]);
        assert_eq!(spans.iter().map(|s| (start(*s), length(*s))).collect::<Vec<_>>(), [(0, 2), (3, 0), (4, 1)]);
    }
}
