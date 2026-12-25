//! `retriever`: ways to find records that can be put inside each other, such as the words of a text together with the nearest
//! vectors.
//!
//! `standard` and `knn` are other ways to write a query, and so are searches like any other. The rest make a list of the best
//! records first: such a list is found by a search of its own, and what comes after it only sees that list. The total and the
//! aggregations are about everything that was found on the way.
use super::*;
use crate::near::Form;
use crate::query::without;
use crate::vectors::Best;

/// The best records of all indexes in order, each with its place among the indexes and its score.
type Ranks = Vec<(usize, DocAddress, f32)>;
/// How many records a list has when nobody says.
const USUAL: usize = 10;
/// The highest score that a record can have which isn't pinned.
const UNPINNED: f32 = f32::from_bits(0x7f00_0000);

/// What a retriever comes to.
struct Plan {
    name: &'static str,
    /// What it asks for as a search: the `query`, and what else belongs to that.
    body: Map<String, Value>,
    /// Whether it says itself what to look for.
    asks: bool,
    /// Whether a `min_score` in it leaves only its list, so nothing else counts for the total.
    least: bool,
    list: Option<List>,
}
struct List { ranks: Ranks, /** Everything that was found for it. */ from: Value, window: usize }

/// What a search with a retriever is as one without.
pub(super) struct Ready { pub o: Map<String, Value>, /** See `Asked::wide`. */ pub wide: Option<Value>, /** How many hits there can be, from the first one. */ pub most: usize }

fn invalid(why: String) -> EsError { EsError::new(400, "action_request_validation_exception", format!("Validation Failed: 1: {why};")) }
fn wrong(why: String) -> EsError { EsError::new(400, "x_content_parse_exception", why) }
fn malformed(why: String) -> EsError { EsError::parse(why) }

/// `at` also gets what was found on the way, for the queries that stand for it.
pub(super) fn ready(at: &mut [Frozen], o: &Map<String, Value>, page: &Page) -> Res<Ready> {
    let clash: Vec<String> = ["query", "knn", "search_after", "terminate_after", "sort", "rescore"].iter().filter(|k| o.get(**k).is_some_and(|v| !v.is_null())).enumerate().map(|(i, k)| format!("{}: cannot specify [retriever] and [{k}];", i + 1)).collect();
    if !clash.is_empty() { return Err(EsError::new(400, "action_request_validation_exception", format!("Validation Failed: {}", clash.join("")))) }
    // How many a `knn` query gets that doesn't say it: as many as the hits, or as may be in the list.
    if let Ok((name @ ("rescorer" | "pinned" | "rrf" | "linear"), r)) = named(&o["retriever"]) {
        let most = if name == "rescorer" { again(r).iter().map(window_size).min() } else { r.get("rank_window_size").and_then(whole) }.unwrap_or(USUAL);
        let from = o.get("from").and_then(whole).unwrap_or(0);
        let left = most.saturating_sub(from).max(1);
        for f in at.iter_mut() { f.around.size = Some(o.get("size").and_then(whole).map_or(left, |n| n.min(left))) }
    }
    let mut plan = plan(at, &o["retriever"], &[], false)?;
    // Of those that make a list, only the outermost one shows its name.
    if let (Some(l), Some(n)) = (&mut plan.list, o["retriever"][plan.name].get("_name")) { l.from = json!({"bool": {"should": [l.from], "_name": n}}) }
    let mut out = o.clone();
    out.shift_remove("retriever");
    // What it says itself goes before what's around it.
    out.extend(plan.body);
    let Some(list) = plan.list else { return Ok(Ready { o: out, wide: None, most: MAX_WINDOW }) };
    if page.kind == Paging::Scroll { return Err(invalid(format!("cannot specify [scroll] and [{}]", plan.name))) }
    if let Some(size) = o.get("size").and_then(Value::as_u64).filter(|n| *n as usize > list.window) { return Err(invalid(format!("[{}] requires [{}: {}] be greater than or equal to [size: {size}]", plan.name, if plan.name == "rescorer" { "window_size" } else { "rank_window_size" }, list.window))) }
    if o.get("explain").is_some_and(|v| v == true) { return Err(EsError::unsupported(format!("[explain] together with [{}]", plan.name))) }
    // The scores in the list have what an index counts for in them.
    for f in at.iter_mut() { f.boost = 1.0 }
    let mut wide = (!plan.least).then(|| json!({"bool": {"should": [out["query"], {"constant_score": {"filter": list.from, "boost": 0.0}}]}}));
    if plan.least {
        // Only the list. The rest is for the names of what's in it.
        out["query"] = json!({"bool": {"must": [out["query"]], "should": [{"constant_score": {"filter": list.from, "boost": 0.0}}]}});
    } else if out.get("post_filter").is_some_and(|v| !v.is_null()) {
        // What it leaves out of the list makes room for what isn't in it, up to as many as the list has.
        out["query"] = wide.take().expect("it has none only with a min_score");
    }
    Ok(Ready { wide, o: out, most: list.ranks.len() })
}

fn whole(v: &Value) -> Option<usize> { v.as_u64().or_else(|| v.as_str()?.parse().ok()).map(|n| n as usize) }
fn again(rescorer: &Map<String, Value>) -> Vec<&Value> { match rescorer.get("rescore") { None => vec![], Some(Value::Array(a)) => a.iter().collect(), Some(one) => vec![one] } }
fn window_size(rescore: &&Value) -> usize { whole(&rescore["window_size"]).unwrap_or(USUAL) }

/// The name of a retriever and what's in it.
fn named(r: &Value) -> Res<(&str, &Map<String, Value>)> {
    let o = r.as_object().ok_or_else(|| EsError::parse(format!("Unknown key for a {} in [retriever].", crate::error::token(r))))?;
    let (name, v) = o.iter().next().ok_or_else(|| EsError::parse("retriever malformed, empty clause found"))?;
    if !["standard", "knn", "rescorer", "pinned", "rrf", "linear", "diversify", "rule", "text_similarity_reranker", "random_reranker"].contains(&name.as_str()) { return Err(EsError::parse(format!("unknown retriever [{name}]"))) }
    let v = v.as_object().ok_or_else(|| EsError::parse(format!("[{name}] retriever malformed, no [START_OBJECT] after retriever name")))?;
    if o.len() > 1 { return Err(EsError::parse(format!("[{name}] malformed retriever, expected [END_OBJECT] but found [FIELD_NAME]"))) }
    Ok((name, v))
}

/// `filters`: what has to be true for every record, from the retrievers around it. `inside`: whether there are any.
fn plan(at: &mut [Frozen], r: &Value, filters: &[Value], inside: bool) -> Res<Plan> {
    let (name, o) = named(r)?;
    let check = |keys: &[&str]| o.keys().find(|k| !keys.contains(&k.as_str())).map_or(Ok(()), |k| { let why = format!("[{name}] unknown field [{k}]"); Err(if name == "standard" { wrong(why) } else { malformed(why) }) });
    let mut only: Vec<Value> = match o.get("filter") { None => vec![], Some(Value::Array(a)) => a.clone(), Some(f @ Value::Object(_)) => vec![f.clone()], Some(v) => return Err(wrong(format!("[{name}] filter doesn't support values of type: {}", crate::error::token(v)))) };
    only.extend_from_slice(filters);
    let inner = || o.get("retriever").ok_or_else(|| malformed("Required [retriever]".into()));
    let within = |at: &mut [Frozen]| plan(at, inner()?, &only, true);
    let window = |k: &str| -> Res<usize> { o.get(k).map_or(Ok(USUAL), |v| whole(v).ok_or_else(|| malformed(format!("[{name}] failed to parse field [{k}]: it must be a whole number")))) };
    match name {
        "standard" => {
            check(&["query", "filter", "sort", "search_after", "min_score", "terminate_after", "collapse", "_name"])?;
            let query = match o.get("query") { Some(Value::Null) => return Err(wrong("[standard] query doesn't support values of type: VALUE_NULL".into())), q => q };
            let mut body: Map<String, Value> = o.iter().filter(|(k, _)| !["query", "filter", "_name"].contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
            let mut b = Map::new();
            let mut query = query.cloned();
            // When there's nothing around it, the name only counts for a few queries, and only without a filter.
            if inside || only.is_empty() && query.as_ref().is_some_and(|q| ["match", "knn", "sparse_vector"].iter().any(|k| q.get(*k).is_some())) {
                // Without a filter it replaces the query's own, even when there is none.
                if only.is_empty() { query.iter_mut().for_each(|q| without(q, "_name")) }
                if let Some(n) = o.get("_name") { b.insert("_name".into(), n.clone()); }
            }
            if let Some(q) = &query { b.insert("must".into(), json!([q])); }
            if !only.is_empty() { b.insert("filter".into(), json!(only)); }
            body.insert("query".into(), match &query { Some(q) if b.len() == 1 => q.clone(), None if only.is_empty() && !b.is_empty() => json!({"bool": {"must": [{"match_all": {}}], "_name": b["_name"]}}), None if b.is_empty() => json!({"match_all": {}}), _ => json!({"bool": b}) });
            Ok(Plan { name: "standard", least: body.contains_key("min_score"), body, asks: query.is_some() || !only.is_empty() || o.contains_key("min_score"), list: None })
        }
        "knn" => {
            let mut k = o.clone();
            // (Elasticsearch takes this one, and does nothing with it.)
            k.shift_remove("min_score");
            if !only.is_empty() { k.insert("filter".into(), json!(only)); }
            let knn = Knn::parse(&k, Form::Retriever, USUAL)?;
            let n = at.first().map_or(0, |f| f.around.near.len());
            find_near(at, std::slice::from_ref(&knn))?;
            Ok(Plan { name: "knn", body: [("query".to_string(), knn.stand_in(n))].into_iter().collect(), asks: false, least: false, list: None })
        }
        "rescorer" => {
            check(&["retriever", "rescore", "filter", "min_score", "_name"])?;
            inner()?;
            let rescore = o.get("rescore").ok_or_else(|| malformed("Required [rescore]".into()))?;
            let all = again(o);
            if all.is_empty() { return Err(malformed("[rescorer] failed to parse field [rescore]: Missing rescore definition".into())) }
            let window = all.iter().map(window_size).min().unwrap_or(USUAL);
            let mut of = within(at)?;
            if let Some(l) = of.list.as_ref().filter(|l| l.window < window) { return Err(invalid(format!("[rescorer] requires [window_size: {window}] to be smaller than or equal to its sub retriever's {} [{}: {}]", of.name, if of.name == "rescorer" { "window_size" } else { "rank_window_size" }, l.window))) }
            if of.body.get("sort").is_some_and(|s| !by_score(s)) { return Err(EsError::new(400, "status_exception", format!("[rescorer] search failed - retrievers '[{}]' returned errors: Cannot use [sort] option in conjunction with [rescore].", of.name))) }
            let (mut from, least) = (of.matched(), of.least);
            of.body.shift_remove("sort");
            of.body.insert("rescore".into(), rescore.clone());
            let window = of.list.as_ref().map_or(window, |l| l.window.min(window));
            let ranks = rank(at, &of, window)?;
            if of.name == "knn" { from = near_only(at, inner()?, &ranks) }
            Ok(Plan { least, ..listed(at, "rescorer", List { ranks, from, window }) })
        }
        "pinned" => {
            check(&["ids", "docs", "retriever", "rank_window_size", "filter", "min_score", "_name"])?;
            let window = window("rank_window_size")?;
            inner()?;
            let some = |k: &str| o.get(k).and_then(Value::as_array).is_some_and(|a| !a.is_empty());
            let cant_build = |why: &str| malformed(format!("Failed to build [pinned] after last required field arrived: {why}"));
            let which = match (some("ids"), some("docs")) { (true, true) => return Err(cant_build("Both 'ids' and 'docs' cannot be specified at the same time")), (false, false) => return Err(cant_build("Either 'ids' or 'docs' must be provided and non-empty for pinned retriever")), (ids, _) => if ids { "ids" } else { "docs" } };
            let pinned = o[which].as_array().expect("it has some");
            let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_string);
            if let Some((_, twice)) = pinned.iter().enumerate().find(|(i, v)| pinned[..*i].iter().any(|b| text(b) == text(v))) { return Err(EsError::bad(format!("[pinned] duplicate id found in list: {}", text(twice)))) }
            let mut of = within(at)?;
            if !of.asks { return Err(EsError::bad("pinned retriever requires retriever with associated query")) }
            if let Some(s) = of.body.get("sort").filter(|s| !by_score(s)) { return Err(EsError::bad(format!("[pinned] retriever only supports sorting by score, invalid sort criterion: {s}"))) }
            of.body.shift_remove("sort");
            let with = |q: &Value| json!({"pinned": {which: pinned, "organic": q}});
            let from = with(of.list.as_ref().map_or(&of.body["query"], |l| &l.from));
            // None of those in a list are higher than what's pinned here, even if they were pinned there.
            let before = of.list.as_ref().map(|l| l.ranks.iter().map(|(i, at, s)| (*i, *at, s.min(UNPINNED))).collect::<Ranks>());
            let organic = before.map_or_else(|| of.body["query"].clone(), |ranks| stand_for(at, &ranks));
            of.body.insert("query".into(), with(&organic));
            let window = of.list.as_ref().map_or(window, |l| l.window.min(window));
            // What's pinned to a list doesn't make it longer.
            let most = of.list.as_ref().map_or(window, |l| l.ranks.len().min(window));
            let ranks = rank(at, &of, most)?;
            Ok(listed(at, "pinned", List { ranks, from, window }))
        }
        "rrf" | "linear" => {
            let linear = name == "linear";
            check(if linear { &["retrievers", "rank_window_size", "filter", "min_score", "_name", "query", "fields", "normalizer"] } else { &["retrievers", "rank_constant", "rank_window_size", "filter", "min_score", "_name", "query", "fields"] })?;
            for k in ["query", "fields", "min_score"] { if o.contains_key(k) { return Err(EsError::unsupported(format!("[{k}] in [{name}]; it has [retrievers]"))) } }
            let window = window("rank_window_size")?;
            if window == 0 { return Err(EsError::bad(format!("[rank_window_size] parameter in [{name}] must be greater than or equal to [1], got [0]"))) }
            let constant = o.get("rank_constant").map_or(Ok(60), |v| v.as_i64().ok_or_else(|| malformed("[rrf] failed to parse field [rank_constant]: it must be a whole number".into())))?;
            if constant < 1 { return Err(EsError::bad(format!("[rank_constant] must be greater or equal to [1] for [rrf], got [{constant}]"))) }
            let list = o.get("retrievers").ok_or_else(|| malformed("Required [retrievers]".into()))?.as_array().ok_or_else(|| malformed(format!("[{name}] failed to parse field [retrievers]: it must be a list")))?;
            if list.is_empty() { return Err(malformed(format!("[{name}] needs at least one of [retrievers]"))) }
            let normal = |v: Option<&Value>| match v { None | Some(Value::Null) => Ok(None), Some(v) => ["none", "minmax", "l2_norm"].into_iter().find(|n| v == n).map(Some).ok_or_else(|| EsError::bad(format!("Unknown normalizer [{}]; there are [none], [minmax] and [l2_norm]", v.as_str().unwrap_or(&v.to_string())))) };
            let usual = normal(o.get("normalizer"))?;
            let (mut sums, mut order, mut from, mut least): (HashMap<(usize, DocAddress), f32>, Vec<(usize, DocAddress)>, Vec<Value>, bool) = Default::default();
            for one in list {
                // With a weight, or without.
                let part = one.as_object().filter(|p| linear || p.contains_key("retriever"));
                if let Some(k) = part.and_then(|p| p.keys().find(|k| !(["retriever", "weight"].contains(&k.as_str()) || linear && *k == "normalizer"))) { return Err(malformed(format!("[{name}] failed to parse field [retrievers]: unknown field [{k}]"))) }
                let what = part.map_or(Ok(one), |p| p.get("retriever").ok_or_else(|| malformed(format!("[{name}] failed to parse field [retrievers]: Required [retriever]"))))?;
                let weight = part.and_then(|p| p.get("weight")).map_or(Ok(1.0), |w| w.as_f64().map(|w| w as f32).ok_or_else(|| malformed("[weight] must be a number".into())))?;
                if !(weight >= 0.0) { return Err(EsError::bad(format!("[weight] must be non-negative, got [{}]", crate::numbers::java_single(weight)))) }
                let how = normal(part.and_then(|p| p.get("normalizer")))?.or(usual).unwrap_or("none");
                let of = plan(at, what, &only, true)?;
                if linear && of.body.get("sort").is_some_and(|s| !by_score(s)) { return Err(EsError::unsupported("[sort] in a retriever of [linear], as it adds up scores")) }
                least |= of.least;
                let ranks = rank(at, &of, of.list.as_ref().map_or(window, |l| l.window.min(window)))?;
                from.push(if of.name == "knn" { near_only(at, what, &ranks) } else { of.matched() });
                let scores: Vec<f32> = ranks.iter().map(|r| r.2).collect();
                let (low, high) = scores.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), s| (a.min(*s), b.max(*s)));
                let long = scores.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>().sqrt() as f32;
                for (place, (i, at, score)) in ranks.into_iter().enumerate() {
                    let worth = if !linear { 1.0 / (constant as usize + place + 1) as f32 } else { match how { "minmax" => if high - low < 1e-6 { 1.0 } else { (score - low) / (high - low) }, "l2_norm" => if long > 0.0 { score / long } else { score }, _ => score } };
                    *sums.entry((i, at)).or_insert_with(|| { order.push((i, at)); 0.0 }) += weight * worth;
                }
            }
            let mut ranks: Ranks = order.into_iter().map(|(i, at)| (i, at, sums[&(i, at)])).collect();
            ranks.sort_by(|a, b| b.2.total_cmp(&a.2).then_with(|| (a.0, a.1).cmp(&(b.0, b.1))));
            ranks.truncate(window);
            Ok(Plan { least, ..listed(at, if linear { "linear" } else { "rrf" }, List { ranks, from: json!({"bool": {"should": from}}), window }) })
        }
        _ => Err(EsError::unsupported(format!("the [{name}] retriever; it has standard, knn, rrf, linear, rescorer and pinned"))),
    }
}

impl Plan {
    /// Everything it finds, whatever becomes a hit.
    fn matched(&self) -> Value {
        self.list.as_ref().map_or_else(|| self.body["query"].clone(), |l| l.from.clone())
    }
}
/// Whether what a retriever is sorted by is only the score, from high to low.
fn by_score(sort: &Value) -> bool {
    let one = |s: &Value| s == "_score" || s["_score"] == "desc" || s["_score"]["order"] == "desc" || s["_score"] == json!({});
    match sort { Value::Array(a) => a.iter().all(one), s => one(s) }
}

/// A list as a retriever.
fn listed(at: &mut [Frozen], name: &'static str, list: List) -> Plan {
    let query = stand_for(at, &list.ranks);
    Plan { name, body: [("query".to_string(), query)].into_iter().collect(), asks: true, least: false, list: Some(list) }
}
/// What a `knn` found, when there are fewer of them in a list: they are all there is to it.
fn near_only(at: &mut [Frozen], knn: &Value, ranks: &Ranks) -> Value {
    let query = stand_for(at, ranks);
    match knn["knn"].get("_name") { Some(n) => json!({"bool": {"should": [query], "_name": n}}), None => query }
}
/// What a record in a list scores at least: the smallest number there is.
const LEAST: f32 = f32::from_bits(1);
/// The query for the records of a list, with the scores they have there.
fn stand_for(at: &mut [Frozen], ranks: &Ranks) -> Value {
    let n = at.first().map_or(0, |f| f.around.near.len());
    for (i, f) in at.iter_mut().enumerate() {
        let mine: Vec<Best> = ranks.iter().filter(|r| r.0 == i).map(|(_, at, score)| Best { score: if *score == 0.0 { LEAST } else { *score }, seq: 0, at: *at, nth: 0 }).collect();
        // Rescoring can make them so.
        let before = if mine.iter().any(|b| b.score < 0.0) { Err(crate::query::cant("RankDoc scores must be positive values. Missing a normalization step?".into())) } else { Ok(Before::ranked(&f.searcher, &mine)) };
        f.around.near = Arc::new(f.around.near.iter().cloned().chain([before]).collect());
    }
    crate::near::stand_in(n)
}

/// The best records for a retriever, as many as there may be in a list.
fn rank(at: &[Frozen], of: &Plan, most: usize) -> Res<Ranks> {
    if most > MAX_WINDOW { return Err(EsError::bad(format!("Result window is too large, from + size must be less than or equal to: [{MAX_WINDOW}] but was [{most}]"))) }
    if most == 0 { return Ok(vec![]) }
    let at: Vec<Frozen> = at.iter().map(|f| Frozen { boost: if of.list.is_some() { 1.0 } else { f.boost }, ..f.clone() }).collect();
    if of.body.get("terminate_after").is_some_and(|v| *v != 0) { return Err(EsError::unsupported("[terminate_after]")) }
    let asked = Asked { o: &of.body, from: 0, size: most, query: of.body["query"].clone(), wide: None, several: at.len() > 1 };
    let mut page = Page::default();
    let ran = go(&at, &asked, &mut page)?;
    if let Some((_, e)) = ran.failed.into_iter().next() { return Err(e) }
    Ok(ran.hits.iter().map(|(p, h)| (ran.parts[*p].n, h.addr, h.score)).collect())
}
