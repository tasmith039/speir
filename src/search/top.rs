//! The best of some records, or of the objects in them, for the aggregations that need to know: `top_hits`, `top_metrics` and `sampler`.
use super::*;
use crate::aggs::{Level, record_of};
use std::cell::OnceCell;
use std::ops::Range;

/// An index whose records are counted, and the query that found them.
pub struct Counted<'a> { at: &'a Frozen, pub ctx: &'a Ctx<'a>, query: &'a Value, asking: OnceCell<Asking>, inner: &'a [(Inner, Names)], around: &'a Map<String, Value> }
/// The query again, this time for its scores. Only built when something needs those.
struct Asking { failed: crate::score::Failed, weight: Box<dyn Weight>, found: Vec<Mark>, names: Names }
impl Asking { fn check(&self) -> Res<()> { self.failed.check() } }

/// How many hits each bucket can have, together with those that are skipped.
/// The bits of a hit's place that say which object of the record it is.
const OBJECT: u32 = 24;

impl<'a> Counted<'a> {
    /// `around` is the whole request.
    pub(super) fn new(part: &'a Part<'a>, query: &'a Value, around: &'a Map<String, Value>) -> Self { Counted { at: part.at, ctx: &part.ctx, query, asking: OnceCell::new(), inner: &part.inner, around } }
    fn asking(&self) -> Res<&Asking> {
        if let Some(a) = self.asking.get() { return Ok(a) }
        let ctx = self.at.ctx();
        ctx.marks.replace(Some(vec![]));
        let query = crate::query::boosted(ctx.query(self.query)?, self.at.boost);
        let weight = query.weight(EnableScoring::enabled_from_searcher(&self.at.searcher))?;
        let (found, names) = (ctx.marks.take().unwrap_or_default(), Names::new(ctx.names.take(), ctx.tests.take(), false));
        Ok(self.asking.get_or_init(|| Asking { failed: ctx.failed.clone(), weight, found, names }))
    }
    /// Every record that whoever asks may see. `filtered` is for only those that the alias they named stands for.
    pub fn everything(&self, filtered: bool) -> Res<Vec<Docs>> {
        let at = Frozen { filter: self.at.filter.clone().filter(|_| filtered), ..self.at.clone() };
        let all = matching(&at.searcher, &*at.visible(self.ctx, crate::query::all())?)?;
        self.ctx.check_failed()?;
        Ok(all)
    }
    /// The scores of a segment's records, asked for in order. Without `scored` they're all 1.
    fn scores(&self, segment: usize, scored: bool) -> Res<impl FnMut(DocId) -> f32 + use<>> {
        let mut scorer = if scored { Some(self.asking()?.weight.scorer(self.at.searcher.segment_reader(segment as u32), 1.0)?) } else { None };
        Ok(move |doc| match &mut scorer { None => 1.0, Some(s) => if (if s.doc() < doc { s.seek(doc) } else { s.doc() }) == doc { s.score() } else { 0.0 } })
    }

    /// The first `limit` of these, and the best score of them all. `docs` has the index's own segments, which begin at `from`
    /// among those of all indexes. A hit for an object has its number in the last bits of `seq`.
    fn best(&self, sort: &[SortField], limit: usize, scored: bool, docs: &[Docs], from: usize, level: &Level) -> Res<(Vec<Hit>, f32)> {
        let searcher = &self.at.searcher;
        let c = Collect { sort: sort.to_vec(), bases: bases(searcher, 0), limit, after: None, keep_all: false, need_score: scored, min_score: None, group: None };
        let (mut hits, mut max) = (vec![], 0f32);
        for (s, docs) in docs.iter().enumerate().filter(|(_, d)| d.len() > 0) {
            let reader = searcher.segment_reader(s as u32);
            let mut score = self.scores(s, scored)?;
            match level {
                Level::Records => {
                    let mut one = c.for_segment(s as u32, reader)?;
                    for d in docs { one.collect(d, score(d)) }
                    let found = one.harvest()?;
                    max = max.max(found.max_score);
                    hits.extend(found.hits);
                }
                Level::Objects { first, .. } => {
                    let (first, seq, keys) = (&first[from + s], reader.fast_fields().u64(mapping::SEQ)?, inner::ObjectKeys::open(sort, reader)?);
                    let (mut d, mut own, mut objects) = (0, vec![], docs.iter().peekable());
                    while let Some(o) = objects.next() {
                        d = record_of(first, o, d);
                        let (start, end, score) = (first[d as usize], first[d as usize + 1], score(d));
                        max = max.max(score);
                        let hit = |o: u32| Hit::new(vec![], DocAddress::new(s as u32, d), score, u64::from(o - start), None);
                        own.push(hit(o));
                        while let Some(o) = objects.next_if(|o| *o < end) { own.push(hit(o)) }
                        keys.add(d, &mut own)?;
                        let place = seq.first(d).unwrap_or(0) << OBJECT;
                        for h in &mut own { h.seq |= place }
                        hits.append(&mut own);
                        if hits.len() > 2 * limit + 1000 { hits.sort_by(|a, b| compare(a, b, sort)); hits.truncate(limit) }
                    }
                }
            }
        }
        if let Some(a) = self.asking.get() { a.check()? }
        self.ctx.check_failed()?;
        hits.sort_by(|a, b| compare(a, b, sort));
        hits.truncate(limit);
        Ok((hits, max))
    }
}

/// Something for each index. An error says which one it's from.
fn each<'c, 'a, T>(of: &'c [Counted<'a>], spans: &[Range<usize>], mut f: impl FnMut(&'c Counted<'a>, &Range<usize>) -> Res<T>) -> Res<Vec<T>> {
    of.iter().zip(spans).map(|(c, span)| f(c, span).map_err(|e| if of.len() > 1 { e.of(&c.at.index.name) } else { e })).collect()
}
/// The hits of all indexes in one order, each with its index's number.
fn together(all: Vec<Vec<Hit>>, sorts: &[Vec<SortField>]) -> Res<Vec<(usize, Hit)>> {
    let having: Vec<&Vec<SortField>> = all.iter().zip(sorts).filter(|(h, _)| !h.is_empty()).map(|(_, s)| s).collect();
    let same = |a: &Out, b: &Out| matches!((a, b), (Out::Date { nanos: a, .. }, Out::Date { nanos: b, .. }) if a == b) || a == b;
    if having.windows(2).any(|w| w[0].iter().zip(w[1]).any(|(a, b)| !same(&a.out, &b.out))) { return Err(EsError::unsupported("sorting the hits of an aggregation by a field that has another type in another index")) }
    let sort = having.first().map_or(vec![], |s| s.to_vec());
    let several = having.len() > 1;
    let mut hits: Vec<(usize, Hit)> = all.into_iter().enumerate().flat_map(|(i, h)| h.into_iter().map(move |h| (i, h))).collect();
    if several { hits.sort_by(|(i, a), (j, b)| by_keys(a, b, &sort).then(i.cmp(j))) }
    Ok(hits)
}

/// `top_hits`: the best of the records in a bucket.
pub fn top_hits(of: &[Counted], o: &Map<String, Value>, name: &str, docs: &Matches, spans: &[Range<usize>], level: &Level, whole: bool) -> Res<Value> {
    const KEYS: [&str; 5] = ["from", "size", "sort", "track_scores", "explain"];
    if let Some((k, v)) = o.iter().find(|(k, _)| ![&KEYS[..], &Show::KEYS, &Fetch::KEYS].iter().any(|l| l.contains(&k.as_str()))) { return Err(EsError::parse(format!("Unknown key for a {} in [{k}].", crate::error::token(v)))) }
    // The request's own [fields] are for these hits too, if they have none.
    let around = of.first().map(|c| c.around);
    let with = around.and_then(|a| a.get("fields")).filter(|_| o.get("fields").is_none_or(|f| f.as_array().is_some_and(Vec::is_empty))).map(|f| { let mut o = o.clone(); o.insert("fields".into(), f.clone()); o });
    let o = with.as_ref().unwrap_or(o);
    let number = |k: &str, d: usize| o.get(k).map_or(Ok(d), |v| v.as_u64().or_else(|| v.as_str()?.parse().ok()).map(|n| n as usize).ok_or_else(|| EsError::bad(format!("[{k}] must be greater than or equal to 0. Found [{v}] in [{name}]"))));
    let yes = |k: &str| o.get(k).is_some_and(|v| v == true);
    let (from, size) = (number("from", 0)?, number("size", 3)?);
    let limit = from.saturating_add(size);
    let most = of.first().map_or(100, |c| c.at.mapping.limit("max_inner_result_window"));
    if limit > most { return Err(EsError::bad(format!("Top hits result window is too large, the top hits aggregator [{name}]'s from + size must be less than or equal to: [{most}] but was [{limit}]. This limit can be set by changing the [index.max_inner_result_window] index level setting."))) }
    let path = level.path();
    if let Some(p) = path {
        if yes("seq_no_primary_term") { return Err(EsError::bad("nested documents are not assigned sequence numbers")) }
        for k in ["highlight", "explain"] { if o.get(k).is_some_and(|v| !v.is_null() && v != false) { return Err(EsError::unsupported(format!("[{k}] in [top_hits] for the objects of [{p}]"))) } }
    }
    let total: u64 = docs.iter().map(|d| d.len() as u64).sum();
    if limit == 0 && total > 0 { return Err(EsError::bad("numHits must be > 0; please use TotalHitCountCollectorManager if you just need the total hit count")) }

    let sorts = each(of, spans, |c, _| parse_sort(o.get("sort"), c.ctx, path))?;
    let by_score = sorts.first().is_none_or(Vec::is_empty);
    let show_score = by_score || yes("track_scores");
    if by_score && around.and_then(|a| a.get("rescore")).is_some_and(|r| !r.is_null()) { return Err(EsError::unsupported("[top_hits] by score together with [rescore]")) }
    if path.is_some() && !by_score && show_score { return Err(EsError::unsupported("[track_scores] in [top_hits] for nested objects that aren't sorted by score")) }
    let scored = show_score || sorts.iter().flatten().any(SortField::scored);
    let shows = each(of, spans, |c, _| {
        let found = if o.contains_key("highlight") { c.asking()?.found.clone() } else { vec![] };
        let mut show = if path.is_none() { Show::parse(o, c.ctx, found)? } else { let fetch = Fetch::parse(o)?; fetch.check(&c.at.mapping, path)?; Show { source: SourceFilter::of_objects(o, &fetch, &c.at.mapping)?, fetch, version: yes("version"), seq: false, highlight: None } };
        show.source.off |= show.fetch.nothing();
        Ok(show)
    })?;
    if whole && o.contains_key("highlight") { return Err(EsError::unsupported("[highlight] in [top_hits] inside [global]")) }
    let mut n = 0;
    let mut best = 0f32;
    let found = each(of, spans, |c, span| { let (hits, max) = c.best(&sorts[n], limit, scored && !whole, &docs[span.clone()], span.start, level)?; n += 1; best = best.max(if whole { 1.0 } else { max }); Ok(hits) })?;
    let hits: Vec<(usize, Hit)> = together(found, &sorts)?.into_iter().skip(from).take(size).collect();

    let mut out = vec![Value::Null; hits.len()];
    for (i, c) in of.iter().enumerate() {
        let (places, mine): (Vec<usize>, Vec<&Hit>) = hits.iter().enumerate().filter(|(_, (of, _))| *of == i).map(|(place, (_, h))| (place, h)).unzip();
        if mine.is_empty() { continue }
        let (index, mapping, searcher, show) = (&c.at.index, &c.at.mapping, &c.at.searcher, &shows[i]);
        let at: Vec<DocAddress> = mine.iter().map(|h| h.addr).collect();
        let shown = match path {
            None => show.hits(index, mapping, searcher, &at)?,
            Some(p) => mine.iter().map(|h| Ok(inner::show_objects(index, mapping, searcher, h.addr, p, &[h.seq & ((1 << OBJECT) - 1)], show)?.remove(0))).collect::<Res<_>>()?,
        };
        // Building the query again only for its names would be a waste when it can't have any.
        let names = if c.query.to_string().contains("\"_name\"") { Some(&c.asking()?.names) } else { None };
        if path.is_some() && names.is_some() { return Err(EsError::unsupported("queries with a [_name] together with [top_hits] for nested objects")) }
        let matched = names.map(|n| n.of(searcher, &at)).transpose()?;
        let mut matched = matched.into_iter().flatten();
        for ((place, h), mut hit) in places.into_iter().zip(mine).zip(shown) {
            hit["_score"] = if show_score { score(h.score) } else { Value::Null };
            if !by_score { hit["sort"] = h.keys.iter().zip(&sorts[i]).map(|(k, s)| sort_json(k, s)).collect() }
            if let Some(m) = matched.next() { m.show(&mut hit) }
            if path.is_none() && !show.fetch.nothing() { for (i, names) in c.inner { hit["inner_hits"][&i.name] = i.hits(index, mapping, searcher, h.addr, names, None)? } }
            if yes("explain") {
                if whole || c.at.boost != 1.0 { return Err(EsError::unsupported(format!("[explain] in [top_hits] together with [{}]", if whole { "global" } else { "indices_boost" }))) }
                hit["_explanation"] = crate::explain::explain(c.ctx, c.query, h.addr)?;
            }
            out[place] = hit;
        }
    }
    Ok(json!({"hits": {"total": {"value": total, "relation": "eq"}, "max_score": if show_score && total > 0 { single(best) } else { Value::Null }, "hits": out}}))
}

/// The records that come first by a number, with the segment each is in and that number.
pub fn top_by(of: &[Counted], sort: &Value, size: usize, docs: &Matches, spans: &[Range<usize>], level: &Level, whole: bool) -> Res<Vec<(usize, u32, Value)>> {
    let sorts = each(of, spans, |c, _| {
        let index = &c.at.index.name;
        let name = match sort.get(0).unwrap_or(sort) { Value::String(s) => s.as_str(), Value::Object(o) => o.keys().next().map_or("", String::as_str), _ => "" };
        let field = c.at.mapping.field(name);
        if let Some(f) = &field {
            if f.made.is_some() && level.path().is_some() { return Err(crate::runtime::inside_nested(f)) }
            if f.kind() == Kind::Keyword || matches!(f.ty, Type::Text { .. }) { return Err(EsError::bad(format!("error building sort for field [{name}] of type [{}] in index [{index}]: only supported on numeric fields", f.type_name()))) }
            if let Some(p) = &f.nested { return Err(EsError::new(400, "query_shard_exception", format!("it is mandatory to set the [nested] context on the nested sort field: [{p}.{}].", name.rsplit('.').next().unwrap_or(name)))) }
        }
        let mut s = sort_fields(Some(sort), c.ctx, None)?;
        if let Some(s) = s.first() && matches!(s.out, Out::Text | Out::Ip) { return Err(EsError::unsupported(format!("[top_metrics] sorted by [{name}]"))) }
        if s.len() != 1 { return Err(EsError::parse("[sort] must contain exactly one sort")) }
        if sort.get(0).unwrap_or(sort)[name].get("format").is_some_and(|f| !f.is_null()) { return Err(EsError::unsupported("[format] in the [sort] of [top_metrics]")) }
        if let Out::Date { shown, .. } = &mut s[0].out { *shown = true }
        if let By::Doc = s[0].by { return Err(EsError::unsupported("[top_metrics] sorted by [_doc]")) }
        if level.path().is_some() { if let By::Number(..) | By::Far(_) = s[0].by { s[0].by = By::Nothing } }
        Ok(s)
    })?;
    let mut n = 0;
    let found = each(of, spans, |c, span| { let scored = !whole && sorts[n][0].scored(); let hits = c.best(&sorts[n], size, scored, &docs[span.clone()], span.start, level)?.0; n += 1; Ok(hits) })?;
    Ok(together(found, &sorts)?.into_iter().take(size).map(|(i, h)| {
        let segment = spans[i].start + h.addr.segment_ord as usize;
        let doc = match level { Level::Records => h.addr.doc_id, Level::Objects { first, .. } => first[segment][h.addr.doc_id as usize] + (h.seq & ((1 << OBJECT) - 1)) as u32 };
        // Here the values are written as the field writes them, but numbers with 32 bits with all the digits they have in 64.
        let (key, sort) = (&h.keys[0], &sorts[i][0]);
        let json = match (&sort.out, &key.value) {
            (Out::Flag, KeyValue::Number(n)) => json!((key_i64(*n) != 0).to_string()),
            (Out::Unsigned, KeyValue::Number(n)) => json!(signed(key_i64(*n)).to_string()),
            (Out::Single, KeyValue::Number(n)) if key_f64(*n).is_finite() => json!(key_f64(*n)),
            _ => sort_json(key, sort),
        };
        (segment, doc, json)
    }).collect())
}

/// Call `f` with the segment, the record or object, and the score of each of these.
pub fn each_score(c: &Counted, docs: &[Docs], level: &Level, from: usize, whole: bool, mut f: impl FnMut(usize, u32, f32)) -> Res<()> {
    for (s, docs) in docs.iter().enumerate().filter(|(_, d)| d.len() > 0) {
        let mut score = c.scores(s, !whole)?;
        match level {
            Level::Records => for d in docs { f(from + s, d, score(d)) },
            Level::Objects { first, .. } => { let mut d = 0; for o in docs { d = record_of(&first[from + s], o, d); f(from + s, o, score(d)) } }
        }
    }
    if let Some(a) = c.asking.get() { a.check()? }
    Ok(())
}
