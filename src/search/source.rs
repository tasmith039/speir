//! `_source`: which parts of a record to show.
use super::*;
use crate::vectors::each_vector;

/// Which fields to return with each hit, and which not.
#[derive(Clone, Default)]
pub struct SourceFilter {
    pub off: bool,
    include: Vec<String>,
    exclude: Vec<String>,
    /// Whether to show vectors, if the request says so.
    pub vectors: Option<bool>,
    /// Whether something else has read the values of the record before.
    ///
    /// Elasticsearch has two ways to do this, and they don't agree on everything. When it goes through the text of a
    /// record, `*` stands for a part of one name (and `**` for any number of names), and what has nothing left goes too.
    /// When the values have been read, or there's a `*` in what's excluded, `*` stands for anything and an object or a list
    /// stays when it was asked for, even without anything in it, unless it's in a list.
    pub read: bool,
}
/// What's left of patterns after some names: the names that are still to come in each.
type Left<'p> = Vec<&'p [&'p str]>;

impl SourceFilter {
    /// What a request asks for, with what [stored_fields] says about it.
    pub fn of(o: &Map<String, Value>, fetch: &Fetch, m: &Mapping) -> Res<Self> {
        let f = Self::parse(o.get("_source"))?;
        Ok(SourceFilter { off: if fetch.wants_source() { false } else { f.off || o.get("_source").is_none() && fetch.hides_source() }, read: fetch.has_fields(m), ..f })
    }
    /// For the objects of a nested field, which are taken from the values of the record.
    pub fn of_objects(o: &Map<String, Value>, fetch: &Fetch, m: &Mapping) -> Res<Self> { Ok(SourceFilter { read: true, ..Self::of(o, fetch, m)? }) }
    pub fn parse(v: Option<&Value>) -> Res<Self> {
        let strings = |v: &Value| -> Res<Vec<String>> { match v { Value::String(s) => Ok(s.split(',').map(str::to_string).collect()), Value::Array(a) => a.iter().map(|x| x.as_str().map(str::to_string).ok_or_else(|| EsError::parse("[_source] entries must be strings"))).collect(), Value::Null => Ok(vec![]), _ => Err(EsError::parse("malformed [_source]")) } };
        let mut f = SourceFilter::default();
        match v {
            None | Some(Value::Null) | Some(Value::Bool(true)) => {}
            Some(Value::Bool(false)) => f.off = true,
            Some(Value::Object(o)) => for (k, v) in o { match k.as_str() {
                "includes" | "include" => f.include = strings(v)?,
                "excludes" | "exclude" => f.exclude = strings(v)?,
                "exclude_vectors" => f.vectors = Some(match v { Value::Bool(b) => !b, Value::String(s) if s == "true" => false, Value::String(s) if s == "false" => true, Value::String(s) => return Err(EsError::bad(format!("Failed to parse value [{s}] as only [true] or [false] are allowed."))), v => return Err(EsError::parse(format!("Unknown key for a {} in [exclude_vectors].", crate::error::token(v)))) }),
                _ => return Err(EsError::parse(format!("unknown key [{k}] in [_source]"))),
            } },
            Some(v) => f.include = strings(v)?,
        }
        Ok(f)
    }

    /// Whether vectors are left out: they are long, so they're only there for those who ask for them.
    pub fn hides(&self, m: &Mapping) -> bool { self.include.is_empty() && self.vectors.map_or(m.hides_vectors(), |show| !show) && m.vectors().next().is_some() }
    /// What to show of a record. An object with nothing but vectors in it stays, as an empty one, unless `fetched` is true for
    /// one of those: then they go like anything else that's excluded.
    pub fn show(&self, mut source: Value, m: &Mapping, fetched: &dyn Fn(&FieldDef) -> bool) -> Option<Value> {
        // One is there as a whole, or not at all: for those who name it, or something that it's in.
        if !self.off && !self.include.is_empty() && m.hides_vectors() { each_vector(m, &mut source, "", &mut |d, v| { let p = &d.path; p.match_indices('.').map(|(i, _)| i).chain([p.len()]).any(|end| self.include.iter().any(|x| glob(x, &p[..end]))).then(|| v.clone()) }) }
        if self.off || !self.hides(m) { return self.apply(source) }
        let mut f = self.clone();
        each_vector(m, &mut source, "", &mut |d, v| (!m.hides_vectors() || fetched(d)).then(|| { f.exclude.push(d.path.clone()); v.clone() }));
        f.apply(source)
    }
    pub fn apply(&self, source: Value) -> Option<Value> {
        if self.off { return None }
        if self.include.is_empty() && self.exclude.is_empty() { return Some(source) }
        if self.read || self.exclude.iter().any(|x| x.contains('*')) { return Some(match source { Value::Object(o) => Value::Object(self.object(o, "", self.include.is_empty())), v => v }) }
        let names = |list: &'_ [String]| list.iter().map(|p| p.split('.').map(str::to_string).collect::<Vec<_>>()).collect::<Vec<_>>();
        let (include, exclude) = (names(&self.include), names(&self.exclude));
        let (include, exclude): (Vec<Vec<&str>>, Vec<Vec<&str>>) = (include.iter().map(|p| p.iter().map(String::as_str).collect()).collect(), exclude.iter().map(|p| p.iter().map(String::as_str).collect()).collect());
        Some(in_text(source, (!include.is_empty()).then(|| include.iter().map(Vec::as_slice).collect()), exclude.iter().map(Vec::as_slice).collect()).unwrap_or_else(|| json!({})))
    }

    /// `asked`: whether the object itself was, and so all that's in it.
    fn object(&self, o: Map<String, Value>, path: &str, asked: bool) -> Map<String, Value> {
        o.into_iter().filter_map(|(k, v)| {
            let p = if path.is_empty() { k.clone() } else { format!("{path}.{k}") };
            // A name with dots in it is also what it would be without the last of them.
            let has = |list: &[String]| p.match_indices('.').map(|(i, _)| i).filter(|i| *i > path.len()).chain([p.len()]).any(|end| list.iter().any(|x| glob(x, &p[..end])));
            if has(&self.exclude) { return None }
            let asked = asked || has(&self.include);
            let inside = format!("{p}.");
            if asked && !self.exclude.iter().any(|x| match x.split_once('*') { None => x.starts_with(&inside), Some((head, _)) => head.starts_with(&inside) || inside.starts_with(head) }) { return Some((k, v)) }
            let left = match v {
                Value::Object(o) => { let o = self.object(o, &p, asked); (asked || !o.is_empty()).then_some(Value::Object(o)) }
                Value::Array(a) => { let a = self.list(a, &p, asked); (asked || !a.is_empty()).then_some(Value::Array(a)) }
                v => asked.then_some(v),
            };
            Some((k, left?))
        }).collect()
    }
    fn list(&self, a: Vec<Value>, path: &str, asked: bool) -> Vec<Value> {
        a.into_iter().filter_map(|v| match v {
            Value::Object(o) => Some(self.object(o, path, asked)).filter(|o| !o.is_empty()).map(Value::Object),
            Value::Array(a) => Some(self.list(a, path, asked)).filter(|a| !a.is_empty()).map(Value::Array),
            v => asked.then_some(v),
        }).collect()
    }
}

/// `include`: what's still to be found, or `None` when all of this was asked for.
fn in_text(v: Value, include: Option<Left>, exclude: Left) -> Option<Value> {
    if include.is_none() && exclude.is_empty() { return Some(v) }
    match v {
        Value::Object(o) => {
            let was_empty = o.is_empty();
            let out: Map<String, Value> = o.into_iter().filter_map(|(k, v)| {
                let exclude = after(&exclude, &k)?;
                let include = include.as_ref().and_then(|i| after(i, &k));
                Some((k, in_text(v, include, exclude)?))
            }).collect();
            (!out.is_empty() || was_empty && include.is_none()).then_some(Value::Object(out))
        }
        Value::Array(a) => {
            let was_empty = a.is_empty();
            let out: Vec<Value> = a.into_iter().filter_map(|v| in_text(v, include.clone(), exclude.clone())).collect();
            (!out.is_empty() || was_empty && include.is_none()).then_some(Value::Array(out))
        }
        v => include.is_none().then_some(v),
    }
}
/// What's left of patterns in something by this name. `None` when one of them ends here, so that it's all of what's in it.
fn after<'p>(patterns: &[&'p [&'p str]], name: &str) -> Option<Left<'p>> {
    let mut left = patterns.to_vec();
    // Dots at either end are a part of the name.
    let names: Vec<&str> = if name.trim_matches('.').len() < name.len() { vec![name] } else { name.split('.').collect() };
    for name in names {
        let mut next = vec![];
        for mut p in left {
            while p.first() == Some(&"**") { next.push(p); p = &p[1..]; }
            match p { [] => return None, [first, rest @ ..] => if glob(first, name) { if rest.is_empty() { return None } next.push(rest) } }
        }
        left = next;
    }
    Some(left)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn what_is_left_of_a_record() {
        let doc = json!({"a": 1, "b": {"c": 2, "d": 3}, "l": [{"x": 1}], "m": [{"x": 1}, {"x": 1, "y": 2}, {}], "n": [[{"x": 1}], []], "e": {}, "q": {"x": {"y": 1}}, "d.x": 1, "d.y": 2, "r": [1, {"x": 1}]});
        let of = |read: bool, v: Value| SourceFilter { read, ..SourceFilter::parse(Some(&v)).unwrap() }.apply(doc.clone()).unwrap_or(Value::Null);
        for (v, text, read) in [
            (json!(["a", "b.c"]), json!({"a": 1, "b": {"c": 2}}), json!({"a": 1, "b": {"c": 2}})),
            (json!(["*.y"]), json!({"m": [{"y": 2}], "d.y": 2}), json!({"m": [{"y": 2}], "q": {"x": {"y": 1}}, "d.y": 2})),
            (json!(["**.y"]), json!({"m": [{"y": 2}], "q": {"x": {"y": 1}}, "d.y": 2}), json!({"m": [{"y": 2}], "q": {"x": {"y": 1}}, "d.y": 2})),
            (json!("d"), json!({"d.x": 1, "d.y": 2}), json!({"d.x": 1, "d.y": 2})),
            (json!(["m", "e", "r.x", "nope"]), json!({"m": [{"x": 1}, {"x": 1, "y": 2}, {}], "e": {}, "r": [{"x": 1}]}), json!({"m": [{"x": 1}, {"x": 1, "y": 2}, {}], "e": {}, "r": [{"x": 1}]})),
            (json!({"includes": ["m", "l", "n", "q", "e"], "excludes": ["m.x", "l.x", "n.x", "q.x", "e.x"]}), json!({"m": [{"y": 2}, {}], "n": [[]], "e": {}}), json!({"m": [{"y": 2}], "l": [], "n": [], "q": {}, "e": {}})),
            (json!({"includes": ["m", "l", "q"], "excludes": ["*.x"]}), json!({"m": [{"y": 2}], "l": [], "q": {}}), json!({"m": [{"y": 2}], "l": [], "q": {}})),
            (json!(false), Value::Null, Value::Null),
        ] {
            assert_eq!(of(false, v.clone()), text, "{v}");
            assert_eq!(of(true, v.clone()), read, "{v}, read before");
        }
    }
}
