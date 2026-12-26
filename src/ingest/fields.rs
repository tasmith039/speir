//! What a script in a pipeline gets from `field('a.b')` and `$('a.b', …)`: a place in the record, which it can also change.
use super::METADATA;
use crate::painless::{Dict, List, Order, Run, Thing, V, argument, thrown, unsupported};
use std::rc::Rc;

pub struct Place { root: Rc<Dict>, path: String }
impl Place {
    pub fn new(root: &Rc<Dict>, path: &V) -> Run<Place> {
        let path = path.str()?.to_string();
        if METADATA.contains(&path.split('.').next().unwrap_or_default()) { return unsupported(format!("[field('{path}')] in a pipeline; use [metadata()] or [ctx]")) }
        Ok(Place { root: root.clone(), path })
    }
    /// The map that it's in, and its name there. A name with dots in it is found as well, inside the objects that there are.
    fn at(&self) -> Option<(Rc<Dict>, &str)> {
        let (mut map, mut rest) = (self.root.clone(), self.path.as_str());
        while let Some((first, more)) = rest.split_once('.') {
            match map.named(first) { Some(V::Map(m)) => { map = m; rest = more } _ => return map.has(&V::text(rest)).then_some((map, rest)) }
        }
        Some((map, rest))
    }
    /// The same, with the objects it takes to get there.
    fn made(&self) -> Run<(Rc<Dict>, &str)> {
        if let Some(at) = self.at() { return Ok(at) }
        let (parts, last) = self.path.rsplit_once('.').expect("one without dots is always somewhere");
        let mut map = self.root.clone();
        for (i, name) in parts.split('.').enumerate() {
            map = match map.named(name) {
                Some(V::Map(m)) => m,
                None | Some(V::Null) => { let new = Rc::new(Dict::of(Order::Hash)); map.write(V::text(name), V::Map(new.clone()))?; new }
                Some(v) => return argument(format!("Segment [{i}:'{name}'] has value [{v}] of type [{}]", v.class())),
            }
        }
        Ok((map, last))
    }
    fn now(&self) -> V { self.at().and_then(|(m, name)| m.named(name)).unwrap_or(V::Null) }
    /// Something that's there but has no value counts as one.
    fn all(&self) -> Vec<V> { match self.now() { V::Null if !self.exists() => vec![], V::List(l) => l.all.borrow().clone(), v => vec![v] } }
    fn exists(&self) -> bool { self.at().is_some_and(|(m, name)| m.named(name).is_some()) }
    fn set(&self, v: V) -> Run<()> { let (m, name) = self.made()?; m.write(V::text(name), v).map(|_| ()) }
    fn remove(&self) -> Run<()> { if let Some((m, name)) = self.at() && m.named(name).is_some() { m.take(&V::text(name))?; } Ok(()) }
    fn me(&self) -> V { V::thing(Place { root: self.root.clone(), path: self.path.clone() }) }
    fn done(&self, name: &str, args: &[V]) -> Run<V> {
        Ok(match (name, args) {
            ("getName", []) => V::text(&self.path),
            ("exists", []) => V::Bool(self.exists()),
            ("isEmpty", []) => V::Bool(self.all().is_empty()), ("size", []) => V::Int(self.all().len() as i32),
            ("get", [or]) => if self.exists() { self.now() } else { or.clone() },
            ("get", [n, or]) if n.int()? < 0 && matches!(self.now(), V::List(_)) => return thrown("IndexOutOfBoundsException", format!("Index {n} out of bounds for length {}", self.all().len())),
            ("get", [n, or]) => usize::try_from(n.int()?).ok().and_then(|n| self.all().into_iter().nth(n)).unwrap_or(or.clone()),
            ("set", [v]) => { self.set(v.clone())?; self.me() }
            ("append", [v]) => {
                let new = match self.now() { V::Null => List::new(vec![v.clone()]), V::List(l) => { l.own()?; l.all.borrow_mut().push(v.clone()); l.change(); return Ok(self.me()) } old => List::new(vec![old, v.clone()]) };
                self.set(new)?;
                self.me()
            }
            ("remove", []) => { self.remove()?; V::Null }
            ("move" | "overwrite", [to]) => {
                let to = match to { V::Str(_) => Place::new(&self.root, to)?, _ => return unsupported(format!("[{name}] of a field in a pipeline to something that isn't a name")) };
                if name == "move" && !to.now().is_null() { return argument(format!("Cannot move to non-empty destination [{}]", to.path)) }
                let v = self.now();
                self.remove()?;
                to.set(v)?;
                to.me()
            }
            _ => return unsupported(format!("[{name}] of a field in a pipeline")),
        })
    }
}
impl Thing for Place {
    fn class(&self) -> &'static str { "org.elasticsearch.script.field.WriteField" }
    fn get(&self, name: &str) -> Option<Run<V>> { match name { "name" => Some(self.done("getName", &[])), "empty" => Some(self.done("isEmpty", &[])), _ => None } }
    fn call(&self, name: &str, args: &[V]) -> Option<Run<V>> { Some(self.done(name, args)) }
    fn loops(&self) -> Option<Run<Vec<V>>> { Some(Ok(self.all())) }
    fn holds(&self) -> Option<V> { Some(V::Map(self.root.clone())) }
}

/// The methods of `Processors`, which do what the processors of those names do.
pub fn processor(name: &str, args: &[V]) -> Run<V> {
    use super::{patterns::Uri, processors::{bytes, decoded, read}};
    let done = match (name, args) {
        (_, [V::Null, ..]) => return thrown("NullPointerException", "Cannot invoke \"Object.toString()\" because \"value\" is null"),
        ("bytes", [s]) => bytes(&s.str()?).map(V::Long), ("lowercase", [s]) => return Ok(V::text(s.str()?.to_lowercase())), ("uppercase", [s]) => return Ok(V::text(s.str()?.to_uppercase())),
        ("urlDecode", [s]) => decoded(&s.str()?).map(V::text), ("json", [s]) => read(s, false, true),
        ("json", [V::Map(m), k]) => {
            let v = m.get(k).unwrap_or(V::Null);
            match read(&v, false, true) { Ok(V::Map(all)) => { for (k, v) in all.pairs() { m.write(k, v)?; } return Ok(V::Null) } Ok(_) => return argument("cannot add non-map fields to root of document"), Err(e) => Err(e) }
        }
        ("uriParts", [s]) => { let s = s.str()?; match Uri::read(&s) { Some(u) => { let out = Dict::of(Order::Hash); for (k, v) in u.parts() { out.put(V::text(k), v); } Ok(V::Map(Rc::new(out))) } None => return argument(format!("unable to parse URI [{s}]")) } }
        _ => return unsupported(format!("[Processors.{name}]")),
    };
    done.or_else(|e| match e.kind { "illegal_argument_exception" => argument(e.reason), "unsupported_operation_exception" => thrown("UnsupportedError", e.reason), "parse_exception" => thrown("ParseException", e.reason), "x_content_parse_exception" => thrown("XContentParseException", e.reason), _ => argument(e.reason) })
}
