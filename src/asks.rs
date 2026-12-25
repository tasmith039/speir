//! What a text in a query asks for, going by where its words are. Words in the same place are as good as each other, and
//! a word that takes up several places is another way through the text, beside the words it stands for. Which queries that
//! makes follows Apache Lucene's QueryBuilder and token graphs (see NOTICE).
use crate::analysis::Analyzer;
use crate::error::Res;
use crate::query::{MAX_CLAUSES, too_many};

/// A word: how many places it is after the one before it, and how many it takes up.
#[derive(Clone, Debug)]
pub struct Asked { pub text: String, step: usize, len: usize }

/// The words of a text.
pub struct Asks {
    pub words: Vec<Asked>,
    /// Whether there are several ways through them.
    pub graph: bool,
    /// Whether the text goes on after the last word, with a space or something else that isn't part of a word.
    pub open: bool,
}

/// Words by place.
pub type Places = Vec<(usize, Vec<String>)>;

#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    Word(String),
    /// The start of a word.
    Start(String),
    /// Any of these, as if they were one word.
    Same(Vec<String>),
    /// One after the other. With `true`, the last is only the start of a word.
    Phrase(Places, bool),
    Every(Vec<Ask>),
    OneOf(Vec<Ask>),
}

impl Asks {
    pub fn new(analyzer: &Analyzer, text: &str) -> Res<Self> {
        let found = analyzer.words(text);
        if found.list.len() > MAX_CLAUSES { return Err(too_many()) }
        let mut last = -1;
        let open = found.list.last().is_some_and(|w| w.end < text.len());
        let words: Vec<Asked> = found.list.into_iter().map(|w| { let step = (w.place - last).max(0) as usize; last = last.max(w.place); Asked { text: w.text.into_owned(), step, len: w.len.max(1) as usize } }).collect();
        Ok(Asks { graph: analyzer.graph() && words.len() > 1 && words.iter().any(|w| w.len > 1), words, open })
    }
    /// Whether some words share a place.
    pub fn stacked(&self) -> bool { self.graph || self.words.iter().any(|w| w.step == 0) }
    /// The words at each place, whatever ways there are through them.
    pub fn places(&self) -> Places {
        let (mut out, mut at): (Places, usize) = (vec![], 0);
        for w in &self.words {
            at += w.step;
            match out.last_mut() { Some((_, words)) if w.step == 0 => words.push(w.text.clone()), _ => out.push((at.max(1) - 1, vec![w.text.clone()])) }
        }
        out
    }
    /// How many places there are, with those of words that the analyzer left out.
    fn room(&self) -> usize { self.words.iter().map(|w| w.step).sum() }

    /// What to look for when the words may be anywhere, and whether that's several things even if there's just one of them.
    /// With `starts`, the last word may be the start of one, and with `phrases`, a way of several words is a phrase.
    pub fn anywhere(&self, starts: bool, phrases: bool) -> Res<(Vec<Ask>, bool)> {
        let starts = starts && !self.open;
        let same = |words: &[String], last: bool| match words { [one] if last && starts => Ask::Start(one.clone()), [one] => Ask::Word(one.clone()), _ => Ask::Same(words.to_vec()) };
        if !self.graph {
            let places = self.places();
            let n = places.len();
            return Ok((places.iter().enumerate().map(|(i, (_, words))| same(words, i + 1 == n)).collect(), self.words.len() > 1 && self.room() > 1));
        }
        let mut out = vec![];
        for piece in self.pieces()? {
            out.push(match piece {
                Piece::Same(words, last) => same(&words, last),
                Piece::Ways(ways, last) => {
                    let mut ways: Vec<Ask> = ways.into_iter().map(|way| match way.as_slice() {
                        [(at, one)] if last && starts && phrases => Ask::Phrase(vec![(*at, vec![one.clone()])], true),
                        [(_, one)] => Ask::Word(one.clone()),
                        _ if phrases => Ask::Phrase(one_each(way), last && starts),
                        _ => Ask::Every(way.into_iter().map(|(_, w)| Ask::Word(w)).collect()),
                    }).collect();
                    if ways.len() == 1 { ways.remove(0) } else { Ask::OneOf(ways) }
                }
            });
        }
        Ok((out, true))
    }
    /// What to look for when the words are one after the other. For several ways through them, see `pieces`.
    pub fn in_order(&self, starts: bool) -> Res<Ask> {
        if self.graph { return Ok(Ask::OneOf(ways(&self.edges(), 0, self.end())?.into_iter().map(|w| if let ([(_, one)], false) = (w.as_slice(), starts) { Ask::Word(one.clone()) } else { Ask::Phrase(one_each(w), starts) }).collect())) }
        let places = self.places();
        Ok(match self.words.as_slice() {
            _ if starts => Ask::Phrase(places, true),
            [one] => Ask::Word(one.text.clone()),
            _ if self.room() == 1 => Ask::Same(places.into_iter().flat_map(|p| p.1).collect()),
            _ => Ask::Phrase(places, false),
        })
    }

    /// The parts of the text that every way through it has in common, and the ways between them.
    pub fn pieces(&self) -> Res<Vec<Piece>> {
        let edges = self.edges();
        let end = self.end();
        // Every way goes through a place that no word jumps over.
        let mut cuts: Vec<usize> = edges.iter().map(|e| e.to).filter(|p| !edges.iter().any(|e| e.from < *p && *p < e.to)).collect();
        cuts.sort_unstable();
        cuts.dedup();
        let mut from = 0;
        let mut out = vec![];
        for to in cuts {
            let mut here = edges.iter().filter(|e| e.from == from);
            out.push(if here.clone().all(|e| e.to == to) { Piece::Same(here.by_ref().map(|e| e.word.clone()).collect(), to == end) } else { Piece::Ways(ways(&edges, from, to)?, to == end) });
            from = to;
        }
        Ok(out)
    }
    /// Between which places each word goes, without those that aren't on any way from the start to the end.
    fn edges(&self) -> Vec<Edge> {
        let (mut place, mut gap, mut before) = (-1i64, 0i64, 1);
        let mut edges: Vec<Edge> = self.words.iter().map(|w| {
            if w.step == 0 { place -= gap } else { place += 1; gap = w.step as i64 - 1 }
            let from = place.max(0) as usize;
            place += gap;
            if w.step > 0 { before = w.step }
            Edge { from, to: from + w.len + gap as usize, word: w.text.clone(), step: before }
        }).collect();
        let end = edges.iter().map(|e| e.to).max().unwrap_or(0);
        loop {
            let n = edges.len();
            let (starts, ends): (Vec<usize>, Vec<usize>) = (edges.iter().map(|e| e.from).collect(), edges.iter().map(|e| e.to).collect());
            edges.retain(|e| (e.from == 0 || ends.contains(&e.from)) && (e.to == end || starts.contains(&e.to)));
            if edges.len() == n { return edges }
        }
    }
    fn end(&self) -> usize { self.edges().iter().map(|e| e.to).max().unwrap_or(0) }
}

struct Edge { from: usize, to: usize, word: String, step: usize }
/// The words of one way through a text, by place.
type Way = Vec<(usize, String)>;
/// Part of a text, and whether it's the last.
pub enum Piece { Same(Vec<String>, bool), Ways(Vec<Way>, bool) }

fn one_each(way: Way) -> Places { way.into_iter().map(|(at, w)| (at, vec![w])).collect() }

fn ways(edges: &[Edge], from: usize, to: usize) -> Res<Vec<Way>> {
    fn walk<'e>(edges: &'e [Edge], at: usize, to: usize, way: &mut Vec<&'e Edge>, out: &mut Vec<Way>) -> Res<()> {
        if at == to {
            if out.len() >= MAX_CLAUSES { return Err(too_many()) }
            let mut place = 0;
            out.push(way.iter().map(|e| { place += e.step; (place - 1, e.word.clone()) }).collect());
            return Ok(());
        }
        for e in edges.iter().filter(|e| e.from == at) { way.push(e); walk(edges, e.to, to, way, out)?; way.pop(); }
        Ok(())
    }
    let mut out = vec![];
    if !edges.is_empty() { walk(edges, from, to, &mut vec![], &mut out)?; }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn asks(words: &[(&str, usize, usize)]) -> Asks { Asks { words: words.iter().map(|(t, step, len)| Asked { text: t.to_string(), step: *step, len: *len }).collect(), graph: words.iter().any(|w| w.2 > 1), open: false } }
    fn word(w: &str) -> Ask { Ask::Word(w.into()) }
    fn phrase(words: &[(usize, &str)]) -> Ask { Ask::Phrase(words.iter().map(|(at, w)| (*at, vec![w.to_string()])).collect(), false) }

    #[test]
    fn ways_through() {
        // "ny laptop": new york, or ny. Then laptop, or notebook.
        let a = asks(&[("new", 1, 1), ("ny", 0, 2), ("york", 1, 1), ("notebook", 1, 1), ("laptop", 0, 1)]);
        let both = Ask::Same(vec!["notebook".into(), "laptop".into()]);
        assert_eq!(a.anywhere(false, true).unwrap(), (vec![Ask::OneOf(vec![phrase(&[(0, "new"), (1, "york")]), word("ny")]), both.clone()], true));
        assert_eq!(a.anywhere(false, false).unwrap().0[0], Ask::OneOf(vec![Ask::Every(vec![word("new"), word("york")]), word("ny")]));
        let Ask::OneOf(all) = a.in_order(false).unwrap() else { panic!("there are several ways") };
        assert_eq!(all, [phrase(&[(0, "new"), (1, "york"), (2, "notebook")]), phrase(&[(0, "new"), (1, "york"), (2, "laptop")]), phrase(&[(0, "ny"), (1, "notebook")]), phrase(&[(0, "ny"), (1, "laptop")])]);
        // Synonyms of one word are no other way.
        let a = asks(&[("cheap", 1, 1), ("notebook", 1, 1), ("laptop", 0, 1)]);
        assert_eq!(a.anywhere(true, true).unwrap(), (vec![word("cheap"), both.clone()], true));
        assert_eq!(a.in_order(false).unwrap(), Ask::Phrase(vec![(0, vec!["cheap".into()]), (1, vec!["notebook".into(), "laptop".into()])], false));
        let a = asks(&[("notebook", 1, 1), ("laptop", 0, 1)]);
        assert_eq!((a.anywhere(false, true).unwrap(), a.in_order(false).unwrap()), ((vec![both.clone()], false), both));
        // A stop word left out of the longer way.
        let a = asks(&[("united", 1, 1), ("usa", 0, 3), ("america", 2, 1)]);
        assert_eq!(a.anywhere(false, true).unwrap().0, [Ask::OneOf(vec![phrase(&[(0, "united"), (2, "america")]), word("usa")])]);
    }
}
