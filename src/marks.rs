//! What a query looks for in the text of a record, kept while the query is built, so that `highlight` can show it.
use crate::error::Res;
use crate::query::{Ctx, Q};
use std::ops::Bound;
use std::sync::Arc;
use tantivy::query::Query;

#[derive(Clone, Debug)]
pub enum Mark {
    /// Something in one field, by its full name.
    In(String, Find),
    /// These only count in records that match this query, such as a [bool] with several conditions.
    If(Arc<dyn Query>, Vec<Mark>),
}
#[derive(Clone, Debug)]
pub enum Find {
    Words(Vec<String>),
    /// Words that match a regular expression.
    Like(String),
    Between(Bound<String>, Bound<String>),
    /// The words that may be at each position.
    Phrase(Vec<(usize, Vec<String>)>, u32),
    Rule(crate::intervals::Rule),
}

impl Ctx<'_> {
    pub fn marking(&self) -> bool { self.marks.borrow().is_some() }
    pub fn mark(&self, field: &str, find: impl FnOnce() -> Find) { if let Some(m) = self.marks.borrow_mut().as_mut() { m.push(Mark::In(field.into(), find())) } }
    pub fn mark_count(&self) -> usize { self.marks.borrow().as_ref().map_or(0, Vec::len) }
    /// Everything marked since then only counts in records that match this query.
    pub fn marks_if(&self, since: usize, q: Q) {
        if let Some(m) = self.marks.borrow_mut().as_mut() && m.len() > since { let inner = m.split_off(since); m.push(Mark::If(q.into(), inner)) }
    }
    /// Build something that isn't to be shown, such as what must not match.
    pub fn unmarked<T>(&self, build: impl FnOnce() -> Res<T>) -> Res<T> {
        let before = self.marks.take();
        let out = build();
        self.marks.replace(before);
        out
    }
}
