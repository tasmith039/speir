//! `inner_hits` of a `nested` query: which objects of a record made it match.
use super::*;

/// How many objects can be asked for, together with those that are skipped.
const MOST: usize = 100;

pub struct Inner { pub name: String, path: String, test: Test, pub names: Vec<Condition>, count: Option<String>, from: usize, size: usize, sort: Vec<SortField>, track_scores: bool, version: bool, source: SourceFilter, fetch: Fetch }

impl Inner {
    /// `test` says which objects match, and `names` are the parts of it that have a [_name].
    pub fn parse(o: &Map<String, Value>, path: &str, test: Test, names: Vec<Condition>, index: &str, m: &Mapping) -> Res<Self> {
        const KEYS: [&str; 9] = ["name", "ignore_unmapped", "from", "size", "track_scores", "sort", "_source", "version", "seq_no_primary_term"];
        if let Some(k) = o.keys().find(|k| !KEYS.contains(&k.as_str()) && !Fetch::KEYS.contains(&k.as_str())) { return Err(EsError::parse(format!("Speir doesn't support [{k}] in the [inner_hits] of [nested]"))) }
        let number = |k: &str, d: usize| o.get(k).map_or(Ok(d), |v| v.as_u64().or_else(|| v.as_str()?.parse().ok()).map(|n| n as usize).ok_or_else(|| EsError::parse(format!("[inner_hits] failed to parse field [{k}]"))));
        let yes = |k: &str| o.get(k).map_or(Ok(false), |v| v.as_bool().ok_or_else(|| EsError::parse(format!("[inner_hits] {k} must be true or false"))));
        let name = o.get("name").map_or(Some(path), Value::as_str).ok_or_else(|| EsError::parse("[inner_hits] name must be text"))?.to_string();
        let (from, size) = (number("from", 0)?, number("size", 3)?);
        if from.saturating_add(size) > MOST { return Err(EsError::bad(format!("Inner result window is too large, the inner hit definition's [{name}]'s from + size must be less than or equal to: [{MOST}] but was [{}].", from.saturating_add(size)))) }
        if yes("seq_no_primary_term")? { return Err(EsError::bad("nested documents are not assigned sequence numbers")) }
        yes("ignore_unmapped")?;
        if o.get("sort").is_some_and(Value::is_string) { return Err(EsError::parse("[inner_hits] sort must be a list or an object")) }
        let fetch = Fetch::parse(o)?;
        fetch.check(m, Some(path))?;
        let mut source = SourceFilter::of(o, &fetch)?;
        source.off |= fetch.nothing();
        let (sort, track_scores) = (parse_sort(o.get("sort"), index, m, Some(path))?, yes("track_scores")?);
        // Without either, it gives some queries a best score of 0.
        if track_scores && !sort.is_empty() && !sort.iter().any(|s| matches!(s.by, By::Score)) { return Err(EsError::unsupported("[track_scores] in [inner_hits] that aren't sorted by score")) }
        Ok(Inner { name, path: path.into(), test, names, count: m.count_slot(path).map(str::to_string), from, size, sort, track_scores, version: yes("version")?, source, fetch })
    }

    /// The best objects of a record.
    pub(super) fn hits(&self, index: &Index, m: &Mapping, searcher: &Searcher, at: DocAddress, names: &Names) -> Res<Value> {
        let reader = searcher.segment_reader(at.segment_ord);
        let mut hits: Vec<Hit> = vec![];
        for (object, score) in Objects::open(&self.test, self.count.as_deref(), reader)?.of(at.doc_id) { hits.push(Hit::new(vec![], at, score, object as u64, None)) }
        let total = hits.len();
        let by_score = self.sort.is_empty();
        let mut max = Value::Null;
        if self.size > 0 && total > 0 {
            if by_score || self.track_scores { max = single(hits.iter().map(|h| h.score).fold(0.0, f32::max)) }
            for s in &self.sort { self.keys(s, reader, at.doc_id, &mut hits)? }
            hits.sort_by(|a, b| compare(a, b, &self.sort));
        }
        let hits: Vec<Hit> = hits.into_iter().skip(self.from).take(self.size).collect();
        let mut out = vec![];
        if !hits.is_empty() {
            let (own, source) = index.source(searcher, at)?;
            let mut objects = vec![];
            objects_at(&source, &self.path, &mut objects);
            let number = |name: &str| -> Res<u64> { Ok(reader.fast_fields().u64(name)?.first(at.doc_id).unwrap_or(0)) };
            let (version, seq) = (number(mapping::VERSION)?, number(mapping::SEQ)?);
            for h in hits {
                let object = objects.get(h.seq as usize).cloned().unwrap_or(json!({}));
                // As if it were the only one in the record.
                let alone = self.path.rsplit('.').fold(object, |v, part| json!({part: v}));
                let mut hit = json!({"_index": index.name, "_id": own, "_nested": {"field": self.path, "offset": h.seq}, "_score": if by_score { single(h.score) } else { Value::Null }});
                if self.version { hit["_version"] = json!(version) }
                self.fetch.add(m, &About { index: &index.name, id: &own, version, seq, routing: None, ignored: &[] }, &alone, Some(&self.path), &mut hit)?;
                if let Some(s) = self.source.apply(alone) { hit["_source"] = self.path.split('.').try_fold(&s, |v, part| v.get(part)).cloned().unwrap_or(json!({})) }
                if !by_score { hit["sort"] = h.keys.iter().zip(&self.sort).map(|(k, s)| sort_json(k, s)).collect() }
                names.of_object(reader, at.doc_id, &self.path, h.seq as i64)?.show(&mut hit);
                out.push(hit);
            }
        }
        Ok(json!({"hits": {"total": {"value": total, "relation": "eq"}, "max_score": max, "hits": out}}))
    }

    /// Give each object its value to sort by.
    fn keys(&self, s: &SortField, reader: &SegmentReader, doc: DocId, hits: &mut [Hit]) -> Res<()> {
        let ff = reader.fast_fields();
        let missing = || match &s.missing { Miss::First => Key { rank: 0, value: KeyValue::None }, Miss::Last => Key { rank: 2, value: KeyValue::None }, Miss::Number(n) => Key { rank: 1, value: KeyValue::Number(*n) }, Miss::Word(w) => Key { rank: 1, value: KeyValue::Text(w.clone()) } };
        // The values of the field, and which object each is of.
        let values = |objects: &str, of: &mut dyn Iterator<Item = u64>| -> Res<Vec<(u64, u64)>> { Ok(match ff.column_opt::<i64>(objects)? { Some(c) => of.zip(c.values_for_doc(doc)).map(|(v, o)| (o as u64, v)).collect(), None => vec![] }) };
        let own = |all: &[(u64, u64)], h: &Hit| -> Vec<u64> { all.iter().filter(|(o, _)| *o == h.seq).map(|(_, v)| *v).collect() };
        match &s.by {
            By::Score => for h in hits { h.keys.push(Key { rank: 1, value: KeyValue::Number(h.score.to_bits() as u64) }) },
            By::Doc => for h in hits { h.keys.push(Key { rank: 1, value: KeyValue::Number(h.seq) }) },
            By::Within(by, objects) => match &**by {
                By::Number(slot) => {
                    let all = match ff.u64_lenient(slot)? { Some((c, _)) => values(objects, &mut c.values_for_doc(doc))?, None => vec![] };
                    for h in hits { let k = choose(own(&all, h), s).map_or_else(missing, |n| Key { rank: 1, value: KeyValue::Number(n) }); h.keys.push(k) }
                }
                By::Text(f, slot) => {
                    let words = Words::open(reader, f, slot)?;
                    let all = match &words { Some(w) => values(objects, &mut w.of(doc))?, None => vec![] };
                    for h in hits {
                        let k = match (own(&all, h), &words) { (v, Some(w)) if !v.is_empty() => Key { rank: 1, value: KeyValue::Text(w.text(if s.pick == Pick::Max { v.into_iter().max() } else { v.into_iter().min() }.unwrap_or_default())?) }, _ => missing() };
                        h.keys.push(k)
                    }
                }
                _ => for h in hits { h.keys.push(missing()) },
            },
            // The rest are values of the record, which its objects don't have.
            _ => for h in hits { h.keys.push(missing()) },
        }
        Ok(())
    }
}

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
