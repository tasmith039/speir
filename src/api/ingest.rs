//! Ingest pipelines over the API, `/_ingest`, and what's written going through them: first the one the request names or the
//! index has by default, then the index's final one.
use super::*;
use crate::ingest::{Document, Env, Incoming, pipelines};
use crate::index::Change;
use crate::painless::V;

/// A record on its way in, as far as pipelines can change it.
pub(super) struct Coming {
    /// The index as the request has it, which can be an alias.
    pub index: String, pub id: Option<String>, pub routing: Option<String>, pub body: Value,
    /// The version it's to have, or -3 for any and -4 for one that isn't there yet.
    pub at: i64, pub version: Option<(u64, bool)>, pub if_seq: Option<(u64, u64)>,
    /// The pipeline that the request names.
    pub asked: Option<String>,
}
impl Coming {
    pub fn how<'a>(&'a self, to: &'a Target) -> Res<How<'a>> { Ok(How { routing: to.routed(self.routing.as_deref())?, if_seq: self.if_seq, version: self.version }) }
}
/// The pipelines of an index.
#[derive(Clone, Default)]
struct Own { first: Option<String>, last: Option<String> }

/// The answer about a record that a pipeline dropped.
pub(super) fn dropped(index: &str, id: Option<&str>, at: i64) -> Value { json!({"_index": index, "_id": id.unwrap_or("auto-generated"), "_version": at, "result": "noop", "_shards": {"total": 0, "successful": 0, "failed": 0}, "_seq_no": -2, "_primary_term": 0}) }

impl Engine {
    /// The pipelines that an index has, or would have when it's made.
    fn pipelines_of(&self, index: &str) -> Own {
        let names = self.names();
        let ix = names.written_by(index);
        let of = |s: &Value| { let one = |k: &str| s[k].as_str().filter(|p| *p != "_none").map(str::to_string); Own { first: one("default_pipeline"), last: one("final_pipeline") } };
        if let Some(ix) = ix { return of(&ix.mapping().settings) }
        let made = self.templates.read().unwrap().made(index, &json!({}), true);
        made.and_then(|m| crate::mapping::normalise_settings(Some(&m.settings))).map_or_else(|_| Own::default(), |s| of(&s))
    }
    /// The pipelines that a record goes through, or nothing when there are none.
    fn way(&self, c: &Coming, own: &Own) -> Option<Own> {
        let own = Own { first: match c.asked.as_deref() { Some("_none") => None, Some(p) => Some(p.into()), None => own.first.clone() }, last: own.last.clone() };
        (own.first.is_some() || own.last.is_some()).then_some(own)
    }
    pub(super) fn has_pipelines(&self, index: &str) -> bool { let own = self.pipelines_of(index); own.first.is_some() || own.last.is_some() }

    /// Take records through their pipelines. It says of each whether it's still to be written, or `None` when there was no
    /// pipeline for it. Nothing is locked meanwhile, as a program outside of Speir can be slow.
    pub(super) fn ingest(&self, who: &Access, all: &mut [&mut Coming]) -> Vec<Option<Res<bool>>> {
        let env = Env::new(&self.processors);
        let mut known: HashMap<String, Own> = HashMap::new();
        let mut own = |i: &str| known.entry(i.into()).or_insert_with(|| self.pipelines_of(i)).clone();
        let mut ways: Vec<Option<Own>> = all.iter().map(|c| self.way(c, &own(&c.index))).collect();
        let mut out: Vec<Option<Res<bool>>> = all.iter().zip(&ways).map(|(c, w)| w.as_ref().map(|_| who.to(&c.index, Need::Write).map(|_| true))).collect();
        // Programs outside of Speir get many at once.
        let mut outside: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
        for (n, w) in ways.iter_mut().enumerate() { if let Some(w) = w && matches!(out[n], Some(Ok(_))) && let Some(p) = w.first.take_if(|p| env.outside(p)) { outside.entry((p, all[n].index.clone())).or_default().push(n) } }
        for ((name, index), which) in outside {
            for n in &which { if all[*n].id.is_none() { all[*n].id = Some(self.new_id()) } }
            let index = self.names().written_by(&index).map_or(index.clone(), |ix| ix.name.clone());
            let docs: Vec<Incoming> = which.iter().map(|n| Incoming { index: &index, id: all[*n].id.as_deref().unwrap_or_default(), source: &all[*n].body }).collect();
            let done = self.processors.run(&name, &docs);
            for (n, done) in which.into_iter().zip(done) { match done { Ok(v) => all[n].body = v, Err(e) => out[n] = Some(Err(e)) } }
        }
        for (n, w) in ways.into_iter().enumerate() {
            let (Some(w), Some(Ok(_))) = (w, &out[n]) else { continue };
            if w.first.is_none() && w.last.is_none() { continue }
            out[n] = Some(self.one_through(&env, all[n], w, &mut own));
        }
        out
    }
    fn one_through(&self, env: &Env, c: &mut Coming, way: Own, own: &mut dyn FnMut(&str) -> Own) -> Res<bool> {
        let text = |t: &Option<String>| t.as_ref().map_or(V::Null, V::text);
        let kind = match c.version { None => "internal", Some((_, false)) => "external", Some((_, true)) => "external_gte" };
        let mut about = vec![("_index", V::text(&c.index)), ("_id", text(&c.id)), ("_version", V::Long(c.at)), ("_version_type", V::text(kind))];
        if c.routing.is_some() { about.push(("_routing", text(&c.routing))) }
        let d = Document::new(&c.body, about);
        let place = |d: &Document| d.about("_index").map(|v| v.to_string()).ok_or_else(|| EsError::bad("a pipeline has set [_index] to null"));
        let run = |p: &str| -> Res<bool> {
            let index = place(&d)?;
            env.run(p, &d).and_then(|kept| d.sound().map(|()| kept)).map_err(|e| if e.reason != crate::ingest::processors::LOOPED { e } else { EsError::bad(format!("Failed to generate the source document for ingest pipeline [{p}] for document [{index}/{}]", c.id.as_deref().unwrap_or("null"))).with(json!({"caused_by": {"type": e.kind, "reason": e.reason}})) })
        };
        let mut last = way.last;
        if let Some(p) = &way.first {
            if !run(p)? { return Ok(false) }
            let now = place(&d)?;
            if now != c.index { check_index_name(&now)?; last = own(&now).last }
        }
        if let Some(p) = &last {
            let before = place(&d)?;
            if !run(p)? { return Ok(false) }
            let now = place(&d)?;
            if now != before { return Err(EsError::new(500, "illegal_state_exception", format!("final pipeline [{p}] can't change the target index (from [{before}] to [{now}]) for document [{}]", d.about("_id").map_or_else(|| "null".into(), |v| v.to_string())))) }
        }
        let number = |k: &str| d.about(k).and_then(|v| v.long().ok());
        let (at, kind) = (number("_version").unwrap_or(-3), d.about("_version_type").map_or_else(|| "internal".into(), |v| v.to_string()));
        if kind != "internal" { c.version = Some((u64::try_from(at).map_err(|_| EsError::new(400, "action_request_validation_exception", format!("Validation Failed: 1: illegal version value [{at}] for version type [{}];", kind.to_uppercase())))?, kind == "external_gte")) }
        else if at != c.at { return Err(EsError::unsupported("a pipeline that sets [_version] with the [_version_type] [internal]; use [_if_seq_no] and [_if_primary_term]")) }
        else { c.version = None }
        if d.about("_dynamic_templates").is_some() { return Err(EsError::unsupported("[_dynamic_templates] in pipelines")) }
        if let (Some(s), Some(t)) = (number("_if_seq_no"), number("_if_primary_term")) { let own = |n| u64::try_from(n).map_err(|_| EsError::bad("sequence numbers must be non negative")); c.if_seq = Some((own(s)?, own(t)?)) }
        (c.index, c.id, c.routing) = (place(&d)?, d.about("_id").map(|v| v.to_string()), d.about("_routing").map(|v| v.to_string()));
        c.body = d.source()?;
        Ok(true)
    }

    /// An `_update` of an index with pipelines. They get the record as it is after the change, and what they make of it is
    /// only written when the record is still what it was.
    pub(super) fn updated(&self, who: &Access, name: &str, id: &str, body: &Value, shown: Option<&Shown>, p: &Params) -> Res<Response> {
        const TRIES: usize = 10;
        for n in 1.. {
            let to = self.target(who, name, true, p.flag("require_alias")?)?;
            let how = p.how(&to)?;
            let mut w = to.ix.begin()?;
            let new = w.change(id, body, how)?;
            let (source, routing, seq) = match new {
                Change::Put { source, routing, seq } => (source, routing, seq),
                other => {
                    let done = w.carry_out(id, other, how)?;
                    let mut out = written(&to.ix.name, &done, p);
                    if let Some(s) = shown { out["get"] = s.after(id, &done, &w, &to.ix.mapping())? }
                    w.finish(p.refresh()?)?;
                    return Response::with(write_status(&done), out)
                }
            };
            drop(w);
            let get = |seq: Option<u64>| -> Res<Option<Value>> { shown.map(|s| { let mut v = s.embed(id, Some(Found { version: 1, seq: seq.unwrap_or(0), source: source.clone(), whole: None, routing: None }), &to.ix.mapping())?; if seq.is_none() { for k in ["_seq_no", "_primary_term"] { v.as_object_mut().map(|o| o.shift_remove(k)); } } Ok(v) }).transpose() };
            let mut c = Coming { index: name.into(), id: Some(id.into()), routing, body: source.clone(), at: if seq.is_some() { -3 } else { -4 }, version: None, if_seq: None, asked: None };
            if self.ingest(who, &mut [&mut c]).remove(0).unwrap_or(Ok(true))? {
                let moved = c.index != name || c.id.as_deref() != Some(id);
                let id = c.id.clone().unwrap_or_else(|| self.new_id());
                let to = self.target(who, &c.index, true, p.flag("require_alias")?)?;
                let how = How { if_seq: c.if_seq.or(seq.map(|s| (s, 1))), ..c.how(&to)? };
                let mut w = to.ix.begin()?;
                let done = match w.put(&id, &c.body, if seq.is_some() { OpType::Index } else { OpType::Create }, how) {
                    Err(e) if e.kind == "version_conflict_engine_exception" && !moved && c.if_seq.is_none() && n < TRIES && w.get(&id)?.map(|f| f.seq) != seq => continue,
                    done => done?,
                };
                let mut out = written(&to.ix.name, &done, p);
                if let Some(g) = get(Some(done.seq))? { out["get"] = g }
                w.finish(p.refresh()?)?;
                return Response::with(write_status(&done), out)
            }
            let mut out = dropped(name, Some(id), c.at);
            if let Some(g) = get(None)? { out["get"] = g }
            return Response::ok(out)
        }
        unreachable!("it has ended by the last try")
    }

    pub(super) fn pipelines(&self, m: &str, rest: &[&str], r: &Request, p: &Params, path: &str) -> Res<Response> {
        r.who.everything("use _ingest")?;
        let need = || if r.body.is_empty() { Err(EsError::new(400, "parse_exception", "request body or source parameter is required")) } else { json_body(&r.body) };
        match (m, rest) {
            ("GET", ["processor", "grok"]) => {
                p.check(path, &["ecs_compatibility", "s"])?;
                let ecs = p.get("ecs_compatibility").unwrap_or("disabled");
                if !["disabled", "v1"].contains(&ecs) { return Err(EsError::bad(format!("unsupported ECS compatibility mode [{ecs}]"))) }
                let mut all: Vec<(String, Value)> = crate::ingest::known(ecs).iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                if p.flag("s")? { all.sort_by(|a, b| a.0.cmp(&b.0)) }
                Response::ok(json!({"patterns": all.into_iter().collect::<Map<_, _>>()}))
            }
            ("GET" | "POST", ["pipeline", id @ .., "_simulate"]) if id.len() < 2 => { p.check(path, &["verbose"])?; Response::ok(pipelines::simulate(&self.processors, id.first().copied(), &need()?, p.flag("verbose")?)?) }
            ("GET", ["pipeline", id @ ..]) if id.len() < 2 => {
                p.check(path, &["summary"])?;
                let mut all = pipelines::show(id.first().copied(), p.flag("summary")?, p.flag("human")?);
                for n in self.processors.names().filter(|n| id.first().is_none_or(|i| i.split(',').any(|i| crate::keys::matches(i, n)))) { all.entry(n).or_insert_with(|| json!({"description": "Set with SPEIR_PROCESSORS when Speir starts", "processors": [], "name": n})); }
                let missing = id.first().is_some_and(|i| all.is_empty() && *i != "*");
                Response::with(if missing { 404 } else { 200 }, Value::Object(all))
            }
            ("PUT", ["pipeline", id]) => {
                p.check(path, &["if_version"])?;
                let body = need()?;
                if self.processors.check(id).is_ok() { return Err(EsError::bad(format!("[{id}] is a processor that's set with SPEIR_PROCESSORS when Speir starts, so there can't be a pipeline with that name"))) }
                let version = p.get("if_version").map(|v| v.parse::<i32>().map_err(|_| EsError::bad(format!("invalid value [{v}] specified for [if_version]. must be an integer value")))).transpose()?;
                pipelines::put(&self.root, id, body, version)?;
                Response::ok(json!({"acknowledged": true}))
            }
            ("DELETE", ["pipeline", id]) => {
                p.check(path, &[])?;
                if self.processors.check(id).is_ok() { return Err(EsError::unsupported("deleting processors over the API; they are set with SPEIR_PROCESSORS when it starts")) }
                let used = |id: &str| {
                    for (k, what) in [("default_pipeline", "default"), ("final_pipeline", "final")] {
                        let by: Vec<String> = self.each().iter().filter(|ix| ix.mapping().settings[k] == id).map(|ix| ix.name.clone()).collect();
                        if !by.is_empty() { return Err(EsError::bad(format!("pipeline [{id}] cannot be deleted because it is the {what} pipeline for {} index(es) including [{}]", by.len(), by.iter().take(3).cloned().collect::<Vec<_>>().join(",")))) }
                    }
                    Ok(())
                };
                pipelines::delete(&self.root, id, used)?;
                Response::ok(json!({"acknowledged": true}))
            }
            _ => Err(EsError::unsupported(format!("{m} {path}"))),
        }
    }
}
