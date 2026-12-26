//! What happens when lists and maps change: while something goes through them, through the keys of a map, and in `ctx`,
//! which only takes some changes.
use super::limits;
use super::value::{Dict, List, Obj, Run, V, argument, thrown, unsupported};
use std::collections::VecDeque;
use std::rc::Rc;

/// Which script a `ctx` is for: that of `_update`, `_update_by_query` or `_reindex`, one in a pipeline, or one that only
/// looks, which can't change anything.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Rules { One, Query, Copy, Ingest, Frozen }
impl Rules {
    pub fn put(self, k: &V, v: &V) -> Run<()> {
        if self == Rules::Frozen { return frozen() }
        if self == Rules::Ingest { return ingest(k, v) }
        let typed = |to: &str, fits: bool| if fits || v.is_null() { Ok(()) } else { argument(format!("{k} [{v}] is wrong type, expected assignable to [{to}], not [{}]", v.class())) };
        let there = || if v.is_null() { argument(format!("{k} cannot be null")) } else { Ok(()) };
        let text = matches!(v, V::Str(_));
        let V::Str(name) = k else { return argument(format!("Cannot put key [{k}] with value [{v}] into ctx")) };
        match &**name {
            "_source" => if matches!(v, V::Map(_)) { Ok(()) } else { argument(format!("Expected [_source] to be a Map, not [{v}]{}", if v.is_null() { String::new() } else { format!(" with type [{}]", v.class()) })) },
            "op" => {
                typed("java.lang.String", text)?;
                if self == Rules::One { return Ok(()) }
                there()?;
                if ["delete", "index", "noop"].contains(&&*v.str()?) { Ok(()) } else { argument(format!("[op] must be one of delete, index, noop, not [{v}]")) }
            }
            "_index" if self == Rules::Copy => there(),
            "_id" if self == Rules::Copy => Ok(()),
            "_version" if self == Rules::Copy => typed("java.lang.Number", v.is_number()),
            "_routing" if self == Rules::Copy => typed("java.lang.String", text),
            "_id" | "_index" | "_version" | "_routing" | "_now" => argument(format!("{k} cannot be updated")),
            "_type" if self == Rules::One => argument("_type cannot be updated"),
            _ => argument(format!("Cannot put key [{k}] with value [{v}] into ctx")),
        }
    }
    pub fn remove(self, k: &V) -> Run<()> {
        if self == Rules::Frozen { return frozen() }
        if self == Rules::Ingest { return if matches!(k, V::Str(s) if &**s == "_version") { argument("_version cannot be removed") } else { Ok(()) } }
        let free: &[&str] = match self { Rules::One => &["op"], Rules::Query => &[], Rules::Copy => &["_id", "_version", "_routing"], Rules::Ingest | Rules::Frozen => unreachable!("those have been seen to") };
        match k {
            V::Str(s) if free.contains(&&**s) => Ok(()),
            V::Str(s) if ["_id", "_index", "_version", "_routing", "_now", "_type", "op"].contains(&&**s) => argument(format!("{k} cannot be removed")),
            _ => thrown("UnsupportedOperationException", format!("Cannot remove key {k} from ctx")),
        }
    }
}

fn frozen<T>() -> Run<T> { thrown("UnsupportedOperationException", FROZEN) }
pub const FROZEN: &str = "Mutating ingest documents in conditionals is not supported";
/// What a pipeline can put in a record. The names that aren't fields have to be of the right kind.
fn ingest(k: &V, v: &V) -> Run<()> {
    let name = match k { V::Str(s) => &**s, V::Null => return thrown("NullPointerException", "Cannot invoke \"String.charAt(int)\" because \"key\" is null"), k => return thrown("ClassCastException", format!("class {0} cannot be cast to class java.lang.String ({0} and java.lang.String are in module java.base of loader 'bootstrap')", k.class())) };
    let typed = |to: &str, fits: bool| if fits || v.is_null() { Ok(()) } else { argument(format!("{name} [{v}] is wrong type, expected assignable to [{to}], not [{}]", v.class())) };
    let text = matches!(v, V::Str(_));
    match name {
        "_index" | "_id" | "_routing" => typed("java.lang.String", text),
        "_version" if v.is_null() => argument("_version cannot be null"),
        "_version" | "_if_seq_no" | "_if_primary_term" => {
            typed("java.lang.Number", v.is_number() || v.class() == "java.math.BigInteger")?;
            if v.is_null() || matches!(v, V::Int(_) | V::Long(_) | V::Short(_) | V::Byte(_)) { Ok(()) } else { argument(format!("{name} may only be set to an int or a long but was [{v}] with type [{}]", v.class())) }
        }
        "_version_type" if !v.is_null() && !text => typed("java.lang.String", false),
        "_version_type" => if v.is_null() || matches!(v, V::Str(s) if ["internal", "external", "external_gte"].contains(&&**s)) { Ok(()) } else { argument(format!("_version_type must be a null or one of [internal, external, external_gte] but was [{v}] with type [{}]", v.class())) },
        "_dynamic_templates" => typed("java.util.Map", matches!(v, V::Map(_))),
        "_type" => argument("_type cannot be updated"),
        _ => Ok(()),
    }
}

fn changed<T>() -> Run<T> { thrown("ConcurrentModificationException", "null") }

/// Going through something as Java does it, which goes wrong when that changes meanwhile.
pub struct Going { pub(super) over: V, left: VecDeque<V>, at: usize, last: Option<V>, then: u32 }
impl Going {
    pub fn over(v: &V) -> Run<Going> { Ok(Going { left: if plain(v).is_some() { VecDeque::new() } else { v.items()?.into() }, over: v.clone(), at: 0, last: None, then: v.changes() }) }
    pub fn more(&self) -> bool { plain(&self.over).map_or(!self.left.is_empty(), |l| self.at != l.all.borrow().len()) }
    pub fn next(&mut self) -> Run<V> {
        if self.over.changes() != self.then { return changed() }
        let v = match plain(&self.over) { Some(l) => l.all.borrow().get(self.at).cloned(), None => self.left.pop_front() };
        let v = v.ok_or(()).or_else(|()| thrown("NoSuchElementException", "null"))?;
        self.at += 1;
        self.last = Some(v.clone());
        Ok(v)
    }
    /// Take out what `next` gave last.
    pub fn remove(&mut self) -> Run<()> {
        if self.over.changes() != self.then { return changed() }
        let Some(last) = self.last.take() else { return thrown("IllegalStateException", "null") };
        match &self.over {
            V::List(l) if l.fixed => return thrown("UnsupportedOperationException", "remove"),
            V::List(l) if l.of.is_none() && l.part.is_none() => { self.at -= 1; l.all.borrow_mut().remove(self.at); l.change() }
            V::Set(d) => { d.take(&last)?; }
            _ => return unsupported("[remove] on this iterator"),
        }
        self.then = self.over.changes();
        Ok(())
    }
}
/// A list that's by itself. Going through one of those, what's next is where it was, and not what it was.
fn plain(v: &V) -> Option<&List> { match v { V::List(l) if l.part.is_none() => Some(l), _ => None } }

/// Do something for each of these, which mustn't change while that goes on, not even at the end.
pub fn all_of(over: &V, mut f: impl FnMut(V) -> Run<V>) -> Run<()> {
    let then = over.changes();
    for v in over.items()? { f(v)?; if over.changes() != then { return changed() } }
    Ok(())
}

impl List {
    pub fn change(&self) { self.changes.set(self.changes.get().wrapping_add(1)) }
    /// A list that's a part of another or has the values of a map shows its changes in Java. Here it's as that was then, so
    /// nothing may have changed since, and it can't be changed itself.
    pub fn whole(&self) -> Run<()> { match &self.part { Some((V::List(l), then)) if l.changes.get() != *then => changed(), Some((of, then)) if of.changes() != *then => unsupported("[values()] of a map that changed since"), _ => Ok(()) } }
    pub fn own(&self) -> Run<()> { if self.fixed { return thrown("UnsupportedOperationException", "null") } match &self.part { None => Ok(()), Some((V::List(_), _)) => unsupported("changing a [subList]; change a new ArrayList of it"), Some(_) => unsupported("changing the [values()] of a map") } }
}
impl Dict {
    /// Put something in, if a script may.
    pub fn write(self: &Rc<Dict>, k: V, v: V) -> Run<Option<V>> {
        if self.fixed { return thrown("UnsupportedOperationException", "null") }
        if let Some(r) = self.rules { r.put(&k, &v)? }
        for v in [&k, &v] { limits::put_in_map(self, v) }
        Ok(self.put(k, v))
    }
    /// Take something out, if a script may. Without a key or an entry the map doesn't have it either.
    pub fn take(&self, k: &V) -> Run<Option<V>> {
        if self.fixed { return thrown("UnsupportedOperationException", "null") }
        if let Some(r) = self.rules { r.remove(k)? }
        let Some(view) = &self.view else { return Ok(self.remove(k)) };
        let key = match k {
            _ if !view.entries => k.clone(),
            V::Obj(o) if let Obj::Entry(name, v, _) = &**o && view.of.get(name).is_some_and(|x| x.equals(&v.borrow())) => name.clone(),
            _ => return Ok(None),
        };
        if !view.of.has(&key) { return Ok(None) }
        view.of.take(&key)?;
        Ok(Some(V::Null))
    }
    pub fn clear(&self) -> Run<()> {
        if self.fixed { return thrown("UnsupportedOperationException", "null") }
        if self.rules.is_some() || self.view.is_some() { for k in self.keys() { self.take(&k)?; } return Ok(()) }
        self.empty();
        Ok(())
    }
}
impl V {
    /// How often things were put in or taken out of it.
    pub fn changes(&self) -> u32 { match self { V::List(l) => match &l.part { Some((of, _)) => of.changes(), None => l.changes.get() }, V::Map(d) | V::Set(d) => d.changes(), _ => 0 } }
}

/// What `metadata()` gives: the same as `ctx`, by other names.
pub struct Metadata(pub V);
impl Metadata {
    /// Where it is in [ctx].
    fn key(name: &str, rules: Option<Rules>) -> Option<&'static str> { let ingest = rules == Some(Rules::Ingest); Some(match name { "index" => "_index", "id" => "_id", "routing" => "_routing", "version" => "_version", "op" if !ingest => "op", "versionType" | "versiontype" if ingest => "_version_type", _ => return None }) }
}
impl super::Thing for Metadata {
    fn class(&self) -> &'static str { "org.elasticsearch.script.Metadata" }
    fn get(&self, name: &str) -> Option<Run<V>> {
        let V::Map(d) = &self.0 else { return None };
        if name == "now" && let Some(V::Long(ms)) = d.named("_now") { return Some(Ok(super::time::moment(ms, 0))) }
        if name == "now" && d.rules == Some(Rules::Ingest) { let now = chrono::Utc::now(); return Some(Ok(super::time::moment(now.timestamp_millis(), now.timestamp_subsec_nanos() % 1_000_000))) }
        let key = Metadata::key(name, d.rules)?;
        // (A record that isn't there yet has no version and no routing.)
        Some(match d.named(key) { None if matches!(name, "routing" | "version") && d.rules == Some(Rules::One) => super::thrown("UnsupportedOperationException", format!("{name} is unavailable for insert")), v => Ok(v.unwrap_or(V::Null)) })
    }
    fn set(&self, name: &str, v: &V) -> Option<Run<()>> {
        let V::Map(d) = &self.0 else { return None };
        let key = Metadata::key(name, d.rules)?;
        Some(d.write(V::text(key), v.clone()).map(|_| ()))
    }
    fn holds(&self) -> Option<V> { Some(self.0.clone()) }
    fn call(&self, name: &str, args: &[V]) -> Option<Run<V>> {
        let field = |start: &str| name.strip_prefix(start).map(|n| n.to_ascii_lowercase());
        match args { [] => self.get(&field("get")?), [v] => self.set(&field("set")?, v).map(|r| r.map(|()| V::Null)), _ => None }
    }
}
