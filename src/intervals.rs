//! The `intervals` query: words, or groups of words, in a given order or near each other. Fields can be mixed, which
//! works when their positions line up. Follows Lucene's minimal intervals: one that contains another doesn't count.
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tantivy::postings::{Postings, SegmentPostings};
use tantivy::query::{EnableScoring, Explanation, Query, Scorer, Weight};
use tantivy::schema::IndexRecordOption;
use tantivy::{DocId, DocSet, Score, SegmentReader, TERMINATED, TantivyError, Term};

#[derive(Clone, Debug, PartialEq)]
pub enum Rule {
    /// Matches nothing: a query with no words left in it.
    Nothing,
    Word(Term),
    Any(Vec<Rule>),
    All { rules: Vec<Rule>, ordered: bool, max_gaps: Option<u32> },
    /// The same one-position rule a number of times in a row.
    Repeat(Box<Rule>, usize),
    /// A rule from [use_field]. It matches the same, but Lucene doesn't see it as the same rule.
    Field(Box<Rule>),
}
impl Rule {
    // Lucene simplifies rules before matching. Some of that shows in the scores, so do the same.
    pub fn any(rules: Vec<Rule>) -> Rule {
        let mut flat: Vec<Rule> = rules.into_iter().flat_map(|r| if let Rule::Any(inner) = r { inner } else { vec![r] }).collect();
        flat.sort_by_cached_key(|r| format!("{r:?}"));
        flat.dedup();
        if flat.len() < 2 { flat.pop().unwrap_or(Rule::Nothing) } else { Rule::Any(flat) }
    }
    /// An error says what isn't supported.
    pub fn all(rules: Vec<Rule>, ordered: bool, max_gaps: Option<u32>) -> Result<Rule, &'static str> {
        if rules.len() < 2 { return Ok(rules.into_iter().next().unwrap_or(Rule::Nothing)) }
        if max_gaps.is_some() && !rules.iter().all(Rule::is_single) { return Err("[max_gaps] in [intervals] around rules that match more than one word") }
        let mut flat = rules;
        if !ordered && flat.iter().enumerate().any(|(i, r)| flat[..i].contains(r)) { return Err("the same rule twice in [intervals] that aren't [ordered]") }
        if ordered && max_gaps != Some(0) {
            let mut runs: Vec<(Rule, usize)> = vec![];
            for r in flat { match runs.last_mut() { Some((last, n)) if *last == r => *n += 1, _ => runs.push((r, 1)) } }
            if runs.iter().any(|(r, n)| *n > 1 && !r.is_single()) { return Err("a rule for several words twice in a row in [intervals]") }
            flat = runs.into_iter().map(|(r, n)| if n == 1 { r } else { Rule::Repeat(Box::new(r), n) }).collect();
            if flat.len() == 1 && max_gaps.is_none() { return Ok(flat.pop().unwrap()) }
        }
        Ok(Rule::All { rules: flat, ordered, max_gaps })
    }
    /// How many positions a match uses. Only right when every part is one position wide.
    fn used(&self) -> u32 { match self { Rule::Repeat(_, n) => *n as u32, Rule::All { rules, .. } => rules.iter().map(Rule::used).sum(), _ => 1 } }
    /// The fewest positions a match can take, except that Lucene counts repeats once.
    fn width(&self) -> u32 {
        match self { Rule::Nothing => 0, Rule::Word(_) => 1, Rule::Repeat(r, _) | Rule::Field(r) => r.width(), Rule::Any(r) => r.iter().map(Rule::width).min().unwrap_or(0), Rule::All { rules, .. } => rules.iter().map(Rule::width).sum() }
    }
    /// Whether every match is exactly one position.
    pub fn is_single(&self) -> bool {
        match self { Rule::Nothing | Rule::Word(_) => true, Rule::Any(r) => r.iter().all(Rule::is_single), Rule::Field(r) => r.is_single(), Rule::All { .. } | Rule::Repeat(..) => false }
    }
    /// The words, when having any of them is all it takes.
    pub fn any_word(&self) -> Option<Vec<Term>> {
        match self { Rule::Nothing => Some(vec![]), Rule::Word(t) => Some(vec![t.clone()]), Rule::Field(r) => r.any_word(), Rule::Any(r) => Some(r.iter().map(Rule::any_word).collect::<Option<Vec<_>>>()?.concat()), _ => None }
    }
    /// Whether some of it looks in another field.
    pub fn has_other_field(&self) -> bool {
        match self { Rule::Nothing | Rule::Word(_) => false, Rule::Field(_) => true, Rule::Repeat(r, _) => r.has_other_field(), Rule::Any(r) | Rule::All { rules: r, .. } => r.iter().any(Rule::has_other_field) }
    }
    /// Every word in it.
    pub fn words(&self, out: &mut HashSet<String>) {
        match self { Rule::Nothing => {} Rule::Word(t) => out.extend(t.value().as_str().map(str::to_string)), Rule::Field(r) | Rule::Repeat(r, _) => r.words(out), Rule::Any(r) | Rule::All { rules: r, .. } => for r in r { r.words(out) } }
    }
    /// Whether it depends on how Lucene goes through it which words are part of a match.
    pub fn is_tangled(&self) -> bool {
        match self {
            Rule::Nothing | Rule::Word(_) => false,
            Rule::Field(r) | Rule::Repeat(r, _) => r.is_tangled(),
            Rule::Any(r) => r.iter().filter(|r| !r.is_single()).count() > 1 || r.iter().any(Rule::is_tangled),
            Rule::All { rules, .. } => {
                let mut seen = HashSet::new();
                rules.iter().any(|r| { let mut own = HashSet::new(); r.words(&mut own); r.is_tangled() || own.into_iter().any(|w| !seen.insert(w)) })
            }
        }
    }
    /// The matches in one text, given where each of its words is: the positions of the words that each one is made of,
    /// with the first and the last.
    pub fn uses(&self, text: &HashMap<&str, Vec<u32>>) -> Vec<(Vec<u32>, (u32, u32))> {
        let mut out: Vec<(Vec<u32>, (u32, u32))> = match self {
            Rule::Nothing => return vec![],
            Rule::Word(t) => return t.value().as_str().and_then(|w| text.get(w)).into_iter().flatten().map(|p| (vec![*p], (*p, *p))).collect(),
            Rule::Field(r) => return r.uses(text),
            Rule::Any(r) => r.iter().flat_map(|r| r.uses(text)).collect(),
            Rule::Repeat(r, n) => return r.uses(text).windows(*n).map(|w| (w.iter().flat_map(|x| x.0.clone()).collect(), (w[0].1.0, w[*n - 1].1.1))).collect(),
            Rule::All { rules, ordered, .. } => {
                let parts: Vec<Vec<(Vec<u32>, (u32, u32))>> = rules.iter().map(|r| r.uses(text)).collect();
                let lists: Vec<Vec<(u32, u32)>> = parts.iter().map(|p| p.iter().map(|x| x.1).collect()).collect();
                if lists.iter().any(Vec::is_empty) { return vec![] }
                let mut out = vec![];
                let found = |at: &[usize], ends: (u32, u32)| out.push((parts.iter().zip(at).flat_map(|(p, i)| p[*i].0.clone()).collect(), ends));
                let lists: Vec<&[(u32, u32)]> = lists.iter().map(Vec::as_slice).collect();
                if *ordered { in_order(&lists, found) } else { near(&lists, found) }
                out
            }
        };
        out.sort_by_key(|(_, (start, end))| (*start, std::cmp::Reverse(*end)));
        let mut kept: Vec<(Vec<u32>, (u32, u32))> = vec![];
        for x in out { while kept.last().is_some_and(|k| k.1.1 >= x.1.1) { kept.pop(); } kept.push(x) }
        if let Rule::All { max_gaps: Some(g), .. } = self { let longest = g.saturating_add(self.used()); kept.retain(|(_, (start, end))| end - start < longest) }
        kept
    }
    /// Whether taking the first match of each part in turn finds a match if there is one.
    fn is_greedy(&self) -> bool {
        match self { Rule::Nothing | Rule::Word(_) => true, Rule::Field(r) | Rule::Repeat(r, _) => r.is_greedy(), Rule::Any(r) => r.iter().all(Rule::is_greedy), Rule::All { rules, ordered, max_gaps } => *ordered && max_gaps.is_none() && rules.iter().all(Rule::is_greedy) }
    }
    fn open(&self, reader: &SegmentReader) -> tantivy::Result<Node> {
        if let Rule::Field(r) = self { return r.open(reader) }
        let all = |rules: &[Rule]| rules.iter().map(|r| r.open(reader)).collect::<tantivy::Result<Vec<_>>>();
        let what = match self {
            Rule::Nothing | Rule::Field(_) => What::Word(None, vec![]),
            Rule::Word(t) => What::Word(reader.inverted_index(t.field())?.read_postings(t, IndexRecordOption::WithFreqsAndPositions)?, vec![]),
            Rule::Any(r) => What::Any(all(r)?),
            Rule::All { rules, ordered, max_gaps } => What::All { nodes: all(rules)?, ordered: *ordered, longest: max_gaps.map(|g| g.saturating_add(self.used())) },
            Rule::Repeat(r, n) => What::Repeat(Box::new(r.open(reader)?), *n),
        };
        Ok(Node { what, found: vec![] })
    }
}

#[derive(Clone, Debug)]
pub struct Intervals {
    pub rule: Rule,
    /// Other conditions the record must meet. Checked first, because reading positions is the slow part.
    pub within: Option<Arc<dyn Query>>,
    /// False when only whether it matches is needed, which is quicker.
    pub scored: bool,
}
impl Query for Intervals {
    fn weight(&self, scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> {
        let scored = self.scored && scoring.is_scoring_enabled();
        let off = match scoring { EnableScoring::Enabled { searcher, .. } => EnableScoring::disabled_from_searcher(searcher), off => off };
        Ok(Box::new(IntervalsWeight { rule: self.rule.clone(), scored, within: self.within.as_ref().map(|q| q.weight(off)).transpose()? }))
    }
}
struct IntervalsWeight { rule: Rule, scored: bool, within: Option<Box<dyn Weight>> }
impl Weight for IntervalsWeight {
    fn scorer(&self, reader: &SegmentReader, boost: Score) -> tantivy::Result<Box<dyn Scorer>> {
        let mut s = IntervalsScorer { greedy: !self.scored && self.rule.is_greedy(), node: self.rule.open(reader)?, width: self.rule.width(), boost: self.scored.then_some(boost), within: self.within.as_ref().map(|w| w.scorer(reader, 1.0)).transpose()?, doc: 0 };
        s.find(0);
        Ok(Box::new(s))
    }
    fn explain(&self, reader: &SegmentReader, doc: DocId) -> tantivy::Result<Explanation> {
        let mut scorer = self.scorer(reader, 1.0)?;
        if scorer.doc() > doc || scorer.seek(doc) != doc { return Err(TantivyError::InvalidArgument(format!("document {doc} doesn't match"))) }
        Ok(Explanation::new("intervals", scorer.score()))
    }
}

struct IntervalsScorer { greedy: bool, node: Node, width: u32, boost: Option<Score>, within: Option<Box<dyn Scorer>>, doc: DocId }
impl IntervalsScorer {
    fn find(&mut self, mut target: DocId) -> DocId {
        loop {
            target = self.node.candidate(target);
            if target >= TERMINATED { break }
            if let Some(w) = &mut self.within {
                let doc = if w.doc() < target { w.seek(target) } else { w.doc() };
                if doc > target { target = doc; continue }
            }
            if self.greedy { if self.node.first(target, 0).is_some() { break } } else {
                self.node.evaluate(target);
                if !self.node.found.is_empty() { break }
            }
            target += 1;
        }
        self.doc = target.min(TERMINATED);
        self.doc
    }
}
impl DocSet for IntervalsScorer {
    fn advance(&mut self) -> DocId { if self.doc < TERMINATED { self.find(self.doc + 1) } else { TERMINATED } }
    fn seek(&mut self, target: DocId) -> DocId { if target > self.doc { self.find(target) } else { self.doc } }
    fn doc(&self) -> DocId { self.doc }
    fn size_hint(&self) -> u32 { self.within.as_ref().map_or(u32::MAX, |w| w.size_hint()).min(self.node.size()) }
}
impl Scorer for IntervalsScorer {
    /// More and tighter matches score higher, up to the boost.
    fn score(&mut self) -> Score {
        let Some(boost) = self.boost else { return 1.0 };
        let frequency: f32 = self.node.found.iter().map(|(start, end)| 1.0 / (end - start + 2).saturating_sub(self.width).max(1) as f32).sum();
        boost * (1.0 - 1.0 / (1.0 + frequency))
    }
}

enum What { Word(Option<SegmentPostings>, Vec<u32>), Any(Vec<Node>), All { nodes: Vec<Node>, ordered: bool, longest: Option<u32> }, Repeat(Box<Node>, usize) }
/// A rule on one segment. `found` holds the current record's intervals, first and last position, in order.
struct Node { what: What, found: Vec<(u32, u32)> }

impl Node {
    /// The first record from `target` on that has the words needed, in any position.
    fn candidate(&mut self, mut target: DocId) -> DocId {
        match &mut self.what {
            What::Word(None, _) => TERMINATED,
            What::Word(Some(p), _) => if p.doc() < target { p.seek(target) } else { p.doc() },
            What::Repeat(node, _) => node.candidate(target),
            What::Any(nodes) => nodes.iter_mut().map(|n| n.candidate(target)).min().unwrap_or(TERMINATED),
            What::All { nodes, .. } => 'next: loop {
                if target >= TERMINATED { return TERMINATED }
                for n in nodes.iter_mut() {
                    let doc = n.candidate(target);
                    if doc > target { target = doc; continue 'next }
                }
                return target;
            },
        }
    }

    fn size(&self) -> u32 {
        match &self.what { What::Word(p, _) => p.as_ref().map_or(0, |p| p.size_hint()), What::Repeat(n, _) => n.size(), What::Any(n) => n.iter().map(Node::size).fold(0, u32::saturating_add), What::All { nodes, .. } => nodes.iter().map(Node::size).min().unwrap_or(0) }
    }

    /// Where the match that ends soonest ends, starting at `from` or later. Only for greedy rules.
    fn first(&mut self, doc: DocId, from: u32) -> Option<u32> {
        match &mut self.what {
            What::Word(None, _) => None,
            What::Word(Some(p), positions) => {
                if p.doc() < doc { p.seek(doc); }
                if p.doc() != doc { return None }
                p.positions(positions);
                positions.iter().copied().find(|x| *x >= from)
            }
            What::Any(nodes) => nodes.iter_mut().filter_map(|n| n.first(doc, from)).min(),
            What::Repeat(node, n) => (0..*n).try_fold(from, |from, _| Some(node.first(doc, from)? + 1)).map(|next| next - 1),
            What::All { nodes, .. } => nodes.iter_mut().try_fold(from, |from, n| Some(n.first(doc, from)? + 1)).map(|next| next - 1),
        }
    }

    fn evaluate(&mut self, doc: DocId) {
        self.found.clear();
        match &mut self.what {
            What::Word(None, _) => {}
            What::Word(Some(p), positions) => if p.doc() == doc {
                p.positions(positions);
                self.found.extend(positions.iter().map(|x| (*x, *x)));
            },
            What::Any(nodes) => {
                for n in nodes { if n.candidate(doc) == doc { n.evaluate(doc); self.found.extend(&n.found) } }
                keep_minimal(&mut self.found);
            }
            What::Repeat(node, n) => {
                node.evaluate(doc);
                self.found.extend(node.found.windows(*n).map(|w| (w[0].0, w[*n - 1].1)));
            }
            What::All { nodes, ordered, longest } => {
                for n in nodes.iter_mut() { n.evaluate(doc); if n.found.is_empty() { return } }
                let lists: Vec<&[(u32, u32)]> = nodes.iter().map(|n| n.found.as_slice()).collect();
                let found = |_: &[usize], ends| self.found.push(ends);
                if *ordered { in_order(&lists, found) } else { near(&lists, found) }
                keep_minimal(&mut self.found);
                if let Some(longest) = longest { self.found.retain(|(start, end)| end - start < *longest) }
            }
        }
    }
}

/// Drop repeats and intervals that contain another.
fn keep_minimal(found: &mut Vec<(u32, u32)>) {
    if found.len() < 2 { return }
    found.sort_unstable_by_key(|(start, end)| (*start, std::cmp::Reverse(*end)));
    let mut kept: Vec<(u32, u32)> = Vec::with_capacity(found.len());
    for x in found.iter() {
        while kept.last().is_some_and(|k| k.1 >= x.1) { kept.pop(); }
        kept.push(*x);
    }
    *found = kept;
}

/// From each start, the nearest way to have every part after the one before.
fn in_order(lists: &[&[(u32, u32)]], mut found: impl FnMut(&[usize], (u32, u32))) {
    let mut at = vec![0; lists.len()];
    for (n, (start, first_end)) in lists[0].iter().enumerate() {
        at[0] = n;
        let mut end = *first_end;
        for (list, i) in lists.iter().zip(&mut at).skip(1) {
            while list.get(*i).is_some_and(|x| x.0 <= end) { *i += 1 }
            let Some(x) = list.get(*i) else { return };
            end = x.1;
        }
        found(&at, (*start, end));
    }
}

/// The smallest stretches that have every part, in any order.
fn near(lists: &[&[(u32, u32)]], mut found: impl FnMut(&[usize], (u32, u32))) {
    let mut at = vec![0; lists.len()];
    loop {
        let (mut first, mut end) = (0, 0);
        for (i, list) in lists.iter().enumerate() {
            end = end.max(list[at[i]].1);
            if list[at[i]].0 < lists[first][at[first]].0 { first = i }
        }
        found(&at, (lists[first][at[first]].0, end));
        at[first] += 1;
        if at[first] == lists[first].len() { return }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(ordered: bool, lists: &[&[u32]]) -> Vec<(u32, u32)> {
        let lists: Vec<Vec<(u32, u32)>> = lists.iter().map(|l| l.iter().map(|x| (*x, *x)).collect()).collect();
        let mut out = vec![];
        let lists: Vec<&[(u32, u32)]> = lists.iter().map(Vec::as_slice).collect();
        if ordered { in_order(&lists, |_, x| out.push(x)) } else { near(&lists, |_, x| out.push(x)) }
        keep_minimal(&mut out);
        out
    }
    #[test]
    fn order_matters_only_in_order() {
        assert_eq!(run(true, &[&[0, 2], &[3]]), [(2, 3)]);
        assert_eq!(run(true, &[&[3], &[0, 2]]), []);
        assert_eq!(run(true, &[&[0, 1], &[0, 1]]), [(0, 1)]); // the same layer can't fill two places
        assert_eq!(run(false, &[&[3], &[0, 2, 9]]), [(2, 3), (3, 9)]);
    }
}
