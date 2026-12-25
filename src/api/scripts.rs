//! Scripts over the API: keeping them, `/_scripts/{id}`, and trying one out, `/_scripts/painless/_execute`.
use super::*;
use crate::painless::{Obj, V};
use crate::scripts::records::Records;
use crate::scripts::{Context, Runner, Script, stored, templates::Asked, written as shown};

impl Engine {
    pub(super) fn scripts(&self, m: &str, rest: &[&str], r: &Request, p: &Params, path: &str) -> Res<Response> {
        match (m, rest) {
            ("GET" | "POST", ["painless", "_execute"]) => { p.check(path, &[])?; self.execute(&r.who, &json_body(&r.body)?) }
            ("GET", [id]) => { p.check(path, &[])?; r.who.everything("use _scripts")?; stored::show(id).map_or_else(|| Response::with(404, json!({"_id": id, "found": false})), Response::ok) }
            ("PUT" | "POST", [id]) | ("PUT" | "POST", [id, _]) => {
                p.check(path, &["context"])?;
                r.who.everything("use _scripts")?;
                if r.body.is_empty() { return Err(EsError::new(400, "parse_exception", "request body is required")) }
                stored::put(&self.root, id, &json_body(&r.body)?, rest.get(1).copied().or(p.get("context")))?;
                Response::ok(json!({"acknowledged": true}))
            }
            ("DELETE", [id]) => { p.check(path, &[])?; r.who.everything("use _scripts")?; stored::delete(&self.root, id)?; Response::ok(json!({"acknowledged": true})) }
            _ => Err(EsError::unsupported(format!("{m} {path}"))),
        }
    }

    /// A search with the parts filled in that a template leaves open. What the URL says only counts for the total, and `explain`.
    fn filled(&self, asked: &Asked, url: &Value) -> Res<Value> {
        let mut b = asked.body()?;
        let o = b.as_object_mut().expect("it's an object");
        match (&url["track_total_hits"], o.get("track_total_hits")) {
            (Value::Null, _) | (_, Some(Value::Bool(_))) => {}
            (total, None | Some(Value::Null)) => { o.insert("track_total_hits".into(), total.clone()); }
            (_, Some(n)) if n.as_i64() == Some(i64::from(i32::MAX)) => {}
            (_, Some(n)) => return Err(inexact(n)),
        }
        for (k, is) in [("explain", url["explain"].as_bool().or(asked.explain)), ("profile", asked.profile)] { o.shift_remove(k); if is == Some(true) { o.insert(k.into(), json!(true)); } }
        Ok(b)
    }
    pub(super) fn search_template(&self, i: &str, named: bool, r: &Request, p: &Params) -> Res<Response> {
        let asked = Asked::read(&need_body(&r.body)?, None)?;
        let mut url = json!({});
        p.search(&mut url)?;
        if p.flag("rest_total_hits_as_int")? { if url["track_total_hits"].is_number() { return Err(inexact(&url["track_total_hits"])) } url["track_total_hits"] = json!(true) }
        if p.get("scroll").is_some() {
            let mut wrong = vec![];
            if url["from"].as_u64().is_some_and(|n| n > 0) { wrong.push("using [from] is not allowed in a scroll context".into()) }
            if url["size"] == 0 { wrong.push("[size] cannot be [0] in a scroll context".into()) }
            invalid(&wrong)?;
        }
        let b = self.filled(&asked, &url)?;
        p.search_type(&b)?;
        Response::ok(self.search(&r.who, i, named, b, p, Options::new(p)?)?)
    }
    /// One search of `/_msearch/template`.
    pub(super) fn one_of_many(&self, asked: &Asked, p: &Params) -> Res<Value> { self.filled(asked, &if p.flag("rest_total_hits_as_int")? { json!({"track_total_hits": true}) } else { json!({}) }) }

    /// What a template says once it's filled in, which has to be a search.
    pub(super) fn render(&self, r: &Request, id: Option<&str>) -> Res<Response> {
        let b = Asked::read(&need_body(&r.body)?, id)?.body()?;
        let mut checked = b.clone();
        let o = checked.as_object_mut().expect("it's an object");
        // These aren't about one index, or depend on what it allows.
        for k in ["pit", "slice", "indices_boost"] { o.shift_remove(k); }
        for k in ["from", "size"] { if o.get(k).and_then(Value::as_u64).is_some() { o.shift_remove(k); } }
        self.well_formed(&b)?;
        if self.look_up(&r.who, &mut checked).is_ok() { self.makes_sense(&[], &checked)? }
        Response::ok(json!({"template_output": b}))
    }

    /// Run a script by itself, or on a record that's not in the index it's tried out with.
    fn execute(&self, who: &Access, body: &Value) -> Res<Response> {
        let wrong = |why: String| EsError::new(400, "x_content_parse_exception", why);
        let o = body.as_object().ok_or_else(|| wrong("[painless_execute_request] Expected START_OBJECT".into()))?;
        if let Some(k) = o.keys().find(|k| !["script", "context", "context_setup"].contains(&k.as_str())) { return Err(wrong(format!("[painless_execute_request] unknown field [{k}]"))) }
        let script = o.get("script").ok_or_else(|| EsError::bad("Required [script]"))?;
        if !script.is_object() { return Err(wrong(format!("[painless_execute_request] script doesn't support values of type: {}", crate::error::token(script)))) }
        let name = o.get("context").and_then(Value::as_str).unwrap_or("painless_test");
        let context = Context::named(name).filter(|c| matches!(c, Context::Test | Context::Filter | Context::Score | Context::Emit(_))).ok_or_else(|| EsError::new(400, "unsupported_operation_exception", format!("unsupported script context name [{name}]")))?;
        if context == Context::Test { return Response::ok(json!({"result": Runner::new(&Script::parse(script, context)?, None).run(0.0, &[])?.to_string()})) }
        let needs = |what: &str| EsError::new(400, "action_request_validation_exception", format!("Validation Failed: 1: {what} is a required parameter for current context;"));
        let setup = o.get("context_setup").and_then(Value::as_object).ok_or_else(|| needs("context_setup"))?;
        if let Some(k) = setup.keys().find(|k| !["index", "document", "query", "xcontent_type"].contains(&k.as_str())) { return Err(wrong(format!("[execute_script_context] unknown field [{k}]"))) }
        let index = setup.get("index").and_then(Value::as_str).ok_or_else(|| needs("index"))?;
        let doc = setup.get("document").ok_or_else(|| needs("document"))?;
        let mapping = self.one(who, index, Need::Read)?.0.ix.mapping();
        let script = Script::parse(script, context)?.counted();
        let result = Mutex::new(Value::Null);
        // An index with only that record, which is gone again after this.
        let _one_at_a_time = self.creating.lock().unwrap();
        Index::try_out(&self.root, index, &mapping, &|ix| {
            let mut w = ix.begin()?;
            w.put("_id", doc, OpType::Index, How { routing: Some("_id"), ..How::default() })?;
            w.finish(true)?;
            let score = match setup.get("query") { None => 0.0, Some(q) => search::first_score(&Frozen::new(ix.clone(), None, None)?, q)?.ok_or_else(|| EsError::bad("The provided query did not match the sample document"))? };
            let run = Runner::new(&script, Some(Records::new(ix, &mapping, &ix.searcher(), 0, None)));
            let v = run.at(0, f64::from(score), &[])?;
            *result.lock().unwrap() = match context { Context::Emit("composite") => parts(&run.emitted())?, Context::Emit(ty) => { let mut all = run.emitted(); if ty == "boolean" { all.sort_by_key(|v| matches!(v, V::Bool(true))) } Value::Array(all.iter().map(|v| emitted(ty, v)).collect::<Res<_>>()?) } _ => shown(&v)? };
            Ok(())
        })?;
        Response::ok(json!({"result": result.into_inner().unwrap()}))
    }
}
fn inexact(n: &Value) -> EsError { EsError::bad(format!("[rest_total_hits_as_int] cannot be used if the tracking of total hits is not accurate, got {n}")) }
/// What a script gave for each part of a composite field.
fn parts(all: &[V]) -> Res<Value> {
    let mut out = json!({});
    let mut add = |k: &V, v: &V| -> Res<()> { let k = format!("composite_field.{k}"); if out.get(&k).is_none() { out[&k] = json!([]) } out[&k].as_array_mut().expect("it's a list").push(crate::scripts::written(v)?); Ok(()) };
    for v in all { match v { V::List(l) => { let l = l.all.borrow(); add(&l[0], &l[1])? } V::Map(m) => for (k, v) in m.pairs() { add(&k, &v)? }, _ => {} } }
    Ok(out)
}
/// What a script gave for a field of this type.
fn emitted(ty: &str, v: &V) -> Res<Value> {
    Ok(match (ty, v) {
        ("date", V::Long(ms)) => json!(crate::dates::show(*ms, 0, &crate::dates::default_formats())),
        ("ip", V::Str(s)) => json!(crate::ip::show(crate::ip::parse(s)?)),
        ("geo_point", V::Obj(o)) if let Obj::Point(p) = &**o => json!({"coordinates": [p.lon, p.lat], "type": "Point"}),
        _ => shown(v)?,
    })
}
