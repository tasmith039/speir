//! The two filters that ask a script about each word: one that keeps the words it says yes to, and one that puts them
//! through other filters.
use super::words::{Filter, Word, Words, units};
use crate::error::{EsError, Res};
use crate::painless::{Obj, Read, V};
use crate::scripts::{Runner, Script};
use std::cell::RefCell;
use std::sync::Arc;

thread_local! { static WRONG: RefCell<Option<EsError>> = const { RefCell::new(None) } }
/// What went wrong in a script since this was last asked, on this thread: a filter has no other way to say it.
pub fn wrong() -> Res<()> { WRONG.take().map_or(Ok(()), Err) }

/// Asks the script about one word after the other, all of the same text.
struct Judge<'a> { by: Runner, text: &'a str, offsets: bool, /** A place in the text, in bytes and in Java's units. */ at: (usize, usize), seen: i32 }
impl<'a> Judge<'a> {
    fn new(script: &Script, text: &'a str) -> Self { Judge { by: Runner::new(script, None), text, offsets: script.text().contains("Offset"), at: (0, 0), seen: -1 } }
    fn units(&mut self, to: usize) -> V {
        if !self.offsets { return V::Int(0) }
        if to < self.at.0 { self.at = (0, 0) }
        self.at = (to, self.at.1 + units(&self.text[self.at.0..to]));
        V::Int(self.at.1 as i32)
    }
    fn passes(&mut self, w: &Word) -> bool {
        if WRONG.with_borrow(Option::is_some) { return false }
        let step = w.place - self.seen;
        self.seen = w.place;
        let all = vec![("term", V::obj(Obj::Term(w.text.as_ref().into()))), ("position", V::Int(w.place)), ("positionIncrement", V::Int(step)), ("positionLength", V::Int(w.len)), ("startOffset", self.units(w.start)), ("endOffset", self.units(w.end)), ("type", V::text(w.kind)), ("keyword", V::Bool(w.kept))];
        match self.by.run(0.0, &[V::thing(Read { class: "org.elasticsearch.analysis.common.AnalysisPredicateScript$Token", all })]) { Ok(v) => matches!(v, V::Bool(true)), Err(e) => { WRONG.set(Some(e)); false } }
    }
}

pub fn only(script: Script) -> Filter { Arc::new(move |w| { let mut by = Judge::new(&script, w.text); w.list.retain(|x| by.passes(x)) }) }

/// Words next to each other that all go through the filters together, as a text of their own.
struct Stretch<'a> { words: Words<'a>, /** It began in the place of the word before it. */ same: bool }
/// Put the words of a stretch through the filters and add what comes out. Gives how many places were lost at its end. To
/// the filters, the text ends with the word after them, if there is one.
fn through<'a>(s: Option<Stretch<'a>>, end: Option<usize>, chain: &[Filter], out: &mut Vec<Word<'a>>, last: &mut i32) -> i32 {
    let Some(Stretch { mut words, same }) = s else { return 0 };
    // (Several words as one can go on after it.)
    let most = words.list.iter().map(|l| l.end).max().unwrap_or(0);
    words.text = &words.text[..end.map_or(words.text.len(), |e| e.max(most))];
    words.next = words.list.last().map_or(0, |l| l.place + 1);
    for f in chain { f(&mut words) }
    let (mut seen, mut back) = (-1, i32::from(same));
    for x in words.list {
        *last += x.place - seen - std::mem::take(&mut back);
        seen = x.place;
        out.push(Word { place: *last, ..x });
    }
    words.next - 1 - seen - if end.is_some() { back } else { 0 }
}
pub fn when(script: Script, chain: Vec<Filter>) -> Filter {
    Arc::new(move |w| {
        let mut by = Judge::new(&script, w.text);
        let (mut seen, mut last, mut now, mut out) = (-1, -1, None::<Stretch>, Vec::with_capacity(w.list.len()));
        for x in std::mem::take(&mut w.list) {
            let step = x.place - seen;
            seen = x.place;
            if by.passes(&x) {
                let s = now.get_or_insert_with(|| Stretch { words: Words::of(w.text), same: step == 0 });
                let place = s.words.list.last().map_or(step.max(1) - 1, |l| l.place + step);
                s.words.list.push(Word { place, ..x });
            } else {
                last += step + through(now.take(), Some(x.end), &chain, &mut out, &mut last);
                out.push(Word { place: last, ..x });
            }
        }
        // (Places that were lost after the last word don't count when that one went through the filters, as in Lucene.)
        w.next = if now.is_some() { let lost = through(now, None, &chain, &mut out, &mut last); last + 1 + lost } else { last + w.next - seen };
        w.list = out;
    })
}
