//! `suggest`: words near the ones that were typed, for a "did you mean". What completes a text is in complete.rs.
//!
//! Which words are offered, and in what order, follows Apache Lucene's DirectSpellChecker (see NOTICE).
use crate::analysis::tokens;
use crate::complete::{Complete, option};
use crate::error::{EsError, Res};
use crate::fields::single;
use crate::mapping::{Kind, Type};
use crate::query::{Ctx, Opts};
use serde_json::{Map, Value, json};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};
use tantivy::DocAddress;

/// Everything that was asked for, by name. `hits` says what there is to show of some records. With `more` to come from
/// other indexes, `merge` still has to choose between them.
pub fn run(ctx: &Ctx, v: &Value, more: bool, hits: &dyn Fn(&[DocAddress]) -> Res<Vec<Value>>) -> Res<Map<String, Value>> {
    let o = v.as_object().ok_or_else(|| EsError::parse("[suggest] must be an object"))?;
    let string = |v: &Value| match v { Value::String(s) => Ok(s.clone()), Value::Number(_) | Value::Bool(_) => Ok(v.to_string()), _ => Err(EsError::parse("[text] in [suggest] must be a string")) };
    let shared = o.get("text").map(string).transpose()?;
    let mut out = Map::new();
    for (name, body) in o.iter().filter(|(k, _)| *k != "text") {
        let body = body.as_object().ok_or_else(|| EsError::parse(format!("[suggest] doesn't support [{name}]")))?;
        let mut kind = None;
        for (k, v) in body {
            match k.as_str() {
                "text" | "prefix" | "regex" => {}
                "term" | "completion" => kind = Some((k, v.as_object().ok_or_else(|| EsError::parse(format!("[{k}] in [suggest] must be an object")))?)),
                "phrase" => return Err(EsError::unsupported("the [phrase] suggester; it has [term] and [completion]")),
                _ => return Err(EsError::parse(format!("unknown field [{k}] in suggestion [{name}]"))),
            }
        }
        let own = |k: &str| body.get(k).map(string).transpose();
        let (text, prefix, regex) = (own("text")?, own("prefix")?, own("regex")?);
        let shown = text.clone().or(prefix.clone()).or(regex.clone()).or(shared.clone());
        let Some((kind, options)) = kind else { return Err(EsError::new(400, "parse_exception", "missing suggestion object")) };
        let near = if kind == "term" { Ok(Near::parse(options)?) } else { Err(Complete::parse(options)?) };
        let shown = shown.ok_or_else(|| EsError::bad("The required text option is missing"))?;
        out.insert(name.clone(), match near {
            Ok(near) => near.suggest(ctx, &shown, more)?,
            Err(complete) => {
                let (start, regex) = match prefix.or(text) { Some(t) => (t, false), None => regex.map_or_else(|| (shown.clone(), false), |r| (r, true)) };
                let found = complete.find(ctx, &start, regex)?;
                let options: Vec<Value> = found.iter().zip(hits(&found.iter().map(|f| f.at).collect::<Vec<_>>())?).map(|(f, h)| option(f, h)).collect();
                json!([{"text": shown, "offset": 0, "length": shown.encode_utf16().count(), "options": options}])
            }
        });
    }
    Ok(out)
}

/// One answer to `asked` from those that several indexes gave.
pub fn merge(asked: &Value, mut found: Vec<Map<String, Value>>) -> Res<Map<String, Value>> {
    if found.len() < 2 { return Ok(found.pop().unwrap_or_default()) }
    let mut out = found.remove(0);
    for (name, entries) in &mut out {
        let entries = entries.as_array_mut().expect("a suggestion is a list");
        for other in &mut found {
            let other = match other[name].take() { Value::Array(a) => a, _ => vec![] };
            if other.len() != entries.len() || other.iter().zip(&*entries).any(|(a, b)| a["text"] != b["text"]) { return Err(EsError::new(500, "illegal_state_exception", "Can't merge suggest result, this might be caused by suggest calls across multiple indices with different analysis chains.")) }
            for (entry, mut other) in entries.iter_mut().zip(other) { if let (Some(all), Value::Array(more)) = (entry["options"].as_array_mut(), other["options"].take()) { all.extend(more) } }
        }
        let parsed = |k: &str| asked[name][k].as_object();
        for entry in entries {
            let options = entry["options"].as_array_mut().expect("it has options");
            if let Some(near) = parsed("term").map(Near::parse).transpose()? {
                let mut words: BTreeMap<String, Value> = BTreeMap::new();
                for o in options.drain(..) {
                    let word = o["text"].as_str().unwrap_or_default().to_string();
                    match words.get_mut(&word) { None => { words.insert(word, o); } Some(same) => same["freq"] = json!(same["freq"].as_u64().unwrap_or(0) + o["freq"].as_u64().unwrap_or(0)) }
                }
                options.extend(words.into_values());
                let of = |o: &Value| (o["score"].as_f64().unwrap_or(0.0) as f32, o["freq"].as_u64().unwrap_or(0));
                options.sort_by(|a, b| { let ((sa, ca), (sb, cb)) = (of(a), of(b)); near.order((sa, ca, a["text"].as_str().unwrap_or_default()), (sb, cb, b["text"].as_str().unwrap_or_default())) });
                options.truncate(near.size);
            } else if let Some(complete) = parsed("completion").map(Complete::parse).transpose()? {
                let score = |o: &Value| o["_score"].as_f64().unwrap_or(0.0);
                options.sort_by(|a, b| score(b).total_cmp(&score(a)).then_with(|| a["text"].as_str().cmp(&b["text"].as_str())));
                if complete.unique { let mut seen = HashSet::new(); options.retain(|o| seen.insert(o["text"].to_string())) }
                options.truncate(complete.size);
            }
        }
    }
    Ok(out)
}

pub fn number<T: std::str::FromStr + 'static>(o: &Opts, k: &str, default: T) -> Res<T> {
    let Some(v) = o.get(k) else { return Ok(default) };
    let s = v.as_str().map_or_else(|| v.to_string(), str::to_string);
    s.parse().map_err(|_| EsError::parse(format!("[{k}] in [suggest] can't be [{s}]")))
}

/// What a `term` suggestion looks for.
struct Near { field: String, analyzer: Option<String>, size: usize, kept: usize, by_count: bool, mode: Mode, edits: u8, prefix: usize, shortest: usize, inspections: usize, least: f32, most: f32, accuracy: f32 }
#[derive(PartialEq)]
enum Mode { Missing, Popular, Always }
struct Found { word: String, score: f32, count: u64 }

impl Near {
    fn parse(o: &Opts) -> Res<Self> {
        const KEYS: [&str; 15] = ["field", "analyzer", "size", "shard_size", "sort", "suggest_mode", "max_edits", "prefix_length", "min_word_length", "max_inspections", "min_doc_freq", "max_term_freq", "accuracy", "string_distance", "lowercase_terms"];
        if let Some(k) = o.keys().find(|k| !KEYS.contains(&k.as_str()) || *k == "lowercase_terms") { return Err(EsError::parse(format!("suggester[term] doesn't support field [{k}]"))) }
        let choice = |k: &str, d: &str| o.get(k).map_or(Some(d.to_string()), |v| Some(v.as_str()?.to_lowercase())).unwrap_or_default();
        let positive = |k: &str, d: usize| match number(o, k, d)? { 0 => Err(EsError::bad(format!("{k} must be positive"))), n => Ok(n) };
        let not_negative = |k: &str, d: f32| match number(o, k, d)? { n if n >= 0.0 => Ok(n), _ => Err(EsError::bad(format!("{k} must be positive"))) };
        let size = positive("size", 5)?;
        let near = Near {
            field: o.get("field").and_then(Value::as_str).filter(|f| !f.is_empty()).ok_or_else(|| EsError::new(400, "parse_exception", "the required field option [field] is missing"))?.into(),
            analyzer: o.get("analyzer").map(|a| a.as_str().map(str::to_string).ok_or_else(|| EsError::parse("[analyzer] must be a name"))).transpose()?,
            size,
            kept: positive("shard_size", size.max(5))?,
            by_count: match choice("sort", "score").as_str() { "score" => false, "frequency" => true, other => return Err(EsError::bad(format!("[sort] in [suggest] can't be [{other}]"))) },
            mode: match choice("suggest_mode", "missing").as_str() { "missing" => Mode::Missing, "popular" => Mode::Popular, "always" => Mode::Always, other => return Err(EsError::bad(format!("[suggest_mode] can't be [{other}]"))) },
            edits: match number(o, "max_edits", 2)? { n @ 1..=2 => n, _ => return Err(EsError::bad("maxEdits must be between 1 and 2")) },
            prefix: number(o, "prefix_length", 1)?,
            shortest: positive("min_word_length", 4)?,
            inspections: number(o, "max_inspections", 5)?,
            least: not_negative("min_doc_freq", 0.0)?,
            most: not_negative("max_term_freq", 0.01)?,
            accuracy: number(o, "accuracy", 0.5)?,
        };
        for (k, n) in [("min_doc_freq", near.least), ("max_term_freq", near.most)] { if n > 1.0 && n.fract() != 0.0 { return Err(EsError::bad(format!("if {k} is greater than 1, it must not be a fraction"))) } }
        match choice("string_distance", "internal").as_str() {
            "internal" => Ok(near),
            other => Err(EsError::unsupported(format!("[string_distance: {other}]; it has [internal]"))),
        }
    }

    /// For each word of the text, the words that might have been meant.
    fn suggest(&self, ctx: &Ctx, text: &str, more: bool) -> Res<Value> {
        let f = ctx.mapping.field(&self.field).ok_or_else(|| EsError::bad(format!("no mapping found for field [{}]", self.field)).alone())?;
        if f.key.is_some() { return Err(EsError::unsupported(format!("suggestions from [{}], a key of a [flattened] field", self.field))) }
        let analyzer = match (&self.analyzer, &f.ty) {
            (Some(a), _) => Some(ctx.mapping.analyzers.get(a).map_err(|_| EsError::bad(format!("analyzer [{a}] doesn't exists")))?),
            (None, Type::Text { search_analyzer, .. }) => Some(ctx.mapping.analyzers.get(search_analyzer)?),
            _ => None,
        };
        let units = |s: &str| s.encode_utf16().count();
        // Whatever isn't text is one word, as long as there is any.
        let words: Vec<(String, usize, usize)> = match analyzer {
            Some(a) => tokens(&a, text).into_iter().map(|t| (t.text, units(&text[..t.offset_from]), units(&text[t.offset_from..t.offset_to]))).collect(),
            None if text.is_empty() => vec![],
            None => vec![(ctx.normal(&f, text), 0, units(text))],
        };
        let words = words.into_iter().map(|(word, offset, length)| {
            let mut found = if f.indexed && matches!(f.kind(), Kind::Text | Kind::Keyword) { self.near(ctx, &f, &word)? } else { vec![] };
            found.truncate(if more { self.kept } else { self.kept.min(self.size) });
            Ok(json!({"text": word, "offset": offset, "length": length, "options": found.into_iter().map(|o| json!({"text": o.word, "score": single(o.score), "freq": o.count})).collect::<Vec<_>>()}))
        });
        Ok(Value::Array(words.collect::<Res<_>>()?))
    }

    /// The best words near one, at most as many as are looked into.
    fn near(&self, ctx: &Ctx, f: &crate::mapping::FieldDef, word: &str) -> Res<Vec<Found>> {
        let letters = word.chars().count();
        if letters < self.shortest { return Ok(vec![]) }
        let count = ctx.word_count(f, word)?;
        if self.mode == Mode::Missing && count > 0 { return Ok(vec![]) }
        // Elasticsearch counts nested objects as records here.
        let of_all = |share: f32| -> Res<f32> { Ok(share * if share > 0.0 && share < 1.0 { ctx.objects()? as f32 } else { 0.0 }) };
        let too_many = if self.most >= 1.0 { self.most as u64 } else { of_all(self.most)?.ceil() as u64 };
        if count > too_many { return Ok(vec![]) }
        let floor = if self.mode == Mode::Popular { count as i64 } else { 0 };
        let floor = floor.max(if self.least >= 1.0 { self.least as i64 } else if self.least > 0.0 { of_all(self.least)? as i64 - 1 } else { 0 });
        let most = self.kept * self.inspections;
        let look = |edits: u8| -> Res<Vec<Found>> {
            let mut found: Vec<Found> = ctx.near(f, word, edits, self.prefix.max(edits as usize - 1), true)?.into_iter()
                .filter(|(w, (_, count))| w != word && *count as i64 > floor)
                .map(|(w, (edits, count))| Found { score: 1.0 - edits as f32 / letters.min(w.chars().count()) as f32, word: w, count })
                .filter(|o| o.score >= self.accuracy).collect();
            found.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.word.cmp(&b.word)));
            found.truncate(most);
            Ok(found)
        };
        let mut found = look(1)?;
        if self.edits > 1 && found.len() < most {
            let mut all: BTreeMap<String, Found> = found.into_iter().map(|o| (o.word.clone(), o)).collect();
            for o in look(self.edits)? { all.entry(o.word.clone()).or_insert(o); }
            found = all.into_values().collect();
        }
        found.sort_by(|a, b| self.order((a.score, a.count, &a.word), (b.score, b.count, &b.word)));
        Ok(found)
    }
    fn order(&self, a: (f32, u64, &str), b: (f32, u64, &str)) -> Ordering {
        let (score, count) = (b.0.total_cmp(&a.0), b.1.cmp(&a.1));
        if self.by_count { count.then(score) } else { score.then(count) }.then_with(|| a.2.cmp(b.2))
    }
}
