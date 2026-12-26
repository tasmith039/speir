//! A record on its way through a pipeline: its fields, which are Java's values as in a script, and what a pipeline can
//! change besides those, such as `_index` and `_id`.
use crate::error::{EsError, Res};
use crate::painless::{Dict, List, Order, Rules, Run, Thrown, V};
use crate::scripts::updates::stored;
use serde_json::{Map, Value, json};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// What a pipeline can change besides the fields.
pub const METADATA: [&str; 8] = ["_index", "_id", "_routing", "_version", "_version_type", "_if_seq_no", "_if_primary_term", "_dynamic_templates"];

/// An error with what else there's to say about it, on top of what it says already.
pub fn also(e: EsError, k: &str, v: impl Into<Value>) -> EsError {
    let mut more = e.more.as_deref().cloned().unwrap_or_else(|| json!({}));
    if more.get(k).is_none() { more[k] = v.into() }
    e.with(more)
}
/// Something that a pipeline says and can't be read.
pub fn parse(why: impl Into<String>) -> EsError { EsError::new(400, "parse_exception", why) }
/// What Java threw outside of a script, with the status Elasticsearch gives it.
pub fn failed(t: Thrown) -> EsError {
    if t.class == "UnsupportedError" { return EsError::bad(t.why) }
    let e = |status, kind| EsError::new(status, kind, t.why.clone());
    match t.class.rsplit('.').next().unwrap_or(t.class) {
        "IllegalArgumentException" => EsError::bad(t.why), "NumberFormatException" => e(400, "number_format_exception"), "ClassCastException" => e(500, "class_cast_exception"),
        "NullPointerException" if t.why == "null" => also(e(500, "null_pointer_exception"), "reason", Value::Null), "NullPointerException" => e(500, "null_pointer_exception"),
        "PatternSyntaxException" => e(400, "pattern_syntax_exception"), "IndexOutOfBoundsException" => e(500, "index_out_of_bounds_exception"),
        _ => e(500, "exception"),
    }
}
pub fn caused(e: EsError, kind: &str, why: &str) -> EsError { also(e, "caused_by", json!({"type": kind, "reason": why})) }

/// The way to a field: `a.b.0`, or `_ingest.a` for what's kept while the pipeline runs.
struct Path<'a> { ingest: bool, all: Vec<&'a str>, whole: &'a str }
impl<'a> Path<'a> {
    fn of(whole: &'a str) -> Res<Path<'a>> {
        if whole.is_empty() { return Err(EsError::bad("path cannot be null nor empty")) }
        let (ingest, rest) = match (whole.strip_prefix("_ingest."), whole.strip_prefix("_source.")) { (Some(r), _) => (true, r), (_, r) => (false, r.unwrap_or(whole)) };
        let mut all: Vec<&str> = rest.split('.').collect();
        if all.len() > 1 { while all.last() == Some(&"") { all.pop(); } }
        if all.is_empty() { return Err(EsError::new(500, "array_index_out_of_bounds_exception", "Index -1 out of bounds for length 0")) }
        if all.contains(&"") { return Err(EsError::bad(format!("path [{whole}] is not valid"))) }
        Ok(Path { ingest, all, whole })
    }
    fn wrong(&self, why: impl std::fmt::Display) -> EsError { EsError::bad(format!("{why} as part of path [{}]", self.whole)) }
    /// Where in a list. Elasticsearch only says why it isn't a number when it's about to change something.
    fn place(&self, at: &str, size: usize, changes: bool) -> Res<usize> {
        let n: i32 = crate::painless::java_int(at).map_err(|t| { let e = self.wrong(format!("[{at}] is not an integer, cannot be used as an index")); if changes { caused(e, "number_format_exception", &t.why) } else { e } })?;
        usize::try_from(n).ok().filter(|n| *n < size).ok_or_else(|| self.wrong(format!("[{n}] is out of bounds for array with length [{size}]")))
    }
    /// One step further.
    fn step(&self, from: &V, at: &str, changes: bool) -> Res<V> {
        match from {
            V::Map(m) => m.named(at).ok_or_else(|| self.wrong(format!("field [{at}] not present"))),
            V::List(l) => { let i = self.place(at, l.all.borrow().len(), changes)?; Ok(l.all.borrow()[i].clone()) }
            V::Null => Err(self.wrong(format!("cannot resolve [{at}] from null"))),
            v => Err(self.wrong(format!("cannot resolve [{at}] from object of type [{}]", v.class()))),
        }
    }
}

pub struct Document { pub ctx: Rc<Dict>, /** What's under `_ingest`. */ pub ingest: Rc<Dict>, /** The pipelines it's in. */ pub inside: RefCell<Vec<String>>, /** Whether `terminate` ended the one that's running. */ pub ended: Cell<bool>, /** Whether it's known that no pipeline ends up in itself. */ pub sure: Cell<bool>, /** Why it can't be shown. */ pub broke: RefCell<Option<EsError>>, /** Whether a script put it inside itself. It isn't whole anymore, so nothing can be done with it. */ pub looped: Cell<bool> }
impl Document {
    /// `about` is what it's called and the like.
    pub fn new(source: &Value, about: Vec<(&str, V)>) -> Document {
        let mut ctx = Dict::of(Order::Record);
        for (k, v) in source.as_object().into_iter().flatten() { ctx.put(V::text(k), V::of(v, Order::Hash)); }
        for (k, v) in about { ctx.put(V::text(k), v); }
        ctx.rules = Some(Rules::Ingest);
        let (now, ingest) = (chrono::Utc::now(), Dict::of(Order::Hash));
        ingest.put(V::text("timestamp"), crate::painless::moment(now.timestamp_millis(), now.timestamp_subsec_nanos() % 1_000_000));
        Document::of(Rc::new(ctx), Rc::new(ingest))
    }
    fn of(ctx: Rc<Dict>, ingest: Rc<Dict>) -> Document { Document { ctx, ingest, inside: RefCell::default(), ended: Cell::new(false), sure: Cell::new(false), broke: RefCell::default(), looped: Cell::new(false) } }
    /// Another one just like it.
    pub fn copied(&self) -> Res<Document> {
        let mut ctx = Dict::of(Order::Record);
        for (k, v) in self.ctx.pairs() { ctx.put(k, copy(&v, false).map_err(failed)?); }
        ctx.rules = Some(Rules::Ingest);
        let ingest = Dict::of(Order::Hash);
        for (k, v) in self.ingest.pairs() { ingest.put(k, copy(&v, false).map_err(failed)?); }
        let d = Document::of(Rc::new(ctx), Rc::new(ingest));
        d.inside.replace(self.inside.borrow().clone());
        Ok(d)
    }
    /// The fields alone.
    pub fn fields(&self) -> Vec<(V, V)> { self.ctx.pairs().into_iter().filter(|(k, _)| !matches!(k, V::Str(s) if METADATA.contains(&&**s))).collect() }
    pub fn about(&self, name: &str) -> Option<V> { self.ctx.named(name).filter(|v| !v.is_null()) }
    /// Whether it can be written: nothing in it is inside itself.
    pub fn sound(&self) -> Res<()> { if self.fields().iter().any(|(_, v)| inside_itself(v, &mut vec![Rc::as_ptr(&self.ctx).cast()])) { Err(EsError::bad(super::processors::LOOPED)) } else { Ok(()) } }
    /// The record to save.
    pub fn source(&self) -> Res<Value> {
        self.sound()?;
        let mut out = Map::new();
        for (k, v) in self.fields() { out.insert(k.to_string(), stored(&v, 1)?); }
        Ok(Value::Object(out))
    }
    /// What templates are filled in with.
    pub fn model(&self) -> V {
        let d = Dict::of(Order::Hash);
        for (k, v) in self.ctx.pairs() { d.put(k, v); }
        d.put(V::text("_source"), V::Map(Dict::filled(Order::Linked, Dict::sized(Order::Hash, self.fields()).pairs().into_iter().chain(self.ctx.pairs().into_iter().filter(|(k, v)| !v.is_null() && METADATA.contains(&&*k.to_string()))).collect::<Vec<_>>())));
        d.put(V::text("_ingest"), V::Map(self.ingest.clone()));
        V::Map(Rc::new(d))
    }

    fn root(&self, p: &Path) -> V { V::Map(if p.ingest { self.ingest.clone() } else { self.ctx.clone() }) }
    pub fn get(&self, path: &str) -> Res<V> { let p = Path::of(path)?; p.all.iter().try_fold(self.root(&p), |at, name| p.step(&at, name, false)) }
    /// The same, or null when it isn't there.
    pub fn maybe(&self, path: &str) -> Res<V> { let p = Path::of(path)?; Ok(p.all.iter().try_fold(self.root(&p), |at, name| p.step(&at, name, false)).unwrap_or(V::Null)) }
    /// With `strict`, a place that a list doesn't have is a mistake.
    pub fn has(&self, path: &str, strict: bool) -> Res<bool> {
        let p = Path::of(path)?;
        let mut at = self.root(&p);
        for name in &p.all {
            at = match &at {
                V::Map(m) => match m.named(name) { Some(v) => v, None => return Ok(false) },
                V::List(l) => {
                    let Ok(n) = name.parse::<i32>() else { return Ok(false) };
                    let all = l.all.borrow();
                    match usize::try_from(n).ok().and_then(|n| all.get(n)) { Some(v) => v.clone(), None if strict => return Err(p.wrong(format!("[{n}] is out of bounds for array with length [{}]", all.len()))), None => return Ok(false) }
                }
                _ => return Ok(false),
            }
        }
        Ok(true)
    }
    pub fn remove(&self, path: &str) -> Res<()> {
        let p = Path::of(path)?;
        let (last, first) = p.all.split_last().expect("there's at least one");
        let at = first.iter().try_fold(self.root(&p), |at, name| p.step(&at, name, true))?;
        match &at {
            V::Map(m) => if m.named(last).is_some() { m.take(&V::text(last)).map_err(failed)?; } else { return Err(p.wrong(format!("field [{last}] not present"))) },
            V::List(l) => { let i = p.place(last, l.all.borrow().len(), true)?; l.own().map_err(failed)?; l.all.borrow_mut().remove(i); l.change() }
            V::Null => return Err(p.wrong(format!("cannot remove [{last}] from null"))),
            v => return Err(p.wrong(format!("cannot remove [{last}] from object of type [{}]", v.class()))),
        }
        Ok(())
    }
    pub fn set(&self, path: &str, v: V) -> Res<()> { self.change(path, &mut |_| Ok(Some(v.clone()))) }
    /// Add to a list, or make one of what's there. `twice` is whether it can have something more than once.
    pub fn append(&self, path: &str, v: &V, twice: bool, no_empty: bool) -> Res<()> {
        let new: Vec<V> = match v { V::List(l) => l.all.borrow().clone(), v => vec![v.clone()] };
        let new: Vec<V> = new.into_iter().filter(|v| !(no_empty && (v.is_null() || matches!(v, V::Str(s) if s.is_empty())))).collect();
        self.change(path, &mut |old| {
            let mut all = match &old { None => vec![], Some(V::List(l)) => l.all.borrow().clone(), Some(v) => vec![v.clone()] };
            let before = all.len();
            for v in &new { if twice || !all.iter().any(|x| x.equals(v)) { all.push(v.clone()) } }
            if all.len() == before { return Ok(None) }
            // A list stays the same one, also for whatever else has it.
            if let Some(V::List(l)) = &old && l.of.is_none() { l.own().map_err(failed)?; *l.all.borrow_mut() = all; l.change(); return Ok(None) }
            Ok(Some(List::new(all)))
        })
    }
    /// Put what this makes of the old value in its place. Objects on the way there are made when they're missing.
    fn change(&self, path: &str, new: &mut dyn FnMut(Option<V>) -> Res<Option<V>>) -> Res<()> {
        let p = Path::of(path)?;
        let (last, first) = p.all.split_last().expect("there's at least one");
        let mut at = self.root(&p);
        for name in first {
            at = match &at {
                V::Map(m) => match m.named(name) { Some(v) => v, None => { let made = V::Map(Rc::new(Dict::of(Order::Hash))); put(m, name, made.clone())?; made } },
                at => p.step(at, name, true)?,
            }
        }
        match &at {
            V::Map(m) => if let Some(v) = new(m.named(last))? { put(m, last, v)? },
            V::List(l) => {
                let i = p.place(last, l.all.borrow().len(), true)?;
                let old = l.all.borrow()[i].clone();
                if let Some(v) = new(Some(old))? { l.own().map_err(failed)?; l.all.borrow_mut()[i] = v }
            }
            V::Null => return Err(p.wrong(format!("cannot set [{last}] with null parent"))),
            v => return Err(p.wrong(format!("cannot set [{last}] with parent object of type [{}]", v.class()))),
        }
        Ok(())
    }

    /// The text in a field.
    pub fn text(&self, field: &str, skip: bool) -> Res<Option<String>> {
        match self.found(field, skip)? {
            V::Null if skip => Ok(None),
            V::Null => Err(EsError::bad(format!("field [{field}] is null, cannot process it."))),
            V::Str(s) => Ok(Some(s.to_string())),
            v => Err(cast(field, &v, "java.lang.String")),
        }
    }
    /// What's in a field. With `skip` it's null when there's no such field.
    pub fn found(&self, field: &str, skip: bool) -> Res<V> { if skip { self.maybe(field) } else { self.get(field) } }
}
impl Drop for Document { /** Things that have themselves inside would stay in memory. */ fn drop(&mut self) { self.ctx.empty(); self.ingest.empty() } }

fn put(m: &Rc<Dict>, name: &str, v: V) -> Res<()> { m.write(V::text(name), v).map(|_| ()).map_err(failed) }
pub fn cast(field: &str, v: &V, to: &str) -> EsError { EsError::bad(format!("field [{field}] of type [{}] cannot be cast to [{to}]", v.class())) }

/// Whether a list or a map is somewhere in itself.
fn inside_itself(v: &V, above: &mut Vec<*const ()>) -> bool {
    let (me, all): (*const (), Vec<V>) = match v {
        V::List(l) => (Rc::as_ptr(l).cast(), l.all.borrow().clone()),
        V::Map(m) => (Rc::as_ptr(m).cast(), m.pairs().into_iter().map(|p| p.1).collect()),
        _ => return false,
    };
    if above.contains(&me) { return true }
    above.push(me);
    let found = above.len() < 500 && all.iter().any(|v| inside_itself(v, above));
    above.pop();
    found
}

/// All of it again, in lists and maps of its own. `frozen` ones can't be changed.
pub fn copy(v: &V, frozen: bool) -> Run<V> {
    crate::painless::limits::step()?;
    let _down = match v { V::List(_) | V::Map(_) | V::Set(_) => match crate::painless::limits::Down::new() { Some(d) => Some(d), None => return crate::painless::argument("Iterable object is self-referencing itself, or has too many things inside each other") }, _ => None };
    Ok(match v {
        V::List(l) if l.of.is_none() => { let all = l.all.borrow().iter().map(|v| copy(v, frozen)).collect::<Run<_>>()?; if frozen { List::fixed(all) } else { List::new(all) } }
        V::List(l) => List::array(l.of.clone().expect("just looked"), l.all.borrow().iter().map(|v| copy(v, frozen)).collect::<Run<_>>()?),
        V::Map(m) => {
            let all = m.pairs().into_iter().map(|(k, v)| Ok((k, copy(&v, frozen)?))).collect::<Run<Vec<_>>>()?;
            if !frozen { return Ok(V::Map(Dict::sized(m.order, all))) }
            let mut d = Dict::of(m.order);
            for (k, v) in all { d.put(k, v); }
            d.rules = Some(Rules::Frozen);
            V::Map(Rc::new(d))
        }
        V::Set(m) => V::Set(Dict::sized(m.order, m.pairs())),
        v => v.clone(),
    })
}
