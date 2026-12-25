//! The `intervals` query: words, or groups of words, in a given order or near each other. Fields can be mixed, which
//! works when their positions line up. Follows Lucene's minimal intervals: one that contains another doesn't count.
use crate::late;
use crate::painless::{Read, V};
use crate::scripts::{Mine, Runner, queries::Tried};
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
    /// Those matches of a rule that something else agrees with.
    Only(Box<Rule>, Sieve),
}
/// What else a match has to do: have a match of another rule in it, around it and so on, or not have one. Or a script tells.
#[derive(Clone, Debug, PartialEq)]
pub enum Sieve { Has(Where, Box<Rule>), HasNot(Where, Box<Rule>), Script(Arc<Tried>), /** No more than so many positions in it that aren't part of it. */ Gaps(u32) }
/// Where the other match is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Where { Inside, Around, Over, After, Before }
impl Where {
    /// (For Lucene, what's at the first position is before what else begins there.)
    fn is(self, (start, end, ..): Span, (from, to, ..): Span) -> bool {
        match self { Where::Inside => start <= from && to <= end, Where::Around => from <= start && end <= to, Where::Over => from <= end && start <= to, Where::After => end < from.max(1), Where::Before => to < start }
    }
}
/// The first and the last position of a match, how many between them aren't part of it, and how wide it's counted as when
/// it's part of another. (Parts can overlap, and then Lucene counts fewer than none.)
type Span = (u32, u32, i32, i32);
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
        if let Some(most) = max_gaps && !rules.iter().all(Rule::is_single) {
            if ordered && most == 0 { return Ok(Rule::any(apart(&rules)?.into_iter().map(|rules| Rule::All { rules, ordered, max_gaps }).collect())) }
            return Rule::all(rules, ordered, None)?.only(Sieve::Gaps(most))
        }
        let mut flat = rules;
        if !ordered || max_gaps != Some(0) {
            let mut runs: Vec<(Rule, usize)> = vec![];
            // Without an order, it doesn't matter where the same one is.
            for r in flat { let from = if ordered { runs.len().saturating_sub(1) } else { 0 }; match runs[from..].iter_mut().find(|(o, _)| *o == r) { Some((_, n)) => *n += 1, None => runs.push((r, 1)) } }
            flat = runs.into_iter().map(|(r, n)| if n == 1 { r } else { Rule::Repeat(Box::new(r), n) }).collect();
            if flat.len() == 1 && max_gaps.is_none() { return Ok(flat.pop().unwrap()) }
        }
        Ok(Rule::All { rules: flat, ordered, max_gaps })
    }
    /// The matches of a rule that something else agrees with. An error says what isn't supported.
    pub fn only(self, by: Sieve) -> Result<Rule, &'static str> {
        if let Sieve::Script(s) = &by && s.has("aps") && self.is_vague() { return Err("a script with [gaps] in [intervals] around an [any_of] of several groups of words") }
        // Lucene asks about each way to match by itself then.
        let ways = match by {
            Sieve::Script(_) | Sieve::Has(Where::After | Where::Before | Where::Over, _) | Sieve::HasNot(Where::Over, _) => vec![Rule::Only(self.into(), by)],
            Sieve::Has(Where::Around, b) => b.apart()?.into_iter().map(|b| Rule::Only(self.clone().into(), Sieve::Has(Where::Around, b.into()))).collect(),
            Sieve::HasNot(Where::Around, b) => b.apart()?.into_iter().map(|b| Rule::Only(self.clone().into(), Sieve::HasNot(Where::Around, b.into()))).collect(),
            by => self.apart()?.into_iter().map(|a| Rule::Only(a.into(), by.clone())).collect(),
        };
        Ok(Rule::any(ways))
    }
    /// The ways to match that Lucene looks at apart: any single word, and each of the others.
    fn apart(&self) -> Result<Vec<Rule>, &'static str> {
        let ways = match self {
            Rule::Any(r) => r.clone(),
            Rule::Only(r, by @ Sieve::Has(Where::Over, _)) => r.apart()?.into_iter().map(|r| Rule::Only(r.into(), by.clone())).collect(),
            Rule::All { rules, ordered, max_gaps } => apart(rules)?.into_iter().map(|rules| Rule::All { rules, ordered: *ordered, max_gaps: *max_gaps }).collect(),
            r => vec![r.clone()],
        };
        let (short, long): (Vec<Rule>, Vec<Rule>) = ways.into_iter().partition(|r| r.width() == 1);
        Ok((!short.is_empty()).then(|| Rule::any(short)).into_iter().chain(long).collect())
    }
    /// Whether a script tells about some of it.
    pub fn has_script(&self) -> bool {
        match self { Rule::Nothing | Rule::Word(_) => false, Rule::Only(_, Sieve::Script(_)) => true, Rule::Only(r, Sieve::Has(_, b) | Sieve::HasNot(_, b)) => r.has_script() || b.has_script(), Rule::Field(r) | Rule::Repeat(r, _) | Rule::Only(r, _) => r.has_script(), Rule::Any(r) | Rule::All { rules: r, .. } => r.iter().any(Rule::has_script) }
    }
    /// It without scripts: that matches wherever it does, and in other places. (With more to choose from, Lucene may find a
    /// match that's shorter and still has more gaps in it.)
    pub fn without_scripts(&self) -> Rule {
        let all = |r: &[Rule]| r.iter().map(Rule::without_scripts).collect();
        match self { r if !r.has_script() => r.clone(), Rule::Only(r, _) => r.without_scripts(), Rule::Field(r) => Rule::Field(r.without_scripts().into()), Rule::Repeat(r, n) => Rule::Repeat(r.without_scripts().into(), *n), Rule::Any(r) => Rule::Any(all(r)), Rule::All { rules, ordered, .. } => Rule::All { rules: all(rules), ordered: *ordered, max_gaps: None }, r => r.clone() }
    }
    /// Whether two ways to match in the same place can have other gaps. Which of them counts is up to how Lucene goes through them.
    fn is_vague(&self) -> bool {
        match self { Rule::Nothing | Rule::Word(_) => false, Rule::Field(r) | Rule::Repeat(r, _) | Rule::Only(r, _) => r.is_vague(), Rule::Any(r) => r.iter().filter(|r| !r.is_single()).count() > 1 || r.iter().any(Rule::is_vague), Rule::All { rules, .. } => rules.iter().any(Rule::is_vague) }
    }
    /// How many positions a match uses. Only right when every part is one position wide.
    fn used(&self) -> u32 { match self { Rule::Repeat(_, n) => *n as u32, Rule::All { rules, .. } => rules.iter().map(Rule::used).sum(), _ => 1 } }
    /// The fewest positions a match can take, except that Lucene counts repeats once.
    fn width(&self) -> u32 {
        match self { Rule::Nothing => 0, Rule::Word(_) => 1, Rule::Repeat(r, _) | Rule::Field(r) | Rule::Only(r, _) => r.width(), Rule::Any(r) => r.iter().map(Rule::width).min().unwrap_or(0), Rule::All { rules, .. } => rules.iter().map(Rule::width).sum() }
    }
    /// Whether every match is exactly one position.
    pub fn is_single(&self) -> bool {
        match self { Rule::Nothing | Rule::Word(_) => true, Rule::Any(r) => r.iter().all(Rule::is_single), Rule::Field(r) | Rule::Only(r, _) => r.is_single(), Rule::All { .. } | Rule::Repeat(..) => false }
    }
    /// Whether `used` is right about it.
    fn is_counted(&self) -> bool { match self { Rule::Repeat(r, _) => r.is_single(), r => r.is_single() } }
    /// The words, when having any of them is all it takes.
    pub fn any_word(&self) -> Option<Vec<Term>> {
        match self { Rule::Nothing => Some(vec![]), Rule::Word(t) => Some(vec![t.clone()]), Rule::Field(r) => r.any_word(), Rule::Any(r) => Some(r.iter().map(Rule::any_word).collect::<Option<Vec<_>>>()?.concat()), _ => None }
    }
    /// Whether some of it looks in another field.
    pub fn has_other_field(&self) -> bool {
        match self { Rule::Nothing | Rule::Word(_) => false, Rule::Field(_) => true, Rule::Only(r, Sieve::Has(_, b) | Sieve::HasNot(_, b)) => r.has_other_field() || b.has_other_field(), Rule::Repeat(r, _) | Rule::Only(r, _) => r.has_other_field(), Rule::Any(r) | Rule::All { rules: r, .. } => r.iter().any(Rule::has_other_field) }
    }
    /// Every word in it.
    pub fn words(&self, out: &mut HashSet<String>) {
        match self { Rule::Nothing => {} Rule::Word(t) => out.extend(t.value().as_str().map(str::to_string)), Rule::Field(r) | Rule::Repeat(r, _) | Rule::Only(r, _) => r.words(out), Rule::Any(r) | Rule::All { rules: r, .. } => for r in r { r.words(out) } }
    }
    /// Whether it depends on how Lucene goes through it which words are part of a match.
    pub fn is_tangled(&self) -> bool {
        match self {
            Rule::Nothing | Rule::Word(_) => false,
            Rule::Only(..) => true,
            Rule::All { rules, max_gaps: Some(_), .. } if !rules.iter().all(Rule::is_counted) => true,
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
            Rule::Field(r) | Rule::Only(r, _) => return r.uses(text),
            Rule::Any(r) => r.iter().flat_map(|r| r.uses(text)).collect(),
            Rule::Repeat(r, n) => return r.uses(text).windows(*n).map(|w| (w.iter().flat_map(|x| x.0.clone()).collect(), (w[0].1.0, w[*n - 1].1.1))).collect(),
            Rule::All { rules, ordered, .. } => {
                let parts: Vec<Vec<(Vec<u32>, (u32, u32))>> = rules.iter().map(|r| r.uses(text)).collect();
                let lists: Vec<Vec<Span>> = parts.iter().map(|p| p.iter().map(|x| (x.1.0, x.1.1, 0, 0)).collect()).collect();
                if lists.iter().any(Vec::is_empty) { return vec![] }
                let mut out = vec![];
                let found = |at: &[usize], (start, end, ..): Span| out.push((parts.iter().zip(at).flat_map(|(p, i)| p[*i].0.clone()).collect(), (start, end)));
                let lists: Vec<&[Span]> = lists.iter().map(Vec::as_slice).collect();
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
        match self { Rule::Nothing | Rule::Word(_) => true, Rule::Only(..) => false, Rule::Field(r) | Rule::Repeat(r, _) => r.is_greedy(), Rule::Any(r) => r.iter().all(Rule::is_greedy), Rule::All { rules, ordered, max_gaps } => *ordered && max_gaps.is_none() && rules.iter().all(Rule::is_greedy) }
    }
    fn open(&self, reader: &SegmentReader) -> tantivy::Result<Node> {
        if let Rule::Field(r) = self { return r.open(reader) }
        let all = |rules: &[Rule]| rules.iter().map(|r| r.open(reader)).collect::<tantivy::Result<Vec<_>>>();
        let what = match self {
            Rule::Nothing | Rule::Field(_) => What::Word(None, vec![]),
            Rule::Word(t) => What::Word(reader.inverted_index(t.field())?.read_postings(t, IndexRecordOption::WithFreqsAndPositions)?, vec![]),
            Rule::Any(r) => What::Any(all(r)?),
            Rule::All { rules, ordered, max_gaps } => What::All { nodes: all(rules)?, ordered: *ordered, close: *ordered && *max_gaps == Some(0), longest: max_gaps.filter(|g| !(*ordered && *g == 0) && rules.iter().all(Rule::is_counted)).map(|g| g.saturating_add(self.used())) },
            Rule::Repeat(r, n) => What::Repeat(Box::new(r.open(reader)?), *n),
            Rule::Only(r, by) => What::Only(Box::new(r.open(reader)?), match by { Sieve::Has(at, b) => Sift::Rule(*at, true, Box::new(b.open(reader)?)), Sieve::HasNot(at, b) => Sift::Rule(*at, false, Box::new(b.open(reader)?)), Sieve::Script(t) => Sift::Script(Mine::new(t.runner_alone()), t.clone()), Sieve::Gaps(n) => Sift::Gaps(*n) }),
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
/// For those with a script, which is only asked about records that match everything else.
impl late::Check for Intervals { fn weight(&self, _: EnableScoring<'_>) -> tantivy::Result<Box<dyn late::Ready>> { Ok(Box::new(self.clone())) } }
impl late::Ready for Intervals {
    fn open(&self, reader: &SegmentReader, boost: Score) -> tantivy::Result<Box<dyn late::Tell>> { Ok(Box::new(IntervalsScorer { greedy: false, node: self.rule.open(reader)?, width: self.rule.width(), boost: self.scored.then_some(boost), within: None, doc: 0 })) }
}
impl late::Tell for IntervalsScorer {
    fn tell(&mut self, doc: DocId, _: &mut dyn FnMut() -> Score) -> Option<f64> {
        if self.node.candidate(doc) != doc { return None }
        self.node.evaluate(doc);
        (!self.node.found.is_empty()).then(|| f64::from(self.score()))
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
        let frequency: f32 = self.node.found.iter().map(|(start, end, ..)| 1.0 / (end - start + 2).saturating_sub(self.width).max(1) as f32).sum();
        boost * (1.0 - 1.0 / (1.0 + frequency))
    }
}

enum What { Word(Option<SegmentPostings>, Vec<u32>), Any(Vec<Node>), All { nodes: Vec<Node>, ordered: bool, /** Each has to begin right where the one before ends. */ close: bool, longest: Option<u32> }, Repeat(Box<Node>, usize), Only(Box<Node>, Sift) }
enum Sift { Rule(Where, bool, Box<Node>), Script(Mine<Runner>, Arc<Tried>), Gaps(u32) }
impl Sift {
    /// Leave out what doesn't pass.
    fn sift(&mut self, doc: DocId, found: &mut Vec<Span>) {
        match self {
            Sift::Rule(at, wanted, node) => {
                if node.candidate(doc) == doc { node.evaluate(doc) } else { node.found.clear() }
                // (For Lucene, a match that begins in this one or goes on after it is in it too.)
                if (*at, *wanted) == (Where::Inside, false) { return found.retain(|x| node.found.iter().find(|o| o.0 >= x.0 || o.1 >= x.1).is_none_or(|o| o.0 > x.1)) }
                found.retain(|x| node.found.iter().any(|o| at.is(*x, *o)) == *wanted);
            }
            Sift::Gaps(most) => found.retain(|x| i64::from(x.2) <= i64::from(*most)),
            Sift::Script(by, tried) => found.retain(|(start, end, gaps, _)| {
                if tried.stopped() { return false }
                let whole = |n: &u32| V::Int(*n as i32);
                match by.run(0.0, &[V::thing(Read { class: "org.elasticsearch.index.query.IntervalFilterScript$Interval", all: vec![("start", whole(start)), ("end", whole(end)), ("gaps", V::Int(*gaps))] })]) { Ok(v) => matches!(v, V::Bool(true)), Err(e) => { tried.fail(e); false } }
            }),
        }
    }
}
/// A rule on one segment. `found` holds the current record's intervals, first and last position, in order.
struct Node { what: What, found: Vec<Span> }

impl Node {
    /// The first record from `target` on that has the words needed, in any position.
    fn candidate(&mut self, mut target: DocId) -> DocId {
        match &mut self.what {
            What::Word(None, _) => TERMINATED,
            What::Word(Some(p), _) => if p.doc() < target { p.seek(target) } else { p.doc() },
            What::Repeat(node, _) | What::Only(node, _) => node.candidate(target),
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
        match &self.what { What::Word(p, _) => p.as_ref().map_or(0, |p| p.size_hint()), What::Repeat(n, _) | What::Only(n, _) => n.size(), What::Any(n) => n.iter().map(Node::size).fold(0, u32::saturating_add), What::All { nodes, .. } => nodes.iter().map(Node::size).min().unwrap_or(0) }
    }

    /// Where the match that ends soonest ends, starting at `from` or later. Only for greedy rules.
    fn first(&mut self, doc: DocId, from: u32) -> Option<u32> {
        match &mut self.what {
            What::Word(None, _) | What::Only(..) => None,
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
                self.found.extend(positions.iter().map(|x| (*x, *x, 0, 1)));
            },
            What::Only(node, by) => {
                node.evaluate(doc);
                self.found.extend(&node.found);
                if !self.found.is_empty() { by.sift(doc, &mut self.found) }
                for x in &mut self.found { x.3 = (x.1 + 1 - x.0) as i32 }
            }
            What::Any(nodes) => {
                for n in nodes { if n.candidate(doc) == doc { n.evaluate(doc); self.found.extend(n.found.iter().map(|x| (x.0, x.1, x.2, (x.1 + 1 - x.0) as i32))) } }
                keep_minimal(&mut self.found);
            }
            What::Repeat(node, n) => {
                node.evaluate(doc);
                // (Lucene has the first and the last position the wrong way around here, which is right for single words only.)
                self.found.extend(node.found.windows(*n).map(|w| { let (start, end, wide) = (w[0].0, w[*n - 1].1, w.iter().map(|x| x.0 as i32 - x.1 as i32 + 1).sum::<i32>()); (start, end, (end + 1 - start) as i32 - wide, wide) }));
            }
            What::All { nodes, ordered, close, longest } => {
                for n in nodes.iter_mut() { n.evaluate(doc); if n.found.is_empty() { return } }
                let lists: Vec<&[Span]> = nodes.iter().map(|n| n.found.as_slice()).collect();
                let found = |at: &[usize], span: Span| if !*close || (1..at.len()).all(|i| lists[i][at[i]].0 == lists[i - 1][at[i - 1]].1 + 1) { self.found.push(if *close { (span.0, span.1, 0, span.3) } else { span }) };
                if *ordered { in_order(&lists, found) } else { near(&lists, found) }
                keep_minimal(&mut self.found);
                if let Some(longest) = longest { self.found.retain(|(start, end, ..)| end - start < *longest) }
            }
        }
    }
}

/// The same for rules that go together: every combination of their ways to match.
fn apart(rules: &[Rule]) -> Result<Vec<Vec<Rule>>, &'static str> {
    let mut out: Vec<Vec<Rule>> = vec![vec![]];
    for r in rules { let ways = r.apart()?; out = out.into_iter().flat_map(|o| ways.iter().map(move |w| [o.clone(), vec![w.clone()]].concat())).collect() }
    if out.len() > 1000 { return Err("so many combinations of [any_of] in [intervals]") }
    Ok(out)
}

/// Drop repeats and intervals that contain another.
fn keep_minimal(found: &mut Vec<Span>) {
    if found.len() < 2 { return }
    // Of two in the same place, the later one counts.
    found.sort_by_key(|(start, end, ..)| (*start, std::cmp::Reverse(*end)));
    let mut kept: Vec<Span> = Vec::with_capacity(found.len());
    for x in found.iter() {
        while kept.last().is_some_and(|k| k.1 >= x.1) { kept.pop(); }
        kept.push(*x);
    }
    *found = kept;
}

/// A match made of one of each of these.
fn span(lists: &[&[Span]], at: &[usize], start: u32, end: u32) -> Span { let used: i32 = lists.iter().zip(at).map(|(l, i)| l[*i].3).sum(); (start, end, (end + 1 - start) as i32 - used, (end + 1 - start) as i32) }

/// From each start, the nearest way to have every part after the one before.
fn in_order(lists: &[&[Span]], mut found: impl FnMut(&[usize], Span)) {
    let mut at = vec![0; lists.len()];
    for (n, (start, first_end, ..)) in lists[0].iter().enumerate() {
        at[0] = n;
        let mut end = *first_end;
        for (list, i) in lists.iter().zip(&mut at).skip(1) {
            while list.get(*i).is_some_and(|x| x.0 <= end) { *i += 1 }
            let Some(x) = list.get(*i) else { return };
            end = x.1;
        }
        found(&at, span(lists, &at, *start, end));
    }
}

/// The smallest stretches that have every part, in any order. Which of several matches in the same place moves on first can
/// make a difference to the gaps, so this keeps them in a heap in the way that Lucene does.
fn near(lists: &[&[Span]], mut found: impl FnMut(&[usize], Span)) {
    let mut at = vec![0; lists.len()];
    let (mut heap, mut end) = (Vec::with_capacity(lists.len()), 0);
    let less = |at: &[usize], a: usize, b: usize| { let (a, b) = (lists[a][at[a]], lists[b][at[b]]); a.0 < b.0 || a.0 == b.0 && a.1 >= b.1 };
    let add = |heap: &mut Vec<usize>, at: &[usize], x: usize| {
        heap.push(x);
        let mut i = heap.len() - 1;
        while i > 0 && less(at, x, heap[(i - 1) / 2]) { heap.swap(i, (i - 1) / 2); i = (i - 1) / 2 }
    };
    for (i, list) in lists.iter().enumerate() { add(&mut heap, &at, i); end = end.max(list[0].1) }
    loop {
        let first = heap[0];
        found(&at, span(lists, &at, lists[first][at[first]].0, end));
        heap.swap_remove(0);
        let mut i = 0;
        loop {
            let mut next = 2 * i + 1;
            if next + 1 < heap.len() && less(&at, heap[next + 1], heap[next]) { next += 1 }
            if next >= heap.len() || !less(&at, heap[next], heap[i]) { break }
            heap.swap(i, next);
            i = next;
        }
        at[first] += 1;
        let Some(x) = lists[first].get(at[first]) else { return };
        end = end.max(x.1);
        add(&mut heap, &at, first);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(ordered: bool, lists: &[&[u32]]) -> Vec<(u32, u32)> {
        let lists: Vec<Vec<Span>> = lists.iter().map(|l| l.iter().map(|x| (*x, *x, 0, 1)).collect()).collect();
        let mut out = vec![];
        let lists: Vec<&[Span]> = lists.iter().map(Vec::as_slice).collect();
        if ordered { in_order(&lists, |_, x| out.push(x)) } else { near(&lists, |_, x| out.push(x)) }
        keep_minimal(&mut out);
        out.into_iter().map(|(start, end, ..)| (start, end)).collect()
    }
    #[test]
    fn order_matters_only_in_order() {
        assert_eq!(run(true, &[&[0, 2], &[3]]), [(2, 3)]);
        assert_eq!(run(true, &[&[3], &[0, 2]]), []);
        assert_eq!(run(true, &[&[0, 1], &[0, 1]]), [(0, 1)]); // the same layer can't fill two places
        assert_eq!(run(false, &[&[3], &[0, 2, 9]]), [(2, 3), (3, 9)]);
    }
}
