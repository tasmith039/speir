//! `scripted_metric`: four scripts that keep something for each index while they go through its records, and then make
//! one answer of what they have.
use super::{Agg, Level, Moment, record_of};
use crate::error::{EsError, Res, token};
use crate::painless::{Dict, List, Obj, Order, Time, V};
use crate::scripts::{Context, Runner, Said, Script, looped, records::Records, written};
use serde_json::{Map, Value, json};
use std::rc::Rc;

/// A copy of what one script gives to the next, which only certain things can be.
fn passed(v: &V, wrong: &dyn Fn(&str) -> EsError) -> Res<V> {
    let items = |v: &V| -> Res<Vec<V>> { v.items().map_err(|t| EsError::bad(t.why))?.iter().map(|v| passed(v, wrong)).collect() };
    Ok(match v {
        V::Char(_) => return Err(wrong("java.lang.Character")),
        V::List(l) => match &l.of { None => List::new(items(v)?), Some(ty) => List::array(ty.clone(), items(v)?) },
        V::Set(_) => { let d = Dict::of(Order::Linked); for v in items(v)? { d.put(v, V::Null); } V::Set(Rc::new(d)) }
        V::Map(m) => {
            // Any order but the one that things were added in is lost on the way.
            let d = Dict::of(if m.order == Order::Linked { Order::Linked } else { Order::Hash });
            for (k, v) in m.pairs() { if !matches!(k, V::Str(_)) { return Err(EsError::unsupported(format!("a map whose keys aren't text between the scripts of a [scripted_metric]: [{}]", k.class()))) } d.put(k, passed(&v, wrong)?); }
            V::Map(Rc::new(d))
        }
        V::Obj(o) => match &**o { Obj::Big(_) | Obj::Point(_) | Obj::Time(Time::Zoned(_)) => v.clone(), _ => return Err(wrong(v.class())) },
        v => v.clone(),
    })
}

impl Agg<'_> {
    pub fn scripted_metric(&self) -> Res<Value> {
        let o = self.body.as_object().ok_or_else(|| EsError::parse("[scripted_metric] must be an object"))?;
        let wrong = |why: String| EsError::new(400, "x_content_parse_exception", format!("[scripted_metric] {why}"));
        if let Some(k) = o.keys().find(|k| !["init_script", "map_script", "combine_script", "reduce_script", "params"].contains(&k.as_str())) { return Err(wrong(format!("unknown field [{k}]"))) }
        let shared = match o.get("params") { None => None, Some(Value::Object(p)) => Some(p), Some(v) => return Err(wrong(format!("params doesn't support values of type: {}", token(v)))) };
        let part = |k: &str, context: Context| -> Res<Option<Script>> {
            let Some(v) = o.get(k) else { return Ok(None) };
            if !matches!(v, Value::String(_) | Value::Object(_)) { return Err(wrong(format!("{k} doesn't support values of type: {}", token(v)))) }
            let own = Said::parse(v).map(|s| match s.params { Value::Object(o) => o, _ => Map::new() }).map_err(|e| if e.status == 404 { e } else { wrong(format!("failed to parse field [{k}]")).with(json!({"caused_by": e.body()})) })?;
            if let Some(k) = shared.and_then(|s| s.keys().find(|k| own.contains_key(*k))) { return Err(EsError::bad(format!("Parameter name \"{k}\" used in both aggregation and script parameters"))) }
            Script::parse(v, context)?.with(shared.into_iter().flatten().map(|(k, v)| (k.clone(), v.clone())).chain(own).collect()).map(Some)
        };
        if !o.contains_key("map_script") { return Err(EsError::bad("Required [map_script]")) }
        for k in ["combine_script", "reduce_script"] { if !o.contains_key(k) { return Err(EsError::bad(format!("[{k}] must not be null: [{}]", self.name))) } }
        let (init, map, combine) = (part("init_script", Context::Init)?, part("map_script", Context::Map)?.expect("just looked"), part("combine_script", Context::Combine)?.expect("just looked"));
        let mut states = vec![];
        match self.moment {
            // Nothing but whether it's right has been asked for.
            Moment::Check => return Ok(json!({"value": null})),
            Moment::Gap => states.push(V::Null),
            Moment::Real => for (i, _) in self.seen.iter().enumerate().filter(|(_, s)| **s) { states.push(self.state(i, init.as_ref(), &map, &combine)?) },
        }
        let made = Runner::new(&part("reduce_script", Context::Reduce)?.expect("just looked"), None).run(0.0, &[List::new(states)])?;
        looped(&made, "reduce script")?;
        Ok(json!({"value": written(&passed(&made, &|class| EsError::bad(format!("can not write type [class {class}]")))?)?}))
    }
    /// What the scripts keep of the records in one index.
    fn state(&self, i: usize, init: Option<&Script>, map: &Script, combine: &Script) -> Res<V> {
        let state = V::Map(Rc::new(Dict::of(Order::Hash)));
        if let Some(s) = init { Runner::new(s, None).run(0.0, &[state.clone()])?; looped(&state, "Scripted metric aggs init script")?; }
        let (c, span) = (&self.over.of[i], self.over.spans[i].clone());
        let mut scores: Vec<Vec<f32>> = vec![vec![]; span.len()];
        if map.scored() { crate::search::each_score(c, &self.docs[span.clone()], self.level, span.start, self.whole, |s, _, score| scores[s - span.start].push(score))? }
        // Scripts can keep the last one they see, so it's best to go through what was added first before the rest.
        let mut all: Vec<(u64, usize, Vec<f32>)> = scores.into_iter().enumerate().map(|(n, s)| Ok((c.ctx.searcher.segment_reader(n as u32).fast_fields().u64(crate::mapping::SEQ)?.first(0).unwrap_or(0), n, s))).collect::<Res<_>>()?;
        all.sort_by_key(|a| a.0);
        for (_, n, scores) in all {
            let s = span.start + n;
            if self.docs[s].len() == 0 { continue }
            let runner = Runner::new(map, Some(Records::new(c.ctx.index, c.ctx.mapping, c.ctx.searcher, n as u32, self.level.path())));
            let mut d = 0;
            for (i, o) in self.docs[s].iter().enumerate() {
                let object = match self.level { Level::Records => { d = o; 0 } Level::Objects { first, .. } => { d = record_of(&first[s], o, d); i64::from(o - first[s][d as usize]) } };
                runner.on(d, object, f64::from(scores.get(i).copied().unwrap_or(0.0)), &[state.clone()])?;
            }
        }
        looped(&state, "Scripted metric aggs map script")?;
        let made = Runner::new(combine, None).run(0.0, &[state])?;
        looped(&made, "Scripted metric aggs combine script")?;
        passed(&made, &|class| EsError::bad(format!("Cannot write type [{class}] to stream")).alone())
    }
}
