//! Names: which indexes `logs-*`, `a,b` or an alias stand for, and the requests that change aliases.
use super::cluster::{Cell, Column, Table};
use super::*;
use crate::index::write_atomically;
use crate::search::glob;
use std::collections::{BTreeSet, HashMap};

/// What an alias says about one of its indexes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Alias { filter: Option<Value>, index_routing: Option<String>, search_routing: Option<String>, write: Option<bool>, hidden: Option<bool> }

/// Every index and every alias, at one moment.
#[derive(Clone, Default)]
pub struct Names {
    pub indexes: BTreeMap<String, Arc<Index>>,
    /// By the name of the alias and that of the index.
    aliases: BTreeMap<String, BTreeMap<String, Alias>>,
}

impl Alias {
    const KEYS: [&str; 5] = ["filter", "routing", "index_routing", "search_routing", "is_write_index"];
    pub fn parse(o: &Map<String, Value>) -> Res<Self> {
        let text = |k: &str| match o.get(k) { None | Some(Value::Null) => Ok(None), Some(Value::String(s)) => Ok(Some(s.clone())), Some(v @ Value::Number(_)) => Ok(Some(v.to_string())), _ => Err(EsError::bad(format!("[{k}] of an alias must be a string"))) };
        let flag = |k: &str| match o.get(k) { None | Some(Value::Null) => Ok(None), Some(Value::Bool(b)) => Ok(Some(*b)), Some(Value::String(s)) if s == "true" || s == "false" => Ok(Some(s == "true")), Some(v) => Err(EsError::bad(format!("Failed to parse value [{v}] as only [true] or [false] are allowed."))) };
        let filter = match o.get("filter") { None | Some(Value::Null) => None, Some(Value::Object(f)) if f.is_empty() => None, Some(f @ Value::Object(_)) => Some(f.clone()), _ => return Err(EsError::bad("[filter] of an alias must be an object")) };
        let both = text("routing")?;
        Ok(Alias { filter, index_routing: text("index_routing")?.or(both.clone()), search_routing: text("search_routing")?.or(both), write: flag("is_write_index")?, hidden: flag("is_hidden")? })
    }
    pub fn filters(&self) -> bool { self.filter.is_some() }
    pub fn show(&self) -> Value {
        let mut v = json!({});
        if let Some(f) = &self.filter { v["filter"] = f.clone() }
        for (k, r) in [("index_routing", &self.index_routing), ("search_routing", &self.search_routing)] { if let Some(r) = r { v[k] = json!(r) } }
        for (k, b) in [("is_write_index", self.write), ("is_hidden", self.hidden)] { if let Some(b) = b { v[k] = json!(b) } }
        v
    }
    /// Whether its filter means something for an index.
    pub fn check(&self, name: &str, ix: &Arc<Index>) -> Res<()> {
        let Some(f) = &self.filter else { return Ok(()) };
        if ix.is_closed() { return Err(EsError::new(500, "illegal_state_exception", format!("can't check the filter of alias [{name}] while index [{}] is closed", ix.name))) }
        let (mapping, searcher) = (ix.mapping(), ix.searcher());
        let checked = crate::query::Ctx::new(ix, &mapping, &searcher, None).query(f).map(|_| ());
        checked.map_err(|e| if e.kind == "unsupported_operation_exception" || e.reason.contains("Speir") { e } else { EsError::bad(format!("failed to parse filter for alias [{name}]: {}", e.reason)) })
    }
}

/// The aliases of an index that's being created, or in a template.
pub fn aliases(v: Option<&Value>) -> Res<BTreeMap<String, Alias>> {
    let Some(v) = v.filter(|v| !v.is_null()) else { return Ok(BTreeMap::new()) };
    v.as_object().ok_or_else(|| EsError::parse("[aliases] must be an object"))?.iter().map(|(name, v)| {
        let o = v.as_object().ok_or_else(|| EsError::parse(format!("alias [{name}] must be an object")))?;
        if let Some(k) = o.keys().find(|k| !Alias::KEYS.contains(&k.as_str()) && *k != "is_hidden") { return Err(EsError::bad(format!("Unknown field [{k}] in alias [{name}]"))) }
        check_alias_name(name)?;
        // Unlike with `_aliases`, text isn't good enough here.
        for (k, v) in o { match v {
            Value::String(s) if k.starts_with("is_") => return Err(EsError::bad(format!("Unsupported String type value [{s}] for field [{k}] in alias [{name}]"))),
            Value::Number(_) => return Err(EsError::bad(format!("Unknown token [VALUE_NUMBER] in alias [{name}]"))),
            _ => {}
        } }
        Ok((name.clone(), Alias::parse(o)?))
    }).collect()
}
fn check_alias_name(n: &str) -> Res<()> {
    let bad = |why: &str| Err(EsError::new(400, "invalid_alias_name_exception", format!("Invalid alias name [{n}]: {why}")));
    if n.is_empty() { return Err(EsError::bad("alias name is required")) }
    if n.chars().any(|c| c.is_control() || " \"*\\<|,>/?".contains(c)) { return bad("must not contain the following characters [' ','\"','*',',','/','<','>','?','\\','|']") }
    if n.contains(['#', ':']) { return bad("must not contain '#' or ':'") }
    if n.starts_with(['-', '_', '+']) { return bad("must not start with '_', '-', or '+'") }
    if n == "." || n == ".." { return bad("must not be '.' or '..'") }
    if n.len() > 255 { return bad("index name is too long") }
    Ok(())
}

impl Names {
    pub fn has(&self, name: &str) -> bool { self.indexes.contains_key(name) || self.aliases.contains_key(name) }
    pub fn is_alias(&self, name: &str) -> bool { self.aliases.contains_key(name) }
    /// The index that's written to by a name.
    pub(super) fn written_by(&self, name: &str) -> Option<&Arc<Index>> {
        let index = match self.aliases.get(name) { Some(a) => a.iter().find(|(_, a)| a.write == Some(true)).or_else(|| a.iter().next())?.0, None => name };
        self.indexes.get(index)
    }
    /// The indexes that a name stands for.
    pub(super) fn of(&self, name: &str) -> Vec<&Arc<Index>> {
        match self.aliases.get(name) { Some(a) => a.keys().filter_map(|i| self.indexes.get(i)).collect(), None => self.indexes.get(name).into_iter().collect() }
    }
    /// Every name that wildcards can match.
    pub fn all(&self) -> impl Iterator<Item = &String> { self.indexes.keys().chain(self.aliases.keys()) }
    /// Whether wildcards leave it out, unless they are asked not to.
    fn hidden(&self, name: &str) -> bool { self.indexes.get(name).is_some_and(|i| i.mapping().is_on("hidden")) || self.aliases.get(name).is_some_and(|a| a.values().any(|a| a.hidden == Some(true))) }
    fn aliases_of<'a>(&'a self, index: &'a str) -> impl Iterator<Item = (&'a String, &'a Alias)> { self.aliases.iter().filter_map(move |(name, a)| Some((name, a.get(index)?))) }
    pub fn add(&mut self, name: &str, index: &str, alias: Alias) -> Res<()> {
        if name == index { return Err(EsError::bad(format!("alias name [{name}] self-conflicts with index name"))) }
        if self.indexes.contains_key(name) { return Err(EsError::new(400, "invalid_alias_name_exception", format!("Invalid alias name [{name}]: an index, data stream, ESQL view, or ESQL dataset exists with the same name as the alias"))) }
        self.aliases.entry(name.into()).or_default().insert(index.into(), alias);
        Ok(())
    }
    fn forget(&mut self, index: &str) {
        self.indexes.remove(index);
        for a in self.aliases.values_mut() { a.remove(index); }
        self.aliases.retain(|_, a| !a.is_empty());
    }
    /// What has to be so for all of an alias's indexes together.
    pub fn check(&self) -> Res<()> {
        let wrong = |why: String| Err(EsError::new(500, "illegal_state_exception", why));
        let list = |l: Vec<&String>, by: &str| l.into_iter().cloned().collect::<Vec<_>>().join(by);
        for (name, a) in &self.aliases {
            let of = |f: &dyn Fn(&Alias) -> bool| a.iter().filter(|(_, a)| f(a)).map(|(i, _)| i).collect::<Vec<_>>();
            let write = of(&|a| a.write == Some(true));
            if write.len() > 1 { return wrong(format!("alias [{name}] has more than one write index [{}]", list(write, ","))) }
            let (hidden, not) = (of(&|a| a.hidden == Some(true)), of(&|a| a.hidden != Some(true)));
            if !hidden.is_empty() && !not.is_empty() { return wrong(format!("alias [{name}] has is_hidden set to true on indices [{}] but does not have is_hidden set to true on indices [{}]; alias must have the same is_hidden setting on all indices", list(hidden, ","), list(not, ","))) }
        }
        Ok(())
    }
}

/// `ignore_unavailable`, `allow_no_indices` and `expand_wildcards`.
#[derive(Clone, Copy)]
pub struct Options { ignore: bool, none_ok: bool, open: bool, closed: bool, hidden: bool, /** Whether a closed index will do. */ closed_ok: bool }
impl Options {
    /// `Err` is for a value that makes no sense.
    pub fn new(p: &Params) -> Res<Self> {
        let mut o = Options { ignore: p.flag("ignore_unavailable")?, none_ok: p.get("allow_no_indices").is_none() || p.flag("allow_no_indices")?, open: true, closed: false, hidden: false, closed_ok: false };
        if let Some(v) = p.get("expand_wildcards").filter(|v| !v.is_empty()) { o.expand(v)? }
        Ok(o)
    }
    fn expand(&mut self, v: &str) -> Res<()> {
        (self.open, self.closed, self.hidden) = (false, false, false);
        for v in v.split(',') { match v.trim() { "open" => self.open = true, "closed" => self.closed = true, "hidden" => self.hidden = true, "all" => (self.open, self.closed, self.hidden) = (true, true, true), "none" => (self.open, self.closed, self.hidden) = (false, false, false), v => return Err(EsError::bad(format!("No valid expand wildcard value [{v}]"))) } }
        Ok(())
    }
    /// The same, from the header of one of the searches in `_msearch`.
    pub fn header(mut self, h: &Value) -> Res<Self> {
        let flag = |k: &str, usual: bool| match &h[k] { Value::Null => Ok(usual), Value::Bool(b) => Ok(*b), Value::String(s) if s == "true" || s == "false" => Ok(s == "true"), v => Err(EsError::bad(format!("Failed to parse value [{v}] as only [true] or [false] are allowed."))) };
        (self.ignore, self.none_ok) = (flag("ignore_unavailable", self.ignore)?, flag("allow_no_indices", self.none_ok)?);
        match &h["expand_wildcards"] { Value::Null => {} Value::String(s) => self.expand(s)?, Value::Array(a) => self.expand(&a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(","))?, _ => return Err(EsError::bad("[expand_wildcards] must be text or a list")) }
        Ok(self)
    }
    /// Whatever isn't there or is closed doesn't matter.
    pub fn ignoring(self) -> Self { Options { ignore: true, none_ok: true, ..self } }
    pub fn closed_ok(self) -> Self { Options { closed_ok: true, ..self } }
    /// Unless the request says otherwise, wildcards find hidden indexes as well.
    pub fn with_hidden(self, p: &Params) -> Self { if p.get("expand_wildcards").is_some() { self } else { Options { hidden: true, ..self } } }
    /// Unless the request says otherwise, wildcards find closed indexes as well.
    pub fn with_closed(self, p: &Params) -> Self { if p.get("expand_wildcards").is_some() { self.closed_ok() } else { Options { closed: true, closed_ok: true, ..self } } }
}

fn invalid_name(name: &str, why: &str) -> EsError { let mut e = EsError::new(400, "invalid_index_name_exception", format!("Invalid index name [{name}], {why}")); e.index = Some(name.into()); e }
fn or(mut queries: Vec<Value>) -> Value { if queries.len() == 1 { queries.remove(0) } else { json!({"bool": {"should": queries, "minimum_should_match": 1}}) } }
fn both(a: Option<Value>, b: Option<Value>) -> Option<Value> { match (a, b) { (Some(a), Some(b)) => Some(json!({"bool": {"filter": [a, b]}})), (a, b) => a.or(b) } }

/// What an index is reached for: the records there that count, or an error for someone who may not do this.
type May<'a> = &'a dyn Fn(&str) -> Res<Option<Value>>;

impl Engine {
    pub fn names(&self) -> Arc<Names> { self.names.read().unwrap().clone() }

    /// The indexes that a request names, in the order of their names. Everything that can be about several goes through this.
    pub(super) fn reach(&self, expression: &str, o: Options, may: May) -> Res<Vec<View>> {
        let names = self.names();
        let mut parts: Vec<&str> = expression.split(',').filter(|p| !p.is_empty()).collect();
        if parts.is_empty() || parts == ["_all"] { parts = if o.open || o.closed || !o.none_ok { vec!["*"] } else { vec![] } }
        // An index counts when it's in the first. Which filters of aliases apply to it depends on the second: everything
        // that was named, with the aliases that wildcards match. As in Elasticsearch, `-` can leave them different.
        let (mut found, mut asked) = (BTreeSet::new(), BTreeSet::new());
        // Without wildcards, it takes one name away for each `-`, even when it was there twice.
        let (literal, mut times) = (!parts.iter().any(|p| p.contains('*')), HashMap::new());
        for p in parts {
            let (out, p) = (p.starts_with('-'), p.strip_prefix('-').unwrap_or(p));
            if out && !p.contains('*') {
                match times.get_mut(p) { Some(n) if literal && *n > 1 => *n -= 1, _ => { found.remove(p); asked.remove(p); times.remove(p); } }
                continue;
            }
            // For the filters, wildcards are always for what's open and not hidden, whatever the request asks for.
            for n in names.all().filter(|n| p.contains('*') && glob(p, n) && !names.hidden(n) && names.of(n).iter().any(|i| !i.is_closed()) && may(n).is_ok()) { if out { asked.remove(n); } else { asked.insert(n.clone()); } }
            if out && !(o.open || o.closed) { continue }
            if p.contains('*') && (o.open || o.closed) {
                let mut any = false;
                for name in names.all().filter(|n| glob(p, n) && (o.hidden || p.starts_with('.') && n.starts_with('.') || !names.hidden(n)) && may(n).is_ok()) {
                    for i in names.of(name) { if if i.is_closed() { o.closed } else { o.open } { any = true; if out { found.remove(&i.name); } else { found.insert(i.name.clone()); } } }
                }
                if !any && !o.none_ok { return Err(EsError::no_index(p)) }
            } else {
                if p.starts_with('_') { return Err(invalid_name(p, "must not start with '_'.")) }
                if p.starts_with('<') || p.contains(':') { return Err(EsError::unsupported(format!("date math and other clusters in index names ([{p}])"))) }
                match may(p) { Err(_) if o.ignore => continue, r => r? };
                if names.has(p) { found.insert(p.into()); asked.insert(p.into()); *times.entry(p).or_insert(0) += 1; } else if !o.ignore { return Err(EsError::no_index(p)) }
            }
        }
        let mut views: BTreeMap<String, View> = BTreeMap::new();
        for ix in found.iter().flat_map(|n| names.of(n)) {
            if views.contains_key(&ix.name) { continue }
            if !o.closed_ok && ix.is_closed() { if o.ignore { continue } ix.check_open()? }
            let mut via = vec![];
            for n in &asked { if *n == ix.name { via.push((may(n)?, None)) } else if let Some(a) = names.aliases.get(n).and_then(|a| a.get(&ix.name)) { via.push((may(n)?, a.filter.clone())) } }
            if via.is_empty() { via.push((may(&ix.name)?, None)) }
            let (only, filter) = if via.len() == 1 { via.remove(0) }
                else if via.iter().all(|(only, _)| only.is_none()) { (None, via.into_iter().map(|(_, f)| f).collect::<Option<Vec<_>>>().map(or)) }
                // What each name shows of it, together.
                else { (via.into_iter().map(|(only, f)| both(only, f)).collect::<Option<Vec<_>>>().map(or), None) };
            views.insert(ix.name.clone(), View { ix: ix.clone(), only, filter });
        }
        if views.is_empty() && !o.none_ok { return Err(EsError::no_index(expression)) }
        Ok(views.into_values().collect())
    }
    /// The same, for a request that whoever asks needs this for.
    pub(super) fn views(&self, who: &Access, expression: &str, need: Need, o: Options) -> Res<Vec<View>> { self.reach(expression, o, &|n| who.to(n, need)) }
    /// The indexes themselves, also closed ones that are named.
    pub(super) fn indexes(&self, who: &Access, expression: &str, need: Need, p: &Params) -> Res<Vec<Arc<Index>>> {
        Ok(self.views(who, expression, need, Options::new(p)?.closed_ok())?.into_iter().map(|v| v.ix).collect())
    }
    /// Those that a request names one by one, because it does something that wildcards are too dangerous for.
    pub(super) fn named(&self, who: &Access, expression: &str, p: &Params, aliases: bool) -> Res<Vec<Arc<Index>>> {
        if self.cluster().is("action.destructive_requires_name", true) && expression.split(',').any(|e| e == "_all" || !e.starts_with('-') && e.contains('*')) || expression.split(',').all(str::is_empty) { return Err(EsError::bad("Wildcard expressions or all indices are not allowed")) }
        let (names, o) = (self.names(), Options::new(p)?.closed_ok());
        let kept: Vec<&str> = expression.split(',').filter(|e| aliases || !o.ignore || !names.is_alias(e)).collect();
        if !aliases && let Some(a) = kept.iter().find(|e| names.is_alias(e)) { who.to(a, Need::Manage)?; return Err(is_alias(a)) }
        if kept.is_empty() { return Ok(vec![]) }
        self.indexes(who, &kept.join(","), Need::Manage, p)
    }

    /// The one index that a request about a single record means, and the routing its alias has.
    pub(super) fn one(&self, who: &Access, name: &str, need: Need) -> Res<(View, Option<String>)> {
        let only = who.to(name, need)?;
        if name.starts_with('<') || name.contains(':') { return Err(EsError::unsupported(format!("date math and other clusters in index names ([{name}])"))) }
        let names = self.names();
        match names.of(name).as_slice() {
            [] => Err(EsError::no_index(name)),
            [ix] => { let a = names.aliases.get(name).and_then(|a| a.get(&ix.name)); Ok((View { ix: (*ix).clone(), only, filter: a.and_then(|a| a.filter.clone()) }, a.and_then(|a| a.index_routing.clone()))) }
            several => Err(EsError::bad(format!("alias [{name}] has more than one index associated with it [{}], can't execute a single index op", several.iter().map(|i| i.name.as_str()).collect::<Vec<_>>().join(", ")))),
        }
    }
    /// Where a write goes. Elasticsearch creates an index on its first write.
    pub(super) fn target(&self, who: &Access, name: &str, create: bool, need_alias: bool) -> Res<Target> {
        who.to(name, Need::Write)?;
        let names = self.names();
        if let Some(a) = names.aliases.get(name) {
            let chosen = a.iter().find(|(_, a)| a.write == Some(true)).or_else(|| a.iter().next().filter(|(_, one)| a.len() == 1 && one.write != Some(false)));
            let Some((index, one)) = chosen else { return Err(EsError::bad(format!("no write index is defined for alias [{name}]. The write index may be explicitly disabled using is_write_index=false or the alias points to multiple indices without one being designated as a write index"))) };
            return Ok(Target { ix: names.indexes[index].clone(), alias: name.into(), routing: one.index_routing.clone() })
        }
        if need_alias { let mut e = EsError::no_index(name); e.reason = format!("no such index [{name}] and [require_alias] request flag is [true] and [{name}] is not an alias"); return Err(e) }
        let ix = match names.indexes.get(name) {
            Some(ix) => ix.clone(),
            None if create => { who.to(name, Need::Create)?; self.cluster().may_make(name)?; self.create(who, name, None).or_else(|e| if e.kind == "resource_already_exists_exception" { self.names().indexes.get(name).cloned().ok_or(e) } else { Err(e) })? }
            None => return Err(EsError::no_index(name)),
        };
        Ok(Target { ix, alias: name.into(), routing: None })
    }

    /// Changes what names there are, on disk and in memory. `creating` must be locked. The indexes in `gone` are deleted,
    /// also when Speir stops halfway: an alias can take over a name without a moment in which nothing has it.
    fn swap(&self, mut names: Names, gone: &[Arc<Index>]) -> Res<()> {
        for i in gone { names.forget(&i.name) }
        self.save_aliases(&names, gone)?;
        let names = Arc::new(names);
        for i in names.indexes.values() { i.set_known_as(names.aliases_of(&i.name).map(|(a, _)| a.clone()).collect()) }
        *self.names.write().unwrap() = names.clone();
        let mut deleted = Ok(());
        for i in gone { self.contexts.forget(i); deleted = deleted.and(i.delete()) }
        deleted?;
        if gone.is_empty() { Ok(()) } else { self.save_aliases(&names, &[]) }
    }
    pub(super) fn save_aliases(&self, names: &Names, gone: &[Arc<Index>]) -> Res<()> {
        let aliases: Map<String, Value> = names.aliases.iter().map(|(name, a)| (name.clone(), a.iter().map(|(i, a)| (i.clone(), a.show())).collect::<Map<_, _>>().into())).collect();
        let new = json!({"format": 1, "aliases": aliases, "removing": gone.iter().map(|i| (i.name.clone(), json!(i.uuid))).collect::<Map<_, _>>()});
        let mut saved = self.saved.lock().unwrap();
        if *saved != new { write_atomically(&self.root.join("_aliases.json"), &serde_json::to_vec(&new).map_err(EsError::internal)?)?; *saved = new }
        Ok(())
    }
    /// Reads the aliases, and finishes what a crash may have left undone.
    pub(super) fn load_aliases(&self) -> Res<()> {
        let path = self.root.join("_aliases.json");
        let saved: Value = if path.exists() { crate::json::own(&std::fs::read(&path)?).map_err(|e| EsError::internal(format!("[_aliases.json] can't be read: {e}")))? } else { json!({}) };
        if saved["format"].as_u64().is_some_and(|f| f > 1) { return Err(EsError::internal("[_aliases.json] was written by a newer version of Speir")) }
        let mut names = (*self.names()).clone();
        for (name, a) in saved["aliases"].as_object().into_iter().flatten() {
            for (index, a) in a.as_object().into_iter().flatten().filter(|(i, _)| names.indexes.contains_key(*i)).collect::<Vec<_>>() {
                let alias = Alias::parse(a.as_object().ok_or_else(|| EsError::internal("[_aliases.json] has an alias that isn't an object"))?)?;
                names.aliases.entry(name.clone()).or_default().insert(index.clone(), alias);
            }
        }
        let gone: Vec<Arc<Index>> = names.indexes.values().filter(|i| saved["removing"][&i.name] == json!(i.uuid)).cloned().collect();
        *self.saved.lock().unwrap() = if path.exists() { saved } else { json!({"format": 1, "aliases": {}, "removing": {}}) };
        self.swap(names, &gone)
    }

    /// Create an index as the request, or `None` for a write to an index that isn't there, and the templates say.
    pub(super) fn create(&self, who: &Access, name: &str, body: Option<&Value>) -> Res<Arc<Index>> {
        check_index_name(name)?;
        let nothing = json!({});
        let asked = body.unwrap_or(&nothing);
        for k in asked.as_object().ok_or_else(|| EsError::parse("the index definition must be a JSON object"))?.keys() { if !["mappings", "settings", "aliases"].contains(&k.as_str()) { return Err(EsError::unsupported(format!("[{k}] when creating an index"))) } }
        for a in aliases(asked.get("aliases"))?.keys() { for n in [a.as_str(), name] { who.to(n, Need::Manage)?; } }
        let _one_at_a_time = self.creating.lock().unwrap();
        let mut names = (*self.names()).clone();
        if names.indexes.contains_key(name) { let mut e = EsError::new(400, "resource_already_exists_exception", format!("index [{name}] already exists")); e.index = Some(name.into()); return Err(e) }
        if names.is_alias(name) { return Err(invalid_name(name, "already exists as alias")) }
        let made = self.templates.read().unwrap().made(name, asked, body.is_none())?;
        let mapping = Mapping::create(Some(&made.mappings), Some(&made.settings))?;
        for (a, alias) in &made.aliases { check_alias_name(a)?; names.add(a, name, alias.clone())? }
        names.check()?;
        let ready = |ix: &Arc<Index>| -> Res<()> { for (a, alias) in &made.aliases { alias.check(a, ix)? } self.save_aliases(&names, &[]) };
        let index = Arc::new(Index::create(&self.root, name, &self.new_uuid(), mapping, if made.aliases.is_empty() { None } else { Some(&ready) })?);
        names.indexes.insert(name.into(), index.clone());
        self.swap(names, &[])?;
        Ok(index)
    }
    pub(super) fn delete(&self, who: &Access, expression: &str, p: &Params) -> Res<()> {
        let _one_at_a_time = self.creating.lock().unwrap();
        let gone = self.named(who, expression, p, false)?;
        self.swap((*self.names()).clone(), &gone)
    }

    /// Whether whoever asks may hear about an alias.
    fn shows(&self, who: &Access, index: &str, alias: &str) -> bool { who.to(alias, Need::Metadata).is_ok() || who.to(index, Need::Manage).is_ok() }
    pub(super) fn show_aliases(&self, who: &Access, index: &str) -> Value { self.names().aliases_of(index).filter(|(a, _)| self.shows(who, index, a)).map(|(a, alias)| (a.clone(), alias.show())).collect::<Map<_, _>>().into() }

    /// `/_alias`, `/{index}/_alias/{name}` and the like.
    pub(super) fn alias(&self, m: &str, index: Option<&str>, name: Option<&str>, r: &Request, p: &Params, path: &str) -> Res<Response> {
        let who = &r.who;
        match (m, name) {
            ("GET" | "HEAD", _) => {
                p.check(path, &["local"])?;
                let may = |n: &str| who.to(n, Need::Metadata);
                let of = self.reach(index.unwrap_or("_all"), Options::new(p)?.with_closed(p).with_hidden(p), &may)?;
                let (names, wanted) = (self.names(), name.filter(|n| *n != "_all"));
                let parts: Vec<&str> = wanted.unwrap_or_default().split(',').filter(|n| !n.is_empty()).collect();
                let is_wanted = |n: &str| wanted.is_none() || parts.iter().fold(false, |yes, p| match p.strip_prefix('-') { Some(out) => yes && !glob(out, n), None => yes || *p == "_all" || glob(p, n) });
                let (mut out, mut shown) = (Map::new(), BTreeSet::new());
                for v in &of {
                    let found: Map<String, Value> = names.aliases_of(&v.ix.name).filter(|(a, _)| is_wanted(a) && self.shows(who, &v.ix.name, a)).map(|(a, alias)| (a.clone(), alias.show())).collect();
                    shown.extend(found.keys().cloned());
                    if wanted.is_none() && name.is_none() || !found.is_empty() { out.insert(v.ix.name.clone(), json!({"aliases": found})); }
                }
                // A name has to be there, unless something after the first wildcard leaves it out. Before that, `-` is part of the name.
                let first = parts.iter().position(|p| p.contains('*')).unwrap_or(parts.len());
                let missing: BTreeSet<&str> = parts.iter().enumerate().filter(|(i, p)| {
                    !p.contains('*') && **p != "_all" && !(*i > first && p.starts_with('-')) && !shown.contains(**p)
                        && !parts.iter().skip(first.max(i + 1)).filter_map(|o| o.strip_prefix('-')).any(|o| o == "_all" || glob(o, p))
                }).map(|(_, p)| *p).collect();
                if !missing.is_empty() { out.insert("error".into(), json!(format!("alias{} [{}] missing", if missing.len() == 1 { "" } else { "es" }, missing.iter().copied().collect::<Vec<_>>().join(",")))); out.insert("status".into(), json!(404)); }
                Response::with(if missing.is_empty() { 200 } else { 404 }, Value::Object(out))
            }
            ("PUT" | "POST", name) => {
                p.check(path, &[])?;
                let body = json_body(&r.body)?;
                let o = body.as_object().ok_or_else(|| EsError::parse("the alias must be a JSON object"))?;
                if let Some(k) = o.keys().find(|k| !Alias::KEYS.contains(&k.as_str()) && *k != "index" && *k != "alias") { return Err(EsError::bad(format!("Unsupported field [{k}]"))) }
                let mut add = Map::new();
                for (k, v) in o { if Alias::KEYS.contains(&k.as_str()) { add.insert(k.clone(), v.clone()); } }
                let Some(index) = index.or(o.get("index").and_then(Value::as_str)) else { return Err(EsError::bad("[indices] can't be empty")) };
                add.insert("index".into(), json!(index));
                add.insert("alias".into(), json!(name.or(o.get("alias").and_then(Value::as_str))));
                self.change_aliases(who, &json!([{"add": add}]))
            }
            ("DELETE", Some(name)) => {
                p.check(path, &[])?;
                self.change_aliases(who, &json!([{"remove": {"indices": index.unwrap_or("_all").split(',').collect::<Vec<_>>(), "aliases": name.split(',').collect::<Vec<_>>()}}]))
            }
            _ => Err(EsError::unsupported(format!("{m} {path}"))),
        }
    }

    /// The indexes that an action names. Aliases don't count as one here.
    fn own(&self, who: &Access, names: &Names, list: &[String]) -> Res<Vec<Arc<Index>>> {
        let mut found: BTreeMap<String, Arc<Index>> = BTreeMap::new();
        for p in list.iter().flat_map(|l| l.split(',')).filter(|p| !p.is_empty()) {
            if let Some(out) = p.strip_prefix('-') { found.retain(|n, _| !glob(out, n)); continue }
            if p.contains('*') || p == "_all" {
                let all: Vec<_> = names.indexes.values().filter(|i| (p == "_all" || glob(p, &i.name)) && !i.is_closed() && who.to(&i.name, Need::Manage).is_ok()).collect();
                if all.is_empty() { return Err(EsError::no_index(p)) }
                found.extend(all.into_iter().map(|i| (i.name.clone(), i.clone())));
                continue
            }
            who.to(p, Need::Manage)?;
            if names.is_alias(p) { return Err(is_alias(p)) }
            found.insert(p.into(), names.indexes.get(p).cloned().ok_or_else(|| EsError::no_index(p))?);
        }
        Ok(found.into_values().collect())
    }
    /// Do all of these at once, or none of them.
    pub(super) fn change_aliases(&self, who: &Access, actions: &Value) -> Res<Response> {
        enum Do { Add(Vec<Arc<Index>>, Vec<String>, Alias), Remove(Vec<(String, String)>) }
        let list = actions.as_array().ok_or_else(|| EsError::parse("[actions] must be a list"))?;
        if list.is_empty() { return Err(EsError::bad("No action specified")) }
        let _one_at_a_time = self.creating.lock().unwrap();
        let before = self.names();
        let (mut steps, mut gone, mut results, mut missing, mut worked) = (vec![], vec![], vec![], None, false);
        for a in list {
            let Some((what, v)) = a.as_object().filter(|o| o.len() == 1).and_then(|o| o.iter().next()) else { return Err(EsError::parse("each of [actions] must be an object with one action")) };
            if !["add", "remove", "remove_index"].contains(&what.as_str()) { return Err(EsError::parse(format!("[aliases] unknown field [{what}]"))) }
            let o = v.as_object().ok_or_else(|| EsError::parse(format!("[{what}] must be an object")))?;
            let known: &[&str] = match what.as_str() { "add" => &["index", "indices", "alias", "aliases", "filter", "routing", "index_routing", "search_routing", "is_write_index", "is_hidden", "must_exist"], "remove" => &["index", "indices", "alias", "aliases", "must_exist"], _ => &["index", "indices", "must_exist"] };
            if let Some(k) = o.keys().find(|k| !known.contains(&k.as_str())) { return Err(EsError::parse(format!("[{what}] unknown field [{k}]"))) }
            let names = |one: &str, several: &str| -> Res<Vec<String>> {
                let bad = || EsError::parse(format!("[{what}] [{one}] must be a name, and [{several}] a list of names"));
                let found = match (o.get(one).filter(|v| !v.is_null()), o.get(several).filter(|v| !v.is_null())) { (Some(Value::String(s)), None) | (None, Some(Value::String(s))) => vec![s.clone()], (None, Some(Value::Array(a))) => a.iter().map(|v| v.as_str().map(str::to_string).ok_or_else(bad)).collect::<Res<_>>()?, (None, None) => return Err(EsError::new(400, "x_content_parse_exception", format!("One of [{one}] or [{several}] is required"))), (Some(_), Some(_)) => return Err(EsError::bad(format!("Only one of [{one}] and [{several}] is supported"))), _ => return Err(bad()) };
                if found.is_empty() || found.iter().any(String::is_empty) { return Err(EsError::bad(format!("[{several}] can't be empty"))) }
                Ok(found)
            };
            if what != "remove" && o.contains_key("must_exist") { return Err(EsError::parse(format!("[must_exist] is unsupported for [{}]", what.to_uppercase()))) }
            let of = self.own(who, &before, &names("index", "indices")?)?;
            if what == "remove_index" { results.push(json!({"action": {"type": what, "indices": of.iter().map(|i| &i.name).collect::<Vec<_>>(), "aliases": []}, "status": 200})); gone.extend(of); worked = true; continue }
            let aliases = names("alias", "aliases")?;
            if what == "add" {
                let alias = Alias::parse(o)?;
                for a in &aliases { check_alias_name(a)?; who.to(a, Need::Manage)?; }
                steps.push((results.len(), Do::Add(of, aliases, alias)));
                worked = true;
                results.push(json!({"action": {"type": "add", "indices": [], "aliases": []}, "status": 200}));
                continue
            }
            let mut found = vec![];
            for (name, a) in &before.aliases {
                let named = aliases.iter().flat_map(|l| l.split(',')).fold(false, |yes, p| match p.strip_prefix('-') { Some(out) => yes && !glob(out, name), None => yes || p == "_all" || glob(p, name) });
                if named { for i in &of { if a.contains_key(&i.name) { found.push((name.clone(), i.name.clone())) } } }
            }
            for (a, _) in &found { who.to(a, Need::Manage)?; }
            let action = json!({"type": "remove", "indices": of.iter().map(|i| &i.name).collect::<Vec<_>>(), "aliases": aliases});
            let n = results.len();
            if found.is_empty() {
                let mut e = EsError::new(404, "aliases_not_found_exception", format!("aliases [{}] missing", aliases.join(",")));
                e.about = Some(("aliases", aliases.join(",")));
                if o.get("must_exist").is_some_and(|v| v == true) { return Err(e) }
                results.push(json!({"action": action, "status": 404, "error": e.body()}));
                missing.get_or_insert(e);
            } else { worked = true; results.push(json!({"action": action, "status": 200})) }
            steps.push((n, Do::Remove(found)));
        }
        if let Some(e) = missing.clone().filter(|_| !worked) { return Err(e) }
        let mut names = (*before).clone();
        for i in &gone { names.forget(&i.name) }
        for (n, step) in steps {
            match step {
                Do::Remove(found) => for (alias, index) in found { if let Some(a) = names.aliases.get_mut(&alias) { a.remove(&index); if a.is_empty() { names.aliases.remove(&alias); } } },
                Do::Add(of, aliases, alias) => {
                    results[n]["action"] = json!({"type": "add", "indices": of.iter().map(|i| &i.name).collect::<Vec<_>>(), "aliases": aliases});
                    for i in &of {
                        if !names.indexes.contains_key(&i.name) { return Err(EsError::no_index(&i.name)) }
                        for a in &aliases { alias.check(a, i)?; names.add(a, &i.name, alias.clone())? }
                    }
                }
            }
        }
        names.check()?;
        self.swap(names, &gone)?;
        let mut out = json!({"acknowledged": true, "errors": missing.is_some()});
        if missing.is_some() { out["action_results"] = json!(results) }
        Response::ok(out)
    }

    pub(super) fn cat_aliases(&self, who: &Access, name: Option<&str>, p: &Params, path: &str) -> Res<Response> {
        const COLUMNS: [Column; 6] = [Column("alias", "a", "alias name", false, false), Column("index", "i,idx", "index alias points to", false, false), Column("filter", "f,fi", "filter", false, false), Column("routing.index", "ri,routingIndex", "index routing", false, false), Column("routing.search", "rs,routingSearch", "search routing", false, false), Column("is_write_index", "w,isWriteIndex", "write index", false, false)];
        // Hidden ones are only there when they're named.
        let hidden = p.get("expand_wildcards").is_none_or(|e| e.split(',').any(|e| ["hidden", "all"].contains(&e)));
        let names = self.names();
        let is_wanted = |n: &str| name.is_none_or(|l| l.split(',').fold(false, |yes, p| match p.strip_prefix('-') { Some(out) => yes && !glob(out, n), None => yes || p == "_all" || glob(p, n) }));
        let mut rows = vec![];
        for (alias, of) in names.aliases.iter().filter(|(n, _)| is_wanted(n) && (hidden || !names.hidden(n))) {
            for (index, a) in of.iter().filter(|(i, _)| self.shows(who, i, alias)) {
                let or = |v: Option<String>| v.unwrap_or("-".into());
                rows.push([alias.clone(), index.clone(), if a.filter.is_some() { "*" } else { "-" }.into(), or(a.index_routing.clone()), or(a.search_routing.clone()), or(a.write.map(|w| w.to_string()))].map(Cell::Text).to_vec());
            }
        }
        Table { columns: &COLUMNS, rows }.answer(p, path, &[])
    }
}

fn is_alias(name: &str) -> EsError { EsError::bad(format!("The provided expression [{name}] matches an alias, specify the corresponding concrete indices instead.")) }
