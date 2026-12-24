//! `filter_path`: leave out the parts of an answer that weren't asked for.
use crate::search::glob;
use serde_json::Value;

pub struct FilterPath { keep: Vec<Vec<String>>, drop: Vec<Vec<String>> }
/// How far each of some paths has been followed: which path, and its next part.
type At = Vec<(usize, usize)>;

/// Follow paths to a name. The first value is whether one of them ends there. `**` is any number of names.
fn step(paths: &[Vec<String>], at: &At, name: &str) -> (bool, At) {
    let (mut ends, mut next) = (false, vec![]);
    for (p, i) in at {
        let path = &paths[*p];
        let mut i = *i;
        while path.get(i).is_some_and(|s| s == "**") {
            if i + 1 == path.len() { return (true, vec![]) }
            next.push((*p, i));
            i += 1;
        }
        if glob(&path[i], name) { if i + 1 == path.len() { ends = true } else { next.push((*p, i + 1)) } }
    }
    (ends, next)
}

impl FilterPath {
    pub fn parse(s: &str) -> Option<Self> {
        let (mut keep, mut drop) = (vec![], vec![]);
        for p in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            let (p, to) = match p.strip_prefix('-') { Some(p) => (p, &mut drop), None => (p, &mut keep) };
            to.push(p.replace("\\.", "\0").split('.').map(|part| part.replace('\0', ".")).collect());
        }
        (!keep.is_empty() || !drop.is_empty()).then_some(FilterPath { keep, drop })
    }
    pub fn apply(&self, v: Value) -> Value {
        let start = |paths: &[Vec<String>]| (0..paths.len()).map(|p| (p, 0)).collect();
        self.walk(v, self.keep.is_empty(), &start(&self.keep), &start(&self.drop)).unwrap_or_else(|| serde_json::json!({}))
    }
    fn walk(&self, v: Value, all: bool, keep: &At, drop: &At) -> Option<Value> {
        match v {
            Value::Object(o) => {
                let out: serde_json::Map<String, Value> = o.into_iter().filter_map(|(k, v)| {
                    let (gone, drop) = step(&self.drop, drop, &k);
                    if gone { return None }
                    let (all, keep) = if all { (true, vec![]) } else { step(&self.keep, keep, &k) };
                    if !all && keep.is_empty() { return None }
                    Some((k, self.walk(v, all, &keep, &drop)?))
                }).collect();
                (all || !out.is_empty()).then_some(Value::Object(out))
            }
            Value::Array(a) => { let out: Vec<Value> = a.into_iter().filter_map(|v| self.walk(v, all, keep, drop)).collect(); (all || !out.is_empty()).then_some(Value::Array(out)) }
            leaf => all.then_some(leaf),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    /// Each checked against Elasticsearch.
    #[test]
    fn as_elasticsearch_does() {
        let hit = |id: &str, source: Value| json!({"_id": id, "_source": source});
        let doc = json!({"took": 1, "hits": {"total": {"value": 2}, "hits": [hit("1", json!({"n": 1, "o": {"x": 1, "y": {"z": 1}}})), hit("2", json!({"n": 2}))]}});
        let f = |p: &str| FilterPath::parse(p).unwrap().apply(doc.clone());
        assert_eq!(f("hits.hits._id,took"), json!({"took": 1, "hits": {"hits": [{"_id": "1"}, {"_id": "2"}]}}));
        assert_eq!(f("**.x"), json!({"hits": {"hits": [{"_source": {"o": {"x": 1}}}]}}));
        assert_eq!(f("hits.**.z"), json!({"hits": {"hits": [{"_source": {"o": {"y": {"z": 1}}}}]}}));
        assert_eq!(f("hits.hits,-hits.hits._source"), json!({"hits": {"hits": [{"_id": "1"}, {"_id": "2"}]}}));
        assert_eq!(f("-hits.hits._source,-t*"), json!({"hits": {"total": {"value": 2}, "hits": [{"_id": "1"}, {"_id": "2"}]}}));
        assert_eq!(f("h*.t*.value"), json!({"hits": {"total": {"value": 2}}}));
        for nothing in ["nope", "hits.hits,-hits.hits", "hits.hits.0._id", "hits.*.n*"] { assert_eq!(f(nothing), json!({}), "{nothing}") }
        assert_eq!((f("*") == doc, f("**") == doc, FilterPath::parse("").is_none()), (true, true, true));
        assert_eq!(FilterPath::parse("hits.hits").unwrap().apply(json!({"hits": {"hits": []}})), json!({"hits": {"hits": []}}));
    }
}
