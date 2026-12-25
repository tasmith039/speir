//! Synonym sets: rules kept by name, that search analyzers use and that can change while an index is in use. They belong
//! to the whole server, like Elasticsearch's, so there's one of these.
use super::synonyms::split;
use crate::error::{EsError, Res};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, LazyLock, RwLock};

/// Rules by their ids, which is also the order they apply in.
pub type Set = BTreeMap<String, String>;
pub type Sets = BTreeMap<String, Arc<Set>>;
static SETS: LazyLock<RwLock<Sets>> = LazyLock::new(Default::default);

pub fn all() -> Sets { SETS.read().unwrap_or_else(|e| e.into_inner()).clone() }
pub fn replace(sets: Sets) { *SETS.write().unwrap_or_else(|e| e.into_inner()) = sets }
/// The rules of these sets, in the order of their ids. A set that isn't there has none, unless it's `needed`.
pub fn rules(names: &[String], needed: bool) -> Res<Vec<String>> {
    let sets = all();
    let missing: Vec<&str> = names.iter().map(String::as_str).filter(|n| needed && !sets.contains_key(*n)).collect();
    if !missing.is_empty() { return Err(EsError::new(404, "resource_not_found_exception", format!("synonyms sets [{}] not found", missing.join(", ")))) }
    let names: BTreeSet<&String> = names.iter().collect();
    let mut rules: Vec<(&String, &String)> = names.into_iter().filter_map(|n| sets.get(n)).flat_map(|s| s.iter()).collect();
    rules.sort_by_key(|(id, _)| *id);
    Ok(rules.into_iter().map(|(_, rule)| rule.clone()).collect())
}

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
