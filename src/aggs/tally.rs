//! How many records have each value of a field. There can be millions of different values, and holding on to all of them can take
//! more memory than there is. So each one is given away as soon as its count is known, and whoever asks keeps the few it needs.
use super::terms::{Often, fraction, of_raw, raw, whole};
use super::buckets::{Numbered, Quick};
use super::values::{Col, Family, One, Vals, distinct, each_value, each_word};
use super::*;
use crate::columns::Words;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

/// How many different numbers are counted at a time: as many as a `HashMap` of half a million places holds, which is about 30 MB
/// with their counts. If there are more, half of them wait for another go through the records, as often as it takes.
const AT_ONCE: usize = if cfg!(test) { 100 } else { 458_752 };
/// How many words are read from a file at a time.
const BATCH: usize = 1024;
/// Where every value has to be kept, this is the most.
pub const KEPT: usize = 1_000_000;
pub fn too_many(what: &str) -> EsError { EsError::unsupported(format!("[{what}] of more than a million different values")) }

/// Records with their values. What `counts` is false for has its values in the answer, but isn't counted.
pub struct Part<'a> { pub cols: &'a [Vals], pub docs: &'a Matches, pub counts: bool }

/// Which numbers are counted this time: those whose mixed bits end like this.
#[derive(Clone, Copy)]
struct Share { end: u64, bits: u32 }
impl Share {
    fn has(self, v: u64) -> bool {
        if self.bits == 0 { return true }
        let z = (v ^ (v >> 33)).wrapping_mul(0xff51_afd7_ed55_8ccd);
        (z ^ (z >> 33)) & ((1 << self.bits) - 1) == self.end
    }
}

/// How often each word of a file came up: a byte for each, as most of millions come up a few times, and a list of how often a byte was full.
struct Often256 { low: Vec<u8>, full: HashMap<u64, u64> }
impl Often256 {
    fn new(n: usize) -> Self { Often256 { low: vec![0; n], full: HashMap::new() } }
    #[inline] fn add(&mut self, o: u64) { let n = &mut self.low[o as usize]; *n = n.wrapping_add(1); if *n == 0 { *self.full.entry(o).or_default() += 256 } }
    fn of(&self, o: usize) -> u64 { u64::from(self.low[o]) + if self.full.is_empty() { 0 } else { self.full.get(&(o as u64)).copied().unwrap_or(0) } }
    fn some(&self) -> usize { self.low.iter().filter(|n| **n > 0).count() + self.full.keys().filter(|o| self.low[**o as usize] == 0).count() }
}
/// The words of one file that came up, in order.
struct Stream<'a> { words: &'a Words, often: Often256, counts: bool, next: usize, text: String, read: std::collections::VecDeque<(usize, u64, u64)>, at: usize, /** The number of the last one. */ ord: u64 }
impl Stream<'_> {
    /// Put the next word in here, and say how often it came up.
    fn next(&mut self, word: &mut String) -> Res<Option<u64>> {
        if self.read.is_empty() {
            let (mut ords, mut n) = (vec![], vec![]);
            while self.next < self.often.low.len() && ords.len() < BATCH {
                let often = self.often.of(self.next);
                if often > 0 { ords.push(self.next as u64); n.push(if self.counts { often } else { 0 }) }
                self.next += 1;
            }
            if ords.is_empty() { return Ok(None) }
            self.at = 0;
            self.text.clear();
            let (text, read, mut n) = (&mut self.text, &mut self.read, n.into_iter());
            self.words.each(ords.iter().copied(), |o, t| { text.push_str(t); read.push_back((text.len(), n.next().unwrap_or(0), o)) })?;
        }
        let Some((end, n, ord)) = self.read.pop_front() else { return Ok(None) };
        self.ord = ord;
        word.clear();
        word.push_str(&self.text[self.at..end]);
        self.at = end;
        Ok(Some(n))
    }
}

/// Go through the numbers of these records, with how often each counts.
fn numbers(parts: &[Part], family: Family, often: Often, add: &mut impl FnMut(u64, u64)) {
    for p in parts {
        let one = u64::from(p.counts);
        for (col, docs) in p.cols.iter().zip(p.docs) {
            let missing = col.missing.as_ref().map(|m| raw(m, family));
            let mut add = |v: u64| add(v, one);
            match &*col.col {
                Col::Int(c, scale) => { let of = whole(*scale, family); if c.many() && often != Often::Each { let mut seen = vec![]; for d in docs { distinct(c.of(d).map(&of), missing, &mut seen, &mut add) } } else { each_value(c, docs, missing, of, |_, v| add(v)) } }
                Col::Float(c) => { let of = |v| fraction(v, family); if c.many() && often != Often::Each { let mut seen = vec![]; for d in docs { distinct(c.of(d).map(of), missing, &mut seen, &mut add) } } else { each_value(c, docs, missing, of, |_, v| add(v)) } }
                Col::Text(_) | Col::Same(_) | Col::Spans(_) | Col::Empty => {}
            }
        }
    }
}
/// The one value that all the records of a file have.
fn same(parts: &[Part], mut f: impl FnMut(&One, u64)) {
    for p in parts { for (col, docs) in p.cols.iter().zip(p.docs) { if let Col::Same(one) = &*col.col && docs.len() > 0 { f(one, if p.counts { u64::from(docs.len()) } else { 0 }) } } }
}

/// Every different value once, with how many records have it.
pub fn each_counted(parts: &[Part], family: Family, often: Often, f: &mut dyn FnMut(&One, u64) -> Res<()>) -> Res<()> {
    let some = parts.iter().flat_map(|p| p.cols).any(|c| matches!(&*c.col, Col::Int(..) | Col::Float(_) | Col::Same(One::Int(_) | One::Float(_))));
    let mut left = if some { vec![Share { end: 0, bits: 0 }] } else { vec![] };
    while let Some(mut share) = left.pop() {
        let (mut numbered, mut counts) = (Numbered::new(), vec![]);
        let mut add = |v: u64, times: u64| {
            if !share.has(v) { return }
            let n = numbered.of(v);
            if n < counts.len() { counts[n] += times; return }
            counts.push(times);
            if counts.len() <= AT_ONCE { return }
            left.push(Share { end: share.end | 1 << share.bits, bits: share.bits + 1 });
            share.bits += 1;
            let (all, had) = (std::mem::replace(&mut numbered, Numbered::new()).values, std::mem::take(&mut counts));
            for (v, times) in all.into_iter().zip(had) { if share.has(v) { numbered.of(v); counts.push(times) } }
        };
        numbers(parts, family, often, &mut add);
        same(parts, |one, n| if !matches!(one, One::Text(_)) { add(raw(one, family), n) });
        for (v, n) in numbered.values.iter().zip(counts) { f(&of_raw(*v, family), n)? }
    }
    let (mut streams, mut others) = words(parts, often);
    // Words come in order from each file, so those that are the same come up together.
    let mut heap = BinaryHeap::new();
    for (i, s) in streams.iter_mut().enumerate() { let mut word = String::new(); if let Some(n) = s.next(&mut word)? { heap.push(Reverse((word, i, n))) } }
    if let Some((word, n)) = others.pop_first() { heap.push(Reverse((word, usize::MAX, n))) }
    let (mut at, mut sum, mut any) = (One::Text(String::new()), 0, false);
    while let Some(Reverse((mut word, i, n))) = heap.pop() {
        let One::Text(now) = &mut at else { break };
        if any && *now == word { sum += n } else {
            std::mem::swap(now, &mut word);
            // What was there before is in `word` now.
            if any { let done = One::Text(std::mem::take(&mut word)); f(&done, sum)?; if let One::Text(w) = done { word = w } }
            (sum, any) = (n, true);
        }
        if i == usize::MAX { if let Some((word, n)) = others.pop_first() { heap.push(Reverse((word, i, n))) } }
        else if let Some(n) = streams[i].next(&mut word)? { heap.push(Reverse((word, i, n))) }
    }
    if any { f(&at, sum)? }
    Ok(())
}
/// The words that came up in each file, and those that aren't in any: what records without a value count as, and names of indexes.
fn words<'a>(parts: &[Part<'a>], often: Often) -> (Vec<Stream<'a>>, BTreeMap<String, u64>) {
    let (mut streams, mut others) = (vec![], BTreeMap::new());
    for p in parts {
        for (col, docs) in p.cols.iter().zip(p.docs) {
            let Col::Text(c) = &*col.col else { continue };
            let (mut found, mut without) = (Often256::new(c.len()), 0);
            if often == Often::OnceOfObjects {
                let mut last = vec![u32::MAX; c.len()];
                each_word(c, docs, col.missing.is_some(), |d, o| match o { Some(o) => if std::mem::replace(&mut last[o as usize], d) != d { found.add(o) }, None => without += 1 });
            } else { each_word(c, docs, col.missing.is_some(), |_, o| match o { Some(o) => found.add(o), None => without += 1 }) }
            if without > 0 && let Some(One::Text(m)) = &col.missing { *others.entry(m.clone()).or_default() += if p.counts { without } else { 0 } }
            streams.push(Stream { words: c, often: found, counts: p.counts, next: 0, text: String::new(), read: Default::default(), at: 0, ord: 0 });
        }
    }
    same(parts, |one, n| if let One::Text(t) = one { *others.entry(t.clone()).or_default() += n });
    (streams, others)
}
/// The place of each word among all those that came up, from 1. So a number can stand for each, and those are in the same order.
pub struct Ranks { files: Vec<Vec<u32>>, others: HashMap<String, u32> }
impl Ranks {
    pub fn new(cols: &[Vals], docs: &Matches) -> Res<Ranks> {
        let (mut streams, mut others) = words(&[Part { cols, docs, counts: true }], Often::Each);
        let mut own: Vec<Vec<u32>> = streams.iter().map(|s| vec![0; s.often.low.len()]).collect();
        let (mut rank, mut now, mut found) = (0, String::new(), HashMap::new());
        let mut heap = BinaryHeap::new();
        for (i, s) in streams.iter_mut().enumerate() { let mut word = String::new(); if s.next(&mut word)?.is_some() { heap.push(Reverse((word, i))) } }
        if let Some((word, _)) = others.pop_first() { heap.push(Reverse((word, usize::MAX))) }
        while let Some(Reverse((mut word, i))) = heap.pop() {
            if rank == 0 || word != now { rank += 1; now.clone_from(&word) }
            if i == usize::MAX { found.insert(word, rank); if let Some((word, _)) = others.pop_first() { heap.push(Reverse((word, i))) } }
            else { own[i][streams[i].ord as usize] = rank; if streams[i].next(&mut word)?.is_some() { heap.push(Reverse((word, i))) } }
        }
        let mut own = own.into_iter();
        Ok(Ranks { files: cols.iter().map(|c| if matches!(&*c.col, Col::Text(_)) { own.next().unwrap_or_default() } else { vec![] }).collect(), others: found })
    }
    #[inline] pub fn word(&self, file: usize, ord: u64) -> u64 { u64::from(self.files[file][ord as usize]) }
    pub fn other(&self, word: &str) -> u64 { self.others.get(word).map_or(0, |n| u64::from(*n)) }
    /// What the words at these places are.
    pub fn texts(&self, cols: &[Vals], places: impl Iterator<Item = u64>) -> Res<HashMap<u64, String>> {
        let mut left: HashMap<u64, bool> = places.map(|p| (p, true)).collect();
        let mut out: HashMap<u64, String> = self.others.iter().filter(|(_, n)| left.insert(u64::from(**n), false).is_some()).map(|(w, n)| (u64::from(*n), w.clone())).collect();
        let Some((least, most)) = left.iter().filter(|p| *p.1).map(|p| *p.0).fold(None, |m, p| m.map_or(Some((p, p)), |(a, b): (u64, u64)| Some((a.min(p), b.max(p))))) else { return Ok(out) };
        for (all, col) in self.files.iter().zip(cols) {
            let Col::Text(c) = &*col.col else { continue };
            for (o, rank) in all.iter().enumerate() {
                let rank = u64::from(*rank);
                if rank >= least && rank <= most && let Some(wanted) = left.get_mut(&rank) && std::mem::take(wanted) { out.insert(rank, c.text(o as u64)?); }
            }
        }
        Ok(out)
    }
}
/// A combination of values, as numbers in the order of those values.
pub trait Combo: Eq + std::hash::Hash + Ord + Clone { fn of(all: &[u64]) -> Self; fn all(&self) -> &[u64]; }
impl<const N: usize> Combo for [u64; N] { #[inline] fn of(all: &[u64]) -> Self { all.try_into().expect("as many as there are fields") } fn all(&self) -> &[u64] { self } }
impl Combo for Box<[u64]> { fn of(all: &[u64]) -> Self { all.into() } fn all(&self) -> &[u64] { self } }
/// Every different combination that `each` goes through once, with how often it came up.
pub fn combinations<K: Combo>(each: impl Fn(&mut dyn FnMut(&[u64])), f: &mut dyn FnMut(&K, u64) -> Res<()>) -> Res<()> {
    let mut left = vec![Share { end: 0, bits: 0 }];
    while let Some(mut share) = left.pop() {
        let mut found: HashMap<K, u64, Quick> = HashMap::with_hasher(Quick::new());
        let one = |all: &[u64]| all.iter().fold(0u64, |h, v| (h.rotate_left(23) ^ v).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        each(&mut |all| {
            if share.bits > 0 && !share.has(one(all)) { return }
            *found.entry(K::of(all)).or_default() += 1;
            if found.len() <= AT_ONCE { return }
            left.push(Share { end: share.end | 1 << share.bits, bits: share.bits + 1 });
            share.bits += 1;
            found.retain(|k, _| share.has(one(k.all())));
        });
        for (k, n) in &found { f(k, *n)? }
    }
    Ok(())
}
/// How many different values there are.
pub fn different(parts: &[Part]) -> Res<u64> {
    // In one file no word is there twice, so they don't have to be read.
    let mut files = parts.iter().flat_map(|p| p.cols.iter().zip(p.docs)).filter(|(c, d)| d.len() > 0 && !matches!(&*c.col, Col::Empty | Col::Spans(_)));
    if let (Some((Vals { col, .. }, _)), None) = (files.next(), files.next()) && matches!(&**col, Col::Text(_)) {
        let (streams, others) = words(parts, Often::Each);
        if !streams.is_empty() && others.is_empty() { return Ok(streams.iter().map(|s| s.often.some() as u64).sum()) }
    }
    let mut n = 0;
    each_counted(parts, Family::Int, Often::Each, &mut |_, _| { n += 1; Ok(()) })?;
    Ok(n)
}

/// The first so many of what it's given, by an order in which no two are equal.
pub struct First<T, F> { all: Vec<T>, most: usize, order: F, full: bool }
impl<T, F: Fn(&T, &T) -> std::cmp::Ordering> First<T, F> {
    pub fn new(most: usize, order: F) -> Self { First { all: vec![], most, order, full: false } }
    pub fn add(&mut self, x: T) {
        // The last one that was good enough is at the end of those that are sure to be kept.
        if self.full && (self.order)(&x, &self.all[self.most - 1]).is_gt() { return }
        self.all.push(x);
        if self.all.len() >= self.most.saturating_mul(2).max(self.most.saturating_add(1000)) { self.cut() }
    }
    fn cut(&mut self) {
        if self.most == 0 { self.all.clear() }
        if self.all.len() <= self.most { return }
        self.all.select_nth_unstable_by(self.most - 1, &self.order);
        self.all.truncate(self.most);
        self.full = true;
    }
    pub fn done(mut self) -> Vec<T> { self.cut(); self.all.sort_by(&self.order); self.all }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_first_few() {
        let mut x = 1u64;
        let all: Vec<u64> = (0..20_000).map(|_| { x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1); x >> 20 }).collect();
        for most in [1, 7, 999, 1000, 5000, 30_000] {
            let mut first = First::new(most, u64::cmp);
            all.iter().for_each(|x| first.add(*x));
            let mut want = all.clone();
            want.sort();
            want.truncate(most);
            assert_eq!(first.done(), want);
        }
    }
    #[test]
    fn a_byte_that_is_full() {
        let mut o = Often256::new(3);
        for _ in 0..512 { o.add(1) }
        for _ in 0..257 { o.add(2) }
        assert_eq!(((0..3).map(|i| o.of(i)).collect::<Vec<_>>(), o.some()), (vec![0, 512, 257], 2));
    }
    #[test]
    fn combinations_in_parts() {
        let all: Vec<[u64; 2]> = (0..5000u64).map(|n| [n % 7, n * n % 1009]).collect();
        let mut want = std::collections::BTreeMap::new();
        for k in &all { *want.entry(*k).or_insert(0) += 1 }
        let mut got = std::collections::BTreeMap::new();
        combinations::<[u64; 2]>(|add| all.iter().for_each(|k| add(k)), &mut |k, n| { assert!(got.insert(*k, n).is_none()); Ok(()) }).unwrap();
        assert!(got.len() > 1000 && got == want);
    }
    /// Each number is in exactly one of the shares that they're divided into.
    #[test]
    fn shares() {
        let all = [Share { end: 0, bits: 1 }, Share { end: 1, bits: 2 }, Share { end: 3, bits: 3 }, Share { end: 7, bits: 3 }];
        for v in 0..10_000u64 { assert_eq!(all.iter().filter(|s| s.has(v.wrapping_mul(1 << 40))).count(), 1) }
    }
}
