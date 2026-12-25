//! Synonym sets: rules kept by name, that search analyzers use and that can change while an index is in use. They belong
//! to the whole server, like Elasticsearch's, so there's one of these.
use std::collections::BTreeMap;
use std::sync::{LazyLock, RwLock};

/// A rule and its id.
pub type Rule = (String, String);
static SETS: LazyLock<RwLock<BTreeMap<String, Vec<Rule>>>> = LazyLock::new(Default::default);

/// The rules of a set. One that isn't there has none.
pub fn rules(name: &str) -> Vec<String> { SETS.read().unwrap_or_else(|e| e.into_inner()).get(name).into_iter().flatten().map(|r| r.1.clone()).collect() }
