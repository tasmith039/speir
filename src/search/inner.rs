//! `inner_hits` of a `nested` query: which objects of a record made it match.
use super::*;
use crate::nested::Up;
use crate::vectors::each_vector;

/// How many objects can be asked for, together with those that are skipped.

pub struct Inner { pub name: String, path: String, test: Test, pub names: Vec<Condition>, count: Option<String>, from: usize, size: usize, sort: Vec<SortField>, track_scores: bool, show: Show, /** Those of the objects in each of these, with the columns that lead from them to it. */ within: Vec<(Inner, Vec<String>)> }

impl Inner {
    /// `test` says which objects match, and `names` are the parts of it that have a [_name].
    pub fn parse(o: &Map<String, Value>, path: &str, test: Test, names: Vec<Condition>, ctx: &Ctx, highlight: Option<Highlight>) -> Res<Self> {
        let m = ctx.mapping;
        const KEYS: [&str; 10] = ["name", "ignore_unmapped", "from", "size", "track_scores", "sort", "_source", "version", "seq_no_primary_term", "highlight"];
        if let Some(k) = o.keys().find(|k| !KEYS.contains(&k.as_str()) && !Fetch::KEYS.contains(&k.as_str())) { return Err(EsError::parse(format!("Speir doesn't support [{k}] in the [inner_hits] of [nested]"))) }
        let number = |k: &str, d: usize| o.get(k).map_or(Ok(d), |v| v.as_u64().or_else(|| v.as_str()?.parse().ok()).map(|n| n as usize).ok_or_else(|| EsError::parse(format!("[inner_hits] failed to parse field [{k}]"))));
        let yes = |k: &str| o.get(k).map_or(Ok(false), |v| v.as_bool().ok_or_else(|| EsError::parse(format!("[inner_hits] {k} must be true or false"))));
        let name = o.get("name").map_or(Some(path), Value::as_str).ok_or_else(|| EsError::parse("[inner_hits] name must be text"))?.to_string();
        let (from, size) = (number("from", 0)?, number("size", 3)?);
        let most = m.limit("max_inner_result_window");
        if from.saturating_add(size) > most { return Err(EsError::bad(format!("Inner result window is too large, the inner hit definition's [{name}]'s from + size must be less than or equal to: [{most}] but was [{}]. This limit can be set by changing the [index.max_inner_result_window] index level setting.", from.saturating_add(size)))) }
        if yes("seq_no_primary_term")? { return Err(EsError::bad("nested documents are not assigned sequence numbers")) }
        yes("ignore_unmapped")?;
        if o.get("sort").is_some_and(Value::is_string) { return Err(EsError::parse("[inner_hits] sort must be a list or an object")) }
        let fetch = Fetch::parse(o)?;
        fetch.check(m, Some(path))?;
        let mut source = SourceFilter::of_objects(o, &fetch, m)?;
        source.off |= fetch.nothing();
        let (sort, track_scores) = (parse_sort(o.get("sort"), ctx, Some(path))?, yes("track_scores")?);
        // Without either, it gives some queries a best score of 0.
        if track_scores && !sort.is_empty() && !sort.iter().any(|s| matches!(s.by, By::Score)) { return Err(EsError::unsupported("[track_scores] in [inner_hits] that aren't sorted by score")) }
        Ok(Inner { name, path: path.into(), test, names, count: m.count_slot(path).map(str::to_string), from, size, sort, track_scores, show: Show { source, fetch, version: yes("version")?, seq: false, highlight }, within: vec![] })
    }
    /// With the [inner_hits] of queries inside this one.
    pub fn with(self, mut within: Vec<Inner>, m: &Mapping) -> Self {
        crate::score::java_order(&mut within, 16, |i| &i.name);
        Inner { within: within.into_iter().map(|i| { let up = m.way_up(&i.path, &self.path); (i, up) }).collect(), ..self }
    }

    /// The best objects of a record, or of one of its objects.
    pub(super) fn hits(&self, index: &Arc<Index>, m: &Arc<Mapping>, searcher: &Searcher, at: DocAddress, names: &Names, of: Option<(&[String], i64)>) -> Res<Value> {
        let reader = searcher.segment_reader(at.segment_ord);
        let mut hits: Vec<Hit> = vec![];
        let objects = Objects::open(&self.test, self.count.as_deref(), reader)?;
        let only = match of { None => None, Some((up, object)) => Some(Up::open(up, reader)?.map_or(0..0, |up| up.within(at.doc_id, object))) };
        for (object, score) in objects.of(at.doc_id).filter(|(o, _)| only.as_ref().is_none_or(|r| r.contains(o))) { hits.push(Hit::new(vec![], at, score, object as u64, None)) }
        objects.check()?;
        let total = hits.len();
        let by_score = self.sort.is_empty();
        let mut max = Value::Null;
        if self.size > 0 && total > 0 {
            if by_score || self.track_scores { max = single(hits.iter().map(|h| h.score).fold(0.0, f32::max)) }
            ObjectKeys::open(&self.sort, reader)?.add(at.doc_id, &mut hits)?;
            hits.sort_by(|a, b| compare(a, b, &self.sort));
        }
        let hits: Vec<Hit> = hits.into_iter().skip(self.from).take(self.size).collect();
        let mut out = if hits.is_empty() { vec![] } else { show_objects(index, m, searcher, at, &self.path, &hits.iter().map(|h| h.seq).collect::<Vec<_>>(), &self.show)? };
        for (h, hit) in hits.iter().zip(&mut out) {
            if by_score { hit["_score"] = single(h.score) } else { hit["sort"] = h.keys.iter().zip(&self.sort).map(|(k, s)| sort_json(k, s)).collect() }
            names.of_object(reader, at.doc_id, &self.path, h.seq as i64)?.show(hit);
            for (i, up) in &self.within { hit["inner_hits"][&i.name] = i.hits(index, m, searcher, at, &Names::new(vec![], vec![], false), Some((up, h.seq as i64)))? }
        }
        Ok(json!({"hits": {"total": {"value": total, "relation": "eq"}, "max_score": max, "hits": out}}))
    }
}

/// Everything about some of a record's objects, given their numbers, but for how well they match.
pub(super) fn show_objects(index: &Arc<Index>, m: &Arc<Mapping>, searcher: &Searcher, at: DocAddress, path: &str, numbers: &[u64], show: &Show) -> Res<Vec<Value>> {
    let reader = searcher.segment_reader(at.segment_ord);
    let (own, source) = index.source(m, searcher, at, &|f| show.fetch.shows(m, f))?;
    let own_source = (!m.keeps_all()).then(|| m.kept(&source).unwrap_or(json!({})));
    let (mut objects, mut kept) = (vec![], vec![]);
    objects_at(&source, path, &mut objects);
    if let Some(s) = &own_source { objects_at(s, path, &mut kept) }
    let mut scripts = Working::new(&show.fetch.scripts, index, m, searcher, Some(path));
    // Each object is numbered among those in the one around it.
    let ways = m.nested_paths().into_iter().filter(|p| path.strip_prefix(p.as_str()).is_some_and(|r| r.is_empty() || r.starts_with('.'))).map(|p| Ok((Up::open(&m.way_up(path, &p), reader)?, m.around(&p).map_or(0, |a| a.len() + 1), match m.around_slot(&p) { Some(s) => Up::open(&[s.to_string()], reader)?, None => None }, p))).collect::<Res<Vec<_>>>()?;
    let place = |n: i64| -> Res<Value> {
        let mut out = Value::Null;
        for (up, from, around, p) in ways.iter().rev() {
            let object = up.as_ref().and_then(|u| u.of(at.doc_id, n)).unwrap_or(n);
            let first = around.as_ref().and_then(|a| Some(a.within(at.doc_id, a.of(at.doc_id, object)?).start)).unwrap_or(0);
            let mut one = json!({"field": &p[*from..], "offset": object - first});
            if !out.is_null() { one["_nested"] = out }
            out = one;
        }
        Ok(out)
    };
    let number = |name: &str| -> Res<u64> { Ok(reader.fast_fields().u64(name)?.first(at.doc_id).unwrap_or(0)) };
    let (version, seq) = (number(mapping::VERSION)?, number(mapping::SEQ)?);
    let places = vec![at; numbers.len()];
    let found = show.highlight.as_ref().map(|h| h.on_objects(searcher, &places, numbers, m.count_slot(path))).transpose()?;
    let made = Making::new(index, m, searcher);
    numbers.iter().enumerate().map(|(i, n)| {
        let whole = alone(path, objects.get(*n as usize));
        // (An object that has nothing left is gone, and then the others aren't in its place.)
        let alone = if own_source.is_none() { whole.clone() } else if kept.len() == objects.len() { alone(path, kept.get(*n as usize)) } else if kept.is_empty() { json!({}) } else { return Err(EsError::unsupported(format!("[inner_hits] of [{path}] when [_source] leaves out all that's in some of its objects"))) };
        let mut hit = json!({"_index": index.name, "_id": own, "_nested": place(*n as i64)?, "_score": null});
        if show.version { hit["_version"] = json!(version) }
        show.fetch.add(m, &About { index: &index.name, id: &own, version, seq, routing: None, ignored: &[], made: None }, &whole, &alone, Some(path), &mut hit)?;
        scripts.add(at, *n as i64, &mut hit)?;
        if let Some(f) = &found && let Some(h) = f.of(i, m, &index.name, &whole, &alone, &made)? { hit["highlight"] = h }
        // Whatever the request says, only an index that keeps them in its records shows vectors here.
        let mut alone = alone;
        if m.hides_vectors() { each_vector(m, &mut alone, "", &mut |_, _| None) }
        if m.keeps_none() { return Ok(hit) }
        if let Some(s) = show.source.apply(alone) { hit["_source"] = path.split('.').try_fold(&s, |v, part| v.get(part)).cloned().unwrap_or(json!({})) }
        Ok(hit)
    }).collect()
}

/// What the objects in a segment are sorted by.
pub(super) struct ObjectKeys<'s>(Vec<(&'s SortField, Of)>);
/// Values, and which object of the record each is of.
enum Of { Script(Box<Runner>), Score, Place, Numbers(Column<u64>, Column<i64>), Words(Words, Column<i64>), Nothing }
impl<'s> ObjectKeys<'s> {
    pub fn open(sort: &'s [SortField], reader: &SegmentReader) -> Res<Self> {
        let ff = reader.fast_fields();
        Ok(ObjectKeys(sort.iter().map(|s| Ok((s, match &s.by {
            By::Score => Of::Score,
            By::Script(t, _) => Of::Script(Box::new(t.runner(reader))),
            By::Doc => Of::Place,
            By::Within(by, objects) => match (&**by, ff.column_opt::<i64>(objects)?) {
                (By::Number(slot, scale), Some(o)) => keys(reader, slot, *scale)?.map_or(Of::Nothing, |c| Of::Numbers(c, o)),
                (By::Text(f, slot), Some(o)) => Words::open(reader, f, slot)?.map_or(Of::Nothing, |w| Of::Words(w, o)),
                _ => Of::Nothing,
            },
            // The rest are values of the record, which its objects don't have.
            _ => Of::Nothing,
        }))).collect::<Res<_>>()?))
    }
    /// Give each of a record's objects its values to sort by. `seq` is the number of the object.
    pub fn add(&self, doc: DocId, hits: &mut [Hit]) -> Res<()> {
        for (s, of) in &self.0 {
            let missing = || match &s.missing { Miss::First => Key { rank: 0, value: KeyValue::None }, Miss::Last => Key { rank: 2, value: KeyValue::None }, Miss::Number(n) => Key { rank: 1, value: KeyValue::Number(*n) }, Miss::Word(w) => Key { rank: 1, value: KeyValue::Text(w.clone()) } };
            let number = |n: u64| Key { rank: 1, value: KeyValue::Number(n) };
            for h in &mut *hits {
                let own = |all: &mut dyn Iterator<Item = u64>, objects: &Column<i64>| -> Vec<u64> { all.zip(objects.values_for_doc(doc)).filter(|(_, o)| *o as u64 == h.seq).map(|(v, _)| v).collect() };
                let key = match of {
                    Of::Script(r) => match r.on(doc, h.seq as i64, f64::from(h.score), &[])? { V::Double(n) => number(f64_key(n)), V::Str(s) => Key { rank: 1, value: KeyValue::Text(s.to_string()) }, _ => missing() },
                    Of::Score => number(h.score.to_bits() as u64),
                    Of::Place => number(h.seq),
                    Of::Numbers(c, objects) => choose(own(&mut c.values_for_doc(doc), objects), s).map_or_else(missing, number),
                    Of::Words(w, objects) => { let v = own(&mut w.of(doc), objects).into_iter(); match if s.pick == Pick::Max { v.max() } else { v.min() } { Some(v) => Key { rank: 1, value: KeyValue::Text(w.text(v)?) }, None => missing() } }
                    Of::Nothing => missing(),
                };
                h.keys.push(key)
            }
        }
        Ok(())
    }
}

/// A record with only one of the objects it has at a path.
fn alone(path: &str, object: Option<&Value>) -> Value { path.rsplit('.').fold(object.cloned().unwrap_or(json!({})), |v, part| json!({part: v})) }
pub fn object_alone(source: &Value, path: &str, n: usize) -> Value { let mut all = vec![]; objects_at(source, path, &mut all); alone(path, all.get(n)) }

/// The objects of a nested field, in the order they're counted in when the record is written.
fn objects_at(v: &Value, path: &str, out: &mut Vec<Value>) {
    let (part, rest) = path.split_once('.').map_or((path, None), |(p, r)| (p, Some(r)));
    fn each(v: &Value, rest: Option<&str>, out: &mut Vec<Value>) {
        match (v, rest) { (Value::Array(a), _) => for v in a { each(v, rest, out) }, (Value::Object(_), None) => out.push(v.clone()), (_, Some(rest)) => objects_at(v, rest, out), _ => {} }
    }
    for (k, v) in v.as_object().into_iter().flatten() {
        match k.split_once('.') { None if k == part => each(v, rest, out), Some((head, tail)) if head == part => each(&json!({tail: v}), rest, out), _ => {} }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn objects_in_order() {
        let of = |v: Value, path: &str| { let mut out = vec![]; objects_at(&v, path, &mut out); json!(out) };
        assert_eq!(of(json!({"p.k": 1, "p": [{"k": 2}, null, [{"k": 3}]]}), "p"), json!([{"k": 1}, {"k": 2}, {"k": 3}]));
        assert_eq!(of(json!({"o": [{"p": {"k": 1}}, {"p": [{"k": 2}]}], "o.p": {"k": 3}, "x": 1}), "o.p"), json!([{"k": 1}, {"k": 2}, {"k": 3}]));
    }
}
