//! `_explain`: the score each part of a query gives a record. The numbers are Elasticsearch's; the words aren't.
use crate::error::Res;
use crate::fields::single;
use crate::query::Ctx;
use crate::search::scores;
use serde_json::{Value, json};
use tantivy::DocAddress;

/// Whether the record matched, by its explanation.
pub fn matched(e: &Value) -> bool { !e["description"].as_str().is_some_and(|d| d.starts_with("doesn't match")) }

pub fn explain(ctx: &Ctx, query: &Value, at: DocAddress) -> Res<Value> {
    // The parts have been counted already, and their names aren't asked for here.
    let mut own = Ctx::new(ctx.index, ctx.mapping, ctx.searcher, ctx.only);
    own.around = ctx.around.clone();
    let score = scores(ctx.searcher, &*own.query(query)?, &[at], true)?[0];
    own.check_failed()?;
    // What a [knn] beside the query found has a name that nobody can type.
    let mut text = query.to_string().replace(&json!(crate::near::FOUND).to_string(), "\"knn\"");
    if text.chars().count() > 200 { text = text.chars().take(200).chain(['…']).collect() }
    let Some(score) = score else { return Ok(json!({"value": 0.0, "description": format!("doesn't match {text}"), "details": []})) };
    let (name, body) = query.as_object().and_then(|o| o.iter().next()).expect("checked while building the query");
    let list = |k: &str| match body.get(k) { Some(Value::Array(a)) => a.clone(), Some(q @ Value::Object(_)) => vec![q.clone()], _ => vec![] };
    let (what, parts) = match name.as_str() {
        "bool" => ("sum of", [list("must"), list("should")].concat()),
        "dis_max" => ("the best of", list("queries")),
        "function_score" => ("functions on", list("query")),
        "boosting" => ("the positive part of", list("positive")),
        _ => return Ok(json!({"value": single(score), "description": format!("score of {text}"), "details": []})),
    };
    let mut details = vec![];
    for p in parts { let e = explain(ctx, &p, at)?; if matched(&e) { details.push(e) } }
    let boost = body.get("boost").map_or(String::new(), |b| format!(", times the boost of {b}"));
    Ok(json!({"value": single(score), "description": format!("{what} these parts{boost}"), "details": details}))
}
