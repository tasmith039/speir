//! Synonym sets: rules kept by name, that search analyzers use and that can change while an index is in use. They belong
//! to the whole server, like Elasticsearch's, so there's one of these.
use super::synonyms::split;
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, RwLock};

/// Rules by their ids, which is also the order they apply in.
pub type Set = BTreeMap<String, String>;
pub type Sets = BTreeMap<String, Arc<Set>>;
static SETS: LazyLock<RwLock<Sets>> = LazyLock::new(Default::default);

pub fn all() -> Sets { SETS.read().unwrap_or_else(|e| e.into_inner()).clone() }
pub fn replace(sets: Sets) { *SETS.write().unwrap_or_else(|e| e.into_inner()) = sets }
/// The rules of a set. One that isn't there has none.
pub fn rules(name: &str) -> Vec<String> { all().get(name).into_iter().flat_map(|s| s.values().cloned()).collect() }

/// What's wrong with a rule, in Elasticsearch's words.
pub fn wrong(rule: &str) -> Option<String> {
    if rule.is_empty() { return Some("[synonyms] field can't be empty".into()) }
    let mut sides = split(rule, "=>");
    if sides.len() > 2 { return Some(format!("More than one explicit mapping specified in the same synonyms rule: [{rule}]")) }
    if sides.len() < 2 { sides = vec![rule.into()] }
    let blank = |word: &String| word.chars().all(|c| c <= ' ');
    sides.iter().any(|s| split(s, ",").iter().any(blank)).then(|| format!("Incorrect syntax for [synonyms]: [{rule}]"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn rules() {
        for good in ["a", "a, b", "a => b", "a => b =>", "=> =>", "=>", " =>", "=>  ", "a =>=> b", "a =>\u{3000}", ",", "# comment", "a =>, b", "a,=> b", "a\\, ,b", "a \\=> b => c", "a, \\", "a, b\nc, d"] { assert_eq!(super::wrong(good), None, "{good:?}") }
        for bad in [" ", "\t", " ,", "a, , b", "a, => b", "a => ,", " => b", "=> => a", "a =>\n", "a, , b =>", " ,=>", "a =>\u{1}", "#  => "] { assert!(super::wrong(bad).is_some_and(|w| w.starts_with("Incorrect syntax")), "{bad:?}") }
        for more in ["a => b => c", "a => => b", "a =>=> => b"] { assert!(super::wrong(more).is_some_and(|w| w.starts_with("More than one")), "{more:?}") }
    }
}
