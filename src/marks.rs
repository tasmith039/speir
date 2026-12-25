//! What a query looks for in the text of a record, kept while the query is built, so that `highlight` can show it.
use crate::asks::Places;
use crate::error::Res;
use crate::mapping::{FieldDef, Type};
use crate::query::{Ctx, Q, is_never};
use std::ops::{Bound, Range};
use std::sync::Arc;
use tantivy::query::{EmptyQuery, Occur, Query};

/// Shaped like the query, as what counts depends on all of it: a word that's found isn't shown when another one that the
/// query has to have isn't there.
#[derive(Clone, Debug)]
pub enum Mark {
    /// Something in one field, by its full name.
    In(String, Find),
    /// Nothing to show: either the record matches it or not.
    Other(Arc<dyn Query>),
    /// That there's anything in a field, or in an object, whose name ends in a dot.
    There(String, Arc<dyn Query>),
    /// Any of these, and what they are together.
    Part(Arc<dyn Query>, Vec<Mark>),
    /// As in [function_score], which Lucene doesn't look into for phrases.
    Under(Arc<dyn Query>, Vec<Mark>),
    /// As in [bool]. When it's a filter, optional parts beside required ones aren't even looked for. `filters` says which of
    /// the parts are.
    Each { q: Arc<dyn Query>, parts: Vec<(Occur, Vec<Mark>)>, min: usize, filter: bool, filters: Range<usize> },
    /// In nested objects. Elasticsearch shows these whether or not they match.
    Nested(Vec<Mark>),
}
#[derive(Clone, Debug)]
pub enum Find {
    Words(Vec<String>),
    /// A word that may be in any of several fields, as [cross_fields] has it.
    Shared(String),
    /// A pattern that's just a word.
    Only(String),
    /// Words that match a regular expression, and the query it's from.
    Like(String, &'static str),
    /// Words within a number of typos.
    Near { word: String, edits: u8, prefix: usize, transpositions: bool },
    Between(Bound<String>, Bound<String>),
    /// The words that will do at each position, and how far apart they may be. With a number, the last is only the start of
    /// one, and stands for that many words at most.
    Phrase(Places, u32, Option<usize>),
    Rule(crate::intervals::Rule),
}

impl Mark {
    /// Without a [bool] around just one thing.
    fn bare(&self) -> &Mark {
        match self {
            Mark::Each { parts, min, .. } if parts.len() == 1 && (parts[0].0 == Occur::Must && *min == 0 || parts[0].0 == Occur::Should && *min < 2) => match parts[0].1.as_slice() { [one] => one.bare(), _ => self },
            Mark::Part(_, inner) => match inner.as_slice() { [one @ Mark::In(..)] => one, _ => self },
            _ => self,
        }
    }
    /// Whether Lucene would see the same query twice.
    pub fn same(&self, other: &Mark) -> bool {
        let all = |a: &[Mark], b: &[Mark]| a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.same(b));
        match (self.bare(), other.bare()) {
            (Mark::In(f, a), Mark::In(g, b)) => f == g && format!("{a:?}") == format!("{b:?}"),
            (Mark::Part(_, a), Mark::Part(_, b)) | (Mark::Nested(a), Mark::Nested(b)) => all(a, b),
            (Mark::Other(a), Mark::Other(b)) => format!("{a:?}") == format!("{b:?}"),
            (Mark::There(a, _), Mark::There(b, _)) => a == b,
            (Mark::Each { parts: a, min: m, .. }, Mark::Each { parts: b, min: n, .. }) => m == n && a.len() == b.len() && a.iter().zip(b).all(|((o, a), (p, b))| o == p && all(a, b)),
            _ => false,
        }
    }
}

impl Ctx<'_> {
    pub fn marking(&self) -> bool { self.marks.borrow().is_some() }
    pub fn mark(&self, f: &FieldDef, find: impl FnOnce() -> Find) {
        if f.key.is_some() || !matches!(f.ty, Type::Text { .. } | Type::Keyword { wildcard: false, .. }) { return }
        self.put(|| vec![Mark::In(f.path.clone(), find())]);
    }
    pub fn put(&self, marks: impl FnOnce() -> Vec<Mark>) { if self.marking() { let new = marks(); if let Some(m) = self.marks.borrow_mut().as_mut() { m.extend(new) } } }
    /// Build something, and take what it marks.
    pub fn taking<T>(&self, build: impl FnOnce() -> Res<T>) -> Res<(T, Vec<Mark>)> {
        if !self.marking() { return Ok((build()?, vec![])) }
        let before = self.marks.replace(Some(vec![]));
        let out = build();
        let mine = self.marks.replace(before).unwrap_or_default();
        Ok((out?, mine))
    }
    /// What was marked for a query, as one thing.
    pub fn together(&self, q: &Q, mut marks: Vec<Mark>) -> Vec<Mark> {
        // What can't be found is as good as not there.
        if !self.marking() || marks.is_empty() && (q.is::<EmptyQuery>() || is_never(q)) { return vec![] }
        match marks.as_slice() { [] => marks.push(Mark::Other(q.box_clone().into())), [m] if !matches!(m, Mark::In(..)) => {} _ => marks = vec![Mark::Part(q.box_clone().into(), marks)] }
        marks
    }
    /// Build a query that's one of several.
    pub fn part(&self, build: impl FnOnce() -> Res<Q>) -> Res<Q> {
        let (q, marks) = self.taking(build)?;
        self.put(|| self.together(&q, marks));
        Ok(q)
    }
    /// Alternatives with a boost of their own aren't taken apart.
    pub fn apart(&self, q: &Q, marks: Vec<Mark>) -> Vec<Mark> { if let [Mark::Each { .. }] = marks.as_slice() { vec![Mark::Part(q.box_clone().into(), marks)] } else { marks } }
    pub fn each(&self, q: &Q, parts: Vec<(Occur, Vec<Mark>)>, min: usize, filters: Range<usize>) {
        self.put(|| vec![Mark::Each { q: q.box_clone().into(), parts, min, filter: self.filter.get(), filters }]);
    }
    /// Build something that isn't to be shown.
    pub fn unmarked<T>(&self, build: impl FnOnce() -> Res<T>) -> Res<T> {
        let before = self.marks.take();
        let out = build();
        self.marks.replace(before);
        out
    }
}
