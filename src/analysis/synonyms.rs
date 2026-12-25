//! Words that mean the same. The rules and the two filters follow Lucene's SolrSynonymParser, SynonymFilter,
//! SynonymGraphFilter and FlattenGraphFilter (Apache License 2.0: see NOTICE).
use super::words::{Filter, Word, Words};
use crate::error::{EsError, Res};
use std::collections::HashMap;
use std::sync::Arc;

pub const SYNONYM: &str = "SYNONYM";

/// What a row of words can be replaced with, and whether the words themselves stay.
#[derive(Clone, Debug, Default, PartialEq)]
struct Found { outputs: Vec<Vec<String>>, keep: bool }
#[derive(Clone, Debug, Default)]
struct Node { next: HashMap<String, Node>, found: Option<Found> }
#[derive(Clone, Debug, Default)]
pub struct Map(Node);

/// Cuts at a separator, but not after a backslash. Empty parts don't count.
pub fn split(s: &str, by: &str) -> Vec<String> {
    let (mut out, mut part, mut rest) = (vec![], String::new(), s);
    while let Some(c) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix(by) {
            if !part.is_empty() { out.push(std::mem::take(&mut part)) }
            rest = after;
            continue;
        }
        let n = if c == '\\' { 1 + rest[1..].chars().next().map_or(0, char::len_utf8) } else { c.len_utf8() };
        part.push_str(&rest[..n]);
        rest = &rest[n..];
    }
    if !part.is_empty() { out.push(part) }
    out
}
fn plain(s: &str) -> String {
    let (mut out, mut rest) = (String::new(), s.chars().peekable());
    while let Some(c) = rest.next() { out.push(if c == '\\' && rest.peek().is_some() { rest.next().unwrap_or(c) } else { c }) }
    out.trim_matches(|c| c <= ' ').to_string()
}

impl Map {
    fn add(&mut self, from: &[String], to: &[String], keep: bool) {
        let mut at = &mut self.0;
        for w in from { at = at.next.entry(w.clone()).or_default() }
        let found = at.found.get_or_insert_default();
        found.keep |= keep;
        if !found.outputs.iter().any(|o| o == to) { found.outputs.push(to.to_vec()) }
    }
    /// The longest row of words from the start of these that has a rule.
    fn longest(&self, words: &[Word]) -> Option<(usize, &Found)> {
        let (mut at, mut best) = (&self.0, None);
        for (i, w) in words.iter().enumerate() {
            let Some(next) = at.next.get(w.text.as_ref()) else { break };
            at = next;
            if let Some(f) = &at.found { best = Some((i + 1, f)) }
        }
        best
    }
    /// Reads rules such as "car, auto" and "tv => television". `words` splits a text the way the analyzer does before it
    /// gets to the synonyms. When `lenient`, what can't be used is left out.
    pub fn parse(rules: &[String], expand: bool, lenient: bool, words: &dyn Fn(&str) -> Vec<(String, i32)>) -> Res<Self> {
        let mut map = Map::default();
        for (n, line) in rules.iter().flat_map(|r| r.split('\n')).map(|l| l.trim_end_matches('\r')).enumerate() {
            if line.is_empty() || line.starts_with('#') { continue }
            let bad = |why: String| EsError::bad(format!("Invalid synonym rule at line {}: {why}", n + 1));
            let read = |side: &str| -> Res<Vec<Vec<String>>> {
                let mut out = vec![];
                for part in split(side, ",") {
                    let text = plain(&part);
                    let (found, mut last, mut wrong) = (words(&text), -1, None);
                    for (w, place) in &found {
                        if w.is_empty() { wrong = Some(format!("term: {text} analyzed to a zero-length token")) }
                        else if place - last != 1 { wrong = Some(format!("term: {text} analyzed to a token ({w}) with position increment != 1 (got: {})", place - last)) }
                        if wrong.is_some() { break }
                        last = *place;
                    }
                    if wrong.is_none() && found.is_empty() { wrong = Some(format!("term: {text} was completely eliminated by analyzer")) }
                    match wrong { Some(_) if lenient => out.push(vec![]), Some(w) => return Err(bad(w)), None => out.push(found.into_iter().map(|f| f.0).collect()) }
                }
                Ok(out)
            };
            let mut put = |from: &[String], to: &[String], keep: bool| if !from.is_empty() && !to.is_empty() { map.add(from, to, keep) };
            let sides = split(line, "=>");
            match sides.len() {
                2 => { let (from, to) = (read(&sides[0])?, read(&sides[1])?); for f in &from { for t in &to { put(f, t, false) } } }
                0 | 1 => {
                    let all = read(line)?;
                    for (i, from) in all.iter().enumerate() {
                        if expand { for (j, to) in all.iter().enumerate() { if i != j { put(from, to, true) } } } else { put(from, &all[0], false) }
                    }
                }
                _ => return Err(bad("more than one explicit mapping specified on the same line".into())),
            }
        }
        Ok(map)
    }
}

/// Synonyms word by word: the second word of a synonym is in the place of the second word of the text.
pub fn synonym(map: Arc<Map>) -> Filter {
    struct Extra<'m> { text: &'m str, end: Option<usize>, len: i32 }
    fn apply(map: &Map, w: &mut Words) {
        let list = std::mem::take(&mut w.list);
        let mut extra: Vec<Vec<Extra>> = std::iter::repeat_with(Vec::new).take(list.len()).collect();
        let mut stays = vec![true; list.len()];
        let mut at = 0;
        while at < list.len() {
            let Some((n, found)) = map.longest(&list[at..]) else { at += 1; continue };
            for out in &found.outputs {
                for (i, text) in out.iter().enumerate() {
                    if at + i >= extra.len() { extra.push(vec![]) }
                    let alone = out.len() == 1;
                    extra[at + i].push(Extra { text, end: alone.then(|| list[at + n - 1].end), len: if alone && found.keep { n as i32 } else { 1 } });
                }
            }
            if !found.keep { stays[at..at + n].fill(false) }
            at += n;
        }
        let (mut seen, mut place, mut last) = (-1, -1, (0, 0));
        for (i, more) in extra.into_iter().enumerate() {
            let mut step = 1;
            if let Some(x) = list.get(i) {
                last = (x.start, x.end);
                let by = x.place - seen;
                seen = x.place;
                if stays[i] { place += by; step = 0; w.list.push(Word { place, ..x.clone() }) }
            }
            for e in more {
                place += std::mem::take(&mut step);
                w.list.push(Word { text: e.text.to_string().into(), start: last.0, end: e.end.unwrap_or(last.1), place, len: e.len, kept: false, kind: SYNONYM });
            }
        }
        w.next = place + (w.next - seen).max(1);
    }
    Arc::new(move |w| apply(&map, w))
}

/// Synonyms of several words with places of their own, so that "united states" and "usa" are two ways through a text.
pub fn synonym_graph(map: Arc<Map>) -> Filter {
    fn apply(map: &Map, w: &mut Words) {
        let list = std::mem::take(&mut w.list);
        let (mut last, mut next, mut seen, mut at) = (-1, 0, -1, 0);
        while at < list.len() {
            let Some((n, found)) = map.longest(&list[at..]) else {
                last += list[at].place - seen;
                seen = list[at].place;
                next = last + list[at].len;
                w.list.push(Word { place: last, ..list[at].clone() });
                at += 1;
                continue;
            };
            let matched = &list[at..at + n];
            let start = next;
            let end = start + 1 + found.outputs.iter().map(|o| o.len() as i32 - 1).sum::<i32>() + if found.keep { n as i32 - 1 } else { 0 };
            let made = |text: &str, from: i32, to: i32| Word { text: text.to_string().into(), start: matched[0].start, end: matched[n - 1].end, place: from, len: to - from, kept: false, kind: SYNONYM };
            // The first word of every way, then the rest of each.
            let (mut free, mut firsts) = (start + 1, vec![]);
            let mut way = |len: usize| if len == 1 { end } else { free += len as i32 - 1; free - len as i32 + 1 };
            for o in &found.outputs { let to = way(o.len()); firsts.push(to); w.list.push(made(&o[0], start, to)); last = start }
            if found.keep { let to = way(n); firsts.push(to); w.list.push(Word { place: start, len: to - start, ..matched[0].clone() }); last = start }
            for (o, first) in found.outputs.iter().zip(&firsts) {
                for (i, text) in o.iter().enumerate().skip(1) { let from = first + i as i32 - 1; w.list.push(made(text, from, if i + 1 == o.len() { end } else { from + 1 })); last = from }
            }
            if found.keep && let Some(first) = firsts.last() {
                for (i, x) in matched.iter().enumerate().skip(1) { let from = first + i as i32 - 1; w.list.push(Word { place: from, len: if i + 1 == n { end - from } else { 1 }, ..x.clone() }); last = from }
            }
            next = end;
            seen = matched[n - 1].place;
            at += n;
        }
        w.next = last + (w.next - seen).max(1);
    }
    Arc::new(move |w| apply(&map, w))
}

/// Nodes in a row that come into being when they're asked for.
#[derive(Default)]
struct Row<T>(Vec<T>);
impl<T: Default> Row<T> {
    fn get(&mut self, i: i32) -> &mut T { let i = i.max(0) as usize; if self.0.len() <= i { self.0.resize_with(i + 1, T::default) } &mut self.0[i] }
    fn last(&self) -> i32 { self.0.len() as i32 - 1 }
}
/// Puts the ways through a graph back into one row, which is all that an index can hold.
pub fn flatten() -> Filter {
    struct In<'a> { words: Vec<Word<'a>>, out: i32, node: i32, most: i32, least: i32, next: usize }
    impl Default for In<'_> { fn default() -> Self { In { words: vec![], out: -1, node: -1, most: -1, least: i32::MAX, next: 0 } } }
    struct Out { nodes: Vec<i32>, node: i32, next: usize, start: i64, end: i64 }
    impl Default for Out { fn default() -> Self { Out { nodes: vec![], node: -1, next: 0, start: -1, end: -1 } } }
    #[derive(Default)]
    struct Flat<'a> { ins: Row<In<'a>>, outs: Row<Out>, from: i32, at: i32, done: bool, last_start: i64, list: Vec<Word<'a>> }
    impl<'a> Flat<'a> {
        fn hole(&mut self, start: i64, step: i32) {
            let from = self.from;
            self.ins.get(from).node = from;
            let before = from - step;
            let to = if before >= 0 {
                let least = self.ins.get(before).least;
                if least < from { self.ins.get(least).out + 1 } else { self.outs.last() }
            } else { self.outs.last() + 1 };
            self.ins.get(from).out = to;
            let o = self.outs.get(to);
            if o.node == -1 { (o.node, o.start) = (to, start) } else { o.start = o.start.max(start) }
            o.nodes.push(from);
        }
        fn put(&mut self, w: Word<'a>, step: i32) {
            self.from += step;
            let (from, start, end) = (self.from, w.start as i64, w.end as i64);
            let to = from + w.len;
            if self.ins.get(from).node == -1 { self.hole(start, step) } else {
                let mut out = self.ins.get(from).out;
                if step > 1 && { let before = self.ins.get(from - step); let (o, least) = (before.out, before.least); out - o <= 1 && least != from } {
                    self.outs.get(out).nodes.retain(|n| *n != from);
                    self.ins.get(from).out = -1;
                    let was = self.outs.get(out).end;
                    self.hole(start, step);
                    out = self.ins.get(from).out;
                    self.outs.get(out).end = was;
                }
                let o = self.outs.get(out);
                o.start = o.start.max(start);
            }
            let src = self.ins.get(from);
            src.words.push(w);
            (src.most, src.least) = (src.most.max(to), src.least.min(to));
            let (after, node) = (src.out + 1, self.ins.get(to));
            if node.node == -1 { node.node = to }
            let was = node.out;
            if after > was {
                node.out = after;
                if was != -1 { self.outs.get(was).nodes.retain(|n| *n != to) }
                self.outs.get(after).nodes.push(to);
            }
            let o = self.ins.get(to).out;
            let o = self.outs.get(o);
            if o.end == -1 || end < o.end { o.end = end }
        }
        fn release(&mut self) {
            while self.at < self.outs.last() {
                let at = self.at;
                let nodes = self.outs.get(at).nodes.clone();
                if nodes.is_empty() { self.at += 1; continue }
                let most = nodes.iter().map(|n| self.ins.get(*n).most).max().unwrap_or(-1);
                if most > self.from && !self.done { return }
                let next = self.outs.get(at).next;
                let node = self.ins.get(nodes[next]);
                if node.words.is_empty() {
                    if nodes.len() > 1 { self.outs.get(at).next += 1; if next + 1 < nodes.len() { continue } }
                    self.at += 1;
                    continue;
                }
                let mut w = node.words[node.next].clone();
                node.next += 1;
                let (to, spent) = (node.node + w.len, node.next == node.words.len());
                let to = self.ins.get(to).out;
                (w.place, w.len) = (at, to - at);
                let (start, end) = (self.last_start.max(self.outs.get(at).start), self.outs.get(to).end);
                (w.start, w.end) = (start as usize, start.max(end) as usize);
                self.last_start = start;
                self.list.push(w);
                if spent { let o = self.outs.get(at); o.next += 1; if o.next == nodes.len() { self.at += 1 } }
            }
        }
    }
    Arc::new(|w| {
        let mut f = Flat { from: -1, ..Flat::default() };
        (f.ins.get(0).node, f.ins.get(0).out) = (0, 0);
        *f.outs.get(0) = Out { nodes: vec![0], node: 0, next: 0, start: 0, end: -1 };
        let mut seen = -1;
        for x in std::mem::take(&mut w.list) { let step = x.place - seen; seen = x.place; f.release(); f.put(x, step) }
        f.done = true;
        f.release();
        w.next = f.list.last().map_or(-1, |l| l.place) + (w.next - seen).max(1);
        w.list = f.list;
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(rules: &[&str], expand: bool, text: &str, graph: bool) -> Vec<String> {
        let words = |t: &str| t.split(' ').enumerate().map(|(i, w)| (w.to_string(), i as i32)).collect();
        let map = Arc::new(Map::parse(&rules.iter().map(|r| r.to_string()).collect::<Vec<_>>(), expand, false, &words).unwrap());
        let mut w = super::super::words::whitespace(255)(text);
        if graph { synonym_graph(map)(&mut w) } else { synonym(map)(&mut w) }
        w.list.iter().map(|w| format!("{}{}{}", w.text, w.place, if w.len > 1 { format!("+{}", w.len) } else { String::new() })).collect()
    }
    #[test]
    fn as_lucene_does() {
        assert_eq!(run(&["usa, united states"], true, "the usa won", true), ["the0", "united1", "usa1+2", "states2", "won3"]);
        assert_eq!(run(&["usa, united states"], true, "the united states won", true), ["the0", "usa1+2", "united1", "states2", "won3"]);
        assert_eq!(run(&["usa, united states"], true, "the usa won", false), ["the0", "usa1", "united1", "won2", "states2"]);
        assert_eq!(run(&["usa, united states"], true, "the united states won", false), ["the0", "united1", "usa1+2", "states2", "won3"]);
        assert_eq!(run(&["a\\,b, x"], true, "a,b", true), ["x0", "a,b0"]);
        assert_eq!(run(&["a b => x y z"], true, "a b c", false), ["x0", "y1", "c2", "z2"]);
    }
}
