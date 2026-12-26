//! Running a script that has been read.
use super::changes::Going;
use super::limits::{self, Turn};
use super::library::{self, Fun};
use super::lower::{D, E, K, Place, Program};
use super::read::Op;
use super::value::*;
use super::{Ty, is_a, short};
use std::cell::Cell;
use std::rc::Rc;

/// How often functions can call each other before they return.
const DEEPEST: u32 = 4000;

/// What a script can call that isn't part of the language.
pub trait Host { fn call(&self, name: &str, _args: &[V]) -> Run<V> { argument(format!("Unknown call [{name}]")) } }

/// How many times a function can go around its loops, where Elasticsearch counts them. (Not going through a list.)
const LOOPS: u32 = 1_000_000;

enum Next { On, Break, Again, Give(V) }
pub struct Machine<'a> { pub program: &'a Program, pub host: &'a dyn Host, deep: Cell<u32>, /** Where the stack ends. */ floor: Cell<usize>, /** How often the function that's running can still go around its loops, where that's counted. */ left: Option<Cell<u32>> }

impl<'a> Machine<'a> {
    pub fn new(program: &'a Program, host: &'a dyn Host, counted: bool) -> Self { Machine { program, host, deep: Cell::new(0), floor: Cell::new(0), left: counted.then(|| Cell::new(LOOPS)) } }
    fn around(&self) -> Run<()> {
        limits::step()?;
        if let Some(left) = &self.left { left.set(left.get() - 1); if left.get() == 0 { left.set(1); return thrown("PainlessError", "The maximum number of statements that can be executed in a loop has been reached.") } }
        Ok(())
    }
    /// Run it with these for the names it was read with.
    pub fn run(&self, names: &[V]) -> Run<V> {
        let turn = Turn::start();
        self.floor.set(limits::floor());
        limits::settle(&turn, self.begin(names), names)
    }
    fn begin(&self, names: &[V]) -> Run<V> {
        let mut vars = Vec::with_capacity(self.program.main.slots);
        vars.extend_from_slice(names);
        vars.resize(self.program.main.slots.max(names.len()), V::Null);
        Ok(match self.all(&self.program.main.body, &mut vars)? { Next::Give(v) => v, _ => match self.program.main.gives { Some(Ty::Double) => V::Double(0.0), Some(Ty::Bool) => V::Bool(false), _ => V::Null } })
    }
    fn own(&self, i: usize, args: Vec<V>, kept: &[(usize, V)]) -> Run<V> {
        let f = &self.program.functions[i];
        if args.len() != f.takes.len() { return argument(format!("Incorrect number of parameters for a function: {} in place of {}", args.len(), f.takes.len())) }
        self.deep.set(self.deep.get() + 1);
        if self.deep.get() > DEEPEST { return thrown("StackOverflowError", "a function calls itself too many times") }
        let mut vars = Vec::with_capacity(f.slots);
        for (v, ty) in args.into_iter().zip(&f.takes) { vars.push(cast(v, ty, false)?) }
        vars.resize(f.slots, V::Null);
        for (at, v) in kept { vars[*at] = v.clone() }
        let left = self.left.as_ref().map(|l| l.replace(LOOPS));
        let out = self.all(&f.body, &mut vars);
        if let (Some(l), Some(n)) = (&self.left, left) { l.set(n) }
        self.deep.set(self.deep.get() - 1);
        Ok(match out? { Next::Give(v) => v, _ => V::Null })
    }
    /// Call something that was passed on as a function.
    pub fn call(&self, f: &V, args: Vec<V>) -> Run<V> {
        limits::step()?;
        limits::above(self.floor.get())?;
        let V::Obj(o) = f else { return if f.is_null() { nothing("a function") } else { f.wrong("a function") } };
        match &**o {
            Obj::Fun(Fun::Own(i, kept)) => self.own(*i, args, kept),
            Obj::Fun(Fun::Ref(class, name)) => {
                if name == "new" { return library::new(self, class, args) }
                if library::is_static(class, name, args.len()) { return library::fixed(self, class, name, args) }
                let mut args = args.into_iter();
                let Some(on) = args.next() else { return argument(format!("function reference [{class}::{name}/0] not found")) };
                library::method(self, &on, name, args.collect())
            }
            Obj::Fun(Fun::Bound(on, name)) => library::method(self, on, name, args),
            Obj::Fun(f) => library::ready(self, f, args),
            _ => f.wrong("a function"),
        }
    }

    fn all(&self, body: &[D], vars: &mut Vec<V>) -> Run<Next> {
        for d in body { match self.one(d, vars)? { Next::On => {} next => return Ok(next) } }
        Ok(Next::On)
    }
    fn one(&self, d: &D, vars: &mut Vec<V>) -> Run<Next> {
        limits::step()?;
        match d {
            D::Do(e) => { self.x(e, vars)?; }
            D::Return(None) => return Ok(Next::Give(V::Null)),
            D::Return(Some(e)) => return Ok(Next::Give(self.x(e, vars)?)),
            D::If(test, a, b) => return self.all(if self.x(test, vars)?.bool()? { a } else { b }, vars),
            D::While(test, body) => while self.x(test, vars)?.bool()? { self.around()?; match self.all(body, vars)? { Next::Break => break, Next::Give(v) => return Ok(Next::Give(v)), _ => {} } },
            D::Until(body, test) => loop { match self.all(body, vars)? { Next::Break => break, Next::Give(v) => return Ok(Next::Give(v)), _ => {} } if !self.x(test, vars)?.bool()? { break } self.around()?; },
            D::For(first, test, step, body) => {
                self.all(first, vars)?;
                while test.as_ref().map_or(Ok(true), |t| self.x(t, vars)?.bool())? {
                    self.around()?;
                    match self.all(body, vars)? { Next::Break => break, Next::Give(v) => return Ok(Next::Give(v)), _ => {} }
                    if let Some(s) = step { self.x(s, vars)?; }
                }
            }
            D::Each(slot, ty, of, body) => {
                let of = self.x(of, vars)?;
                let mut going = Going::over(&of)?;
                while going.more() {
                    limits::step()?;
                    vars[*slot] = cast(going.next()?, ty, false)?;
                    match self.all(body, vars)? { Next::Break => break, Next::Give(v) => return Ok(Next::Give(v)), _ => {} }
                }
            }
            D::Break => return Ok(Next::Break),
            D::Continue => return Ok(Next::Again),
            D::Throw(e) => { let v = self.x(e, vars)?; return match &v { V::Obj(o) if let Obj::Error(t) = &**o => Err(t.clone()), v => v.wrong("java.lang.Throwable") } }
            D::Try(body, catches) => match self.all(body, vars) {
                // What a script can't catch in Elasticsearch, it can't here.
                Err(t) if !t.class.ends_with("Error") && let Some((_, slot, c)) = catches.iter().find(|c| is_a(t.class, short(&c.0))) => { vars[*slot] = V::obj(Obj::Error(t)); return self.all(c, vars) }
                done => return done,
            },
        }
        Ok(Next::On)
    }

    fn args(&self, all: &[E], vars: &mut Vec<V>) -> Run<Vec<V>> { all.iter().map(|e| self.x(e, vars)).collect() }
    fn x(&self, e: &E, vars: &mut Vec<V>) -> Run<V> {
        limits::above(self.floor.get())?;
        Ok(match e {
            E::Const(k) => k.value(),
            E::Local(i) => vars[*i].clone(),
            E::Two(op, a, b) => match op {
                Op::Both => V::Bool(self.x(a, vars)?.bool()? && self.x(b, vars)?.bool()?),
                Op::Either => V::Bool(self.x(a, vars)?.bool()? || self.x(b, vars)?.bool()?),
                op => { let a = self.x(a, vars)?; two(*op, &a, &self.x(b, vars)?)? }
            },
            E::Field(of, name, safe) => { let of = self.x(of, vars)?; if *safe && of.is_null() { V::Null } else { library::field(self, &of, name)? } }
            E::Index(of, i) => { let of = self.x(of, vars)?; library::item(&of, &self.x(i, vars)?)? }
            E::Method(of, name, args, safe) => { let of = self.x(of, vars)?; if *safe && of.is_null() { return Ok(V::Null) } let args = self.args(args, vars)?; library::method(self, &of, name, args)? }
            E::Static(class, name, args) => { let args = self.args(args, vars)?; library::fixed(self, class, name, args)? }
            E::Class(class, name) => library::constant(class, name).ok_or(()).or_else(|()| argument(format!("static field [{class}, {name}] not found")))?,
            E::Own(i, args) => { let args = self.args(args, vars)?; self.own(*i, args, &[])? }
            E::Host(name, args) => { let args = self.args(args, vars)?; self.host.call(name, &args)? }
            E::New(class, args) => { let args = self.args(args, vars)?; library::new(self, class, args)? }
            E::List(all) => List::new(self.args(all, vars)?),
            E::Map(all) => { let d = Dict::of(Order::Hash); for (k, v) in all { let k = self.x(k, vars)?; d.put(k, self.x(v, vars)?); } V::Map(Rc::new(d)) }
            E::Array(ty, sizes, more) => { let sizes = sizes.iter().map(|e| self.x(e, vars)?.int()).collect::<Run<Vec<_>>>()?; array(ty, &sizes, *more)? }
            E::Filled(ty, all) => List::array(ty.clone(), self.args(all, vars)?),
            E::Set(place, op, v, before, ty) => return self.set(place, *op, v, *before, ty.as_ref(), vars),
            E::If(test, a, b, ty) => { let v = if self.x(test, vars)?.bool()? { self.x(a, vars)? } else { self.x(b, vars)? }; match ty { Some(t) => cast(v, t, true)?, None => v } }
            E::Else(a, b) => { let v = self.x(a, vars)?; if v.is_null() { self.x(b, vars)? } else { v } }
            E::Not(e) => V::Bool(!self.x(e, vars)?.bool()?),
            E::Flip(e) => match self.x(e, vars)? { V::Long(n) => V::Long(!n), v if V::widths(&v, &v) == Some(0) => V::Int(!v.int()?), V::Null => return thrown("NullPointerException", ONLY),
                v => return thrown("ClassCastException", format!("Cannot apply [~] operation to type [{}]", v.class())) },
            E::Minus(e) => match self.x(e, vars)? { V::Long(n) => V::Long(n.wrapping_neg()), V::Float(n) => V::Float(-n), V::Double(n) => V::Double(-n), v if V::widths(&v, &v) == Some(0) => V::Int(v.int()?.wrapping_neg()), V::Null => return thrown("NullPointerException", ONLY),
                v => return thrown("ClassCastException", format!("Cannot apply [-] operation to type [{}]", v.class())) },
            E::Plus(e) => match self.x(e, vars)? { v @ (V::Long(_) | V::Float(_) | V::Double(_)) => v, v if V::widths(&v, &v) == Some(0) => V::Int(v.int()?), v => return thrown("ClassCastException", format!("Cannot apply [+] operation to type [{}]", v.class())) },
            E::Exactly(ty, x) => { let v = self.x(x, vars)?; if !v.is_null() && !instance(&v, ty) { return thrown("ClassCastException", format!("class {} cannot be cast to class {}", v.class(), ty.name())) } v }
            E::Cast(ty, explicit, e) => cast(self.x(e, vars)?, ty, *explicit)?,
            E::Instance(e, ty) => { let v = self.x(e, vars)?; V::Bool(matches!(ty, Ty::Def) || !v.is_null() && instance(&v, ty)) }
            E::Lambda(i, kept) => V::obj(Obj::Fun(Fun::Own(*i, kept.chunks_exact(2).map(|p| (p[1], vars[p[0]].clone())).collect()))),
            E::Ref(class, name) => V::obj(Obj::Fun(Fun::Ref(class.to_string(), name.to_string()))),
            E::Mine(i) => V::obj(Obj::Fun(Fun::Own(*i, vec![]))),
            E::Bound(e, name) => V::obj(Obj::Fun(Fun::Bound(self.x(e, vars)?, name.to_string()))),
        })
    }
    fn set(&self, place: &Place, op: Option<Op>, v: &E, before: bool, ty: Option<&Ty>, vars: &mut Vec<V>) -> Run<V> {
        // What it's in comes first, and is only worked out once.
        let (of, key) = match place { Place::Local(_) => (V::Null, V::Null), Place::Field(of, name) => (self.x(of, vars)?, V::Str(name.clone())), Place::Index(of, i) => { let of = self.x(of, vars)?; (of, self.x(i, vars)?) } };
        let get = |vars: &Vec<V>| match place { Place::Local(i) => Ok(vars[*i].clone()), Place::Field(_, name) => library::field(self, &of, name), Place::Index(..) => library::item(&of, &key) };
        let (old, new) = match op {
            None => (V::Null, self.x(v, vars)?),
            Some(op) => {
                let old = get(vars)?;
                let new = two(op, &old, &self.x(v, vars)?)?;
                // The place keeps its type, or without one the type of what was in it.
                let new = match ty { Some(Ty::Def) | None => like(new, &old)?, Some(t) => cast(new, t, true)? };
                (old, new)
            }
        };
        match place { Place::Local(i) => vars[*i] = new.clone(), Place::Field(_, name) => library::set_field(self, &of, name, new.clone())?, Place::Index(..) => library::set_item(&of, &key, new.clone())? }
        Ok(if before { old } else { new })
    }
}

fn array(ty: &Ty, sizes: &[i32], more: usize) -> Run<V> {
    let Some((n, rest)) = sizes.split_first() else { return Ok(V::Null) };
    if *n < 0 { return thrown("NegativeArraySizeException", n.to_string()) }
    limits::room(*n as usize * std::mem::size_of::<V>())?;
    let of = (0..rest.len() + more).fold(ty.clone(), |t, _| Ty::Array(Box::new(t)));
    let all = if rest.is_empty() { let none = if more > 0 { V::Null } else { match ty { Ty::Bool => V::Bool(false), Ty::Byte => V::Byte(0), Ty::Short => V::Short(0), Ty::Char => V::Char(0), Ty::Int => V::Int(0), Ty::Long => V::Long(0), Ty::Float => V::Float(0.0), Ty::Double => V::Double(0.0), _ => V::Null } }; vec![none; *n as usize] } else { (0..*n).map(|_| array(ty, rest, more)).collect::<Run<_>>()? };
    Ok(List::array(of, all))
}
pub fn instance(v: &V, ty: &Ty) -> bool {
    match ty {
        Ty::Def => true, Ty::Class(c) => match v { V::List(l) if l.of.is_some() => *c == "Object", v => is_a(v.class(), c) },
        Ty::Array(t) => matches!(v, V::List(l) if l.of.as_ref() == Some(t)),
        Ty::Bool => matches!(v, V::Bool(_)), Ty::Byte => matches!(v, V::Byte(_)), Ty::Short => matches!(v, V::Short(_)), Ty::Char => matches!(v, V::Char(_)), Ty::Int => matches!(v, V::Int(_)), Ty::Long => matches!(v, V::Long(_)), Ty::Float => matches!(v, V::Float(_)), Ty::Double => matches!(v, V::Double(_)), Ty::Void => false,
    }
}
/// Make a number of the same type as another.
fn like(v: V, of: &V) -> Run<V> { match of { V::Byte(_) => cast(v, &Ty::Byte, true), V::Short(_) => cast(v, &Ty::Short, true), V::Char(_) => cast(v, &Ty::Char, true), V::Int(_) => cast(v, &Ty::Int, true), V::Long(_) => cast(v, &Ty::Long, true), V::Float(_) => cast(v, &Ty::Float, true), V::Double(_) => cast(v, &Ty::Double, true), _ => Ok(v) } }
/// Make something of a type. Without `explicit`, a number never loses anything.
pub fn cast(v: V, ty: &Ty, explicit: bool) -> Run<V> {
    let width = |v: &V| V::widths(v, v);
    let cant = |v: &V| {
        let plain = match v { V::Byte(_) => "byte", V::Short(_) => "short", V::Char(_) => "char", V::Int(_) => "int", V::Long(_) => "long", V::Float(_) => "float", V::Double(_) => "double", V::Bool(_) => "boolean", v => v.class() };
        thrown("ClassCastException", format!("cannot {}cast def [{plain}] to {}", if explicit || *ty == Ty::Bool { "" } else { "implicitly " }, ty.name()))
    };
    let to = match ty { Ty::Class("Integer") => Ty::Int, Ty::Class("Long") => Ty::Long, Ty::Class("Double") => Ty::Double, Ty::Class("Float") => Ty::Float, Ty::Class("Short") => Ty::Short, Ty::Class("Byte") => Ty::Byte, Ty::Class("Character") => Ty::Char, Ty::Class("Boolean") => Ty::Bool, t => t.clone() };
    if to != *ty && v.is_null() { return Ok(v) }
    Ok(match (&to, v) {
        (Ty::Def | Ty::Void, v) => v,
        (Ty::Bool, v) => if v.is_null() { return thrown("NullPointerException", "Cannot invoke \"Object.getClass()\" because \"value\" is null") } else if let V::Bool(_) = v { v } else { return cant(&v) },
        (Ty::Class("String"), V::Char(c)) if explicit => V::text(String::from_utf16_lossy(&[c])),
        (Ty::Char, V::Str(s)) if explicit && s.encode_utf16().count() == 1 => V::Char(s.encode_utf16().next().unwrap_or(0)),
        (Ty::Class("String"), v) => if v.is_null() || matches!(v, V::Str(_)) { v } else { return cant(&v) },
        (Ty::Class(c), v) => if v.is_null() || is_a(v.class(), c) || matches!(&v, V::Obj(o) if matches!(**o, Obj::Fun(_) | Obj::Thing(_))) { v } else { return thrown("ClassCastException", format!("Cannot cast {} to {}", v.class(), ty.name())) },
        (Ty::Array(_), v) => if v.is_null() || matches!(&v, V::List(l) if l.of.is_some()) { v } else { return thrown("ClassCastException", format!("Cannot cast {} to {}", v.class(), ty.name())) },
        (_, V::Null) => return thrown("NullPointerException", "Cannot invoke \"Object.getClass()\" because \"value\" is null"),
        (to, v) => {
            let (Some(from), Some(wide)) = (width(&v), to.width()) else { return cant(&v) };
            // A char isn't a short, nor the other way around.
            let narrow = match (to, &v) { (Ty::Byte, V::Byte(_)) | (Ty::Short, V::Byte(_) | V::Short(_)) | (Ty::Char, V::Char(_)) => false, (Ty::Byte | Ty::Short | Ty::Char, _) => true, _ => from > wide };
            if narrow && !explicit { return cant(&v) }
            match to { Ty::Byte => V::Byte(v.int()? as i8), Ty::Short => V::Short(v.int()? as i16), Ty::Char => V::Char(v.int()? as u16), Ty::Int => V::Int(v.int()?), Ty::Long => V::Long(v.long()?), Ty::Float => V::Float(match v { V::Float(n) => n, V::Double(n) => n as f32, v => v.long()? as f32 }), _ => V::Double(v.double()?) }
        }
    })
}

impl K {
    pub fn value(&self) -> V { match self { K::Null => V::Null, K::Bool(b) => V::Bool(*b), K::Int(n) => V::Int(*n), K::Long(n) => V::Long(*n), K::Float(n) => V::Float(*n), K::Double(n) => V::Double(*n), K::Str(s) => V::Str(s.clone()), K::Regex(r) => V::obj(Obj::Pattern(r.0.clone(), r.1.to_string())) } }
}
/// What an expression comes to, if it's only of numbers and text that are written out.
/// What Java says of an operator with nothing on one of its sides.
const ONLY: &str = "Cannot invoke \"Object.getClass()\" because \"args[0]\" is null";
fn without<T>(left: &V) -> Run<T> { thrown("NullPointerException", format!("Cannot invoke \"Object.getClass()\" because \"{}\" is null", if left.is_null() { "left" } else { "right" })) }
fn fixed(e: &E) -> Option<V> {
    match e {
        E::Const(k @ (K::Int(_) | K::Long(_) | K::Float(_) | K::Double(_) | K::Str(_))) => Some(k.value()),
        E::Cast(ty, explicit, e) if ty.width().is_some() => cast(fixed(e)?, ty, *explicit).ok(),
        _ => None,
    }
}
/// Work out once what doesn't depend on anything. That fails for a division by zero, without running the script.
pub fn folded(e: E) -> Run<E> {
    let v = match &e {
        E::Two(op @ (Op::Add | Op::Sub | Op::Mul | Op::Div | Op::Rem | Op::Shl | Op::Shr | Op::Ushr | Op::And | Op::Or | Op::Xor), a, b) => { let (Some(a), Some(b)) = (fixed(a), fixed(b)) else { return Ok(e) }; two(*op, &a, &b)? }
        E::Minus(a) => match fixed(a) { Some(V::Long(n)) => V::Long(n.wrapping_neg()), Some(V::Float(n)) => V::Float(-n), Some(V::Double(n)) => V::Double(-n), Some(v) if v.is_number() => V::Int(v.int()?.wrapping_neg()), _ => return Ok(e) },
        E::Flip(a) => match fixed(a) { Some(V::Long(n)) => V::Long(!n), Some(v) if V::widths(&v, &v) == Some(0) => V::Int(!v.int()?), _ => return Ok(e) },
        _ => return Ok(e),
    };
    Ok(match v { V::Int(n) => E::Const(K::Int(n)), V::Long(n) => E::Const(K::Long(n)), V::Float(n) => E::Const(K::Float(n)), V::Double(n) => E::Const(K::Double(n)), V::Str(s) => E::Const(K::Str(s)), _ => e })
}

/// `a op b`.
pub fn two(op: Op, a: &V, b: &V) -> Run<V> {
    let cant = || thrown("ClassCastException", format!("Cannot apply [{}] operation to types [{}] and [{}].", op.text(), a.class(), b.class()));
    match op {
        Op::Eq | Op::Ne if let (V::Bool(_), n) | (n, V::Bool(_)) = (a, b) && n.is_number() => return thrown("ClassCastException", format!("Cannot cast java.lang.Boolean to {}", n.class())),
        Op::Eq => return Ok(V::Bool(a.same(b))), Op::Ne => return Ok(V::Bool(!a.same(b))),
        Op::Is | Op::IsNot if V::widths(a, b).is_some() => {
            // Java keeps one of each small number, and what's larger is only the same thing as itself.
            let one = a.class() == b.class() && a.same(b);
            if one && !(V::widths(a, b).is_some_and(|w| w < 2) && (-128..128).contains(&a.long()?)) { return unsupported(format!("[{}] of numbers in scripts; use [{}]", op.text(), if op == Op::Is { "==" } else { "!=" })) }
            return Ok(V::Bool(one == (op == Op::Is)))
        }
        Op::Is => return Ok(V::Bool(a.is(b))), Op::IsNot => return Ok(V::Bool(!a.is(b))),
        Op::Find | Op::Matches => {
            let (text, V::Obj(p)) = (a.str()?, b) else { return cant() };
            let Obj::Pattern(p, _) = &**p else { return cant() };
            return Ok(V::Bool(if op == Op::Find { p.has(&text) } else { p.all(&text) }))
        }
        Op::Add if let (V::Str(a), V::Str(b)) = (a, b) => { limits::room((a.len() + b.len()) * 2)?; return Ok(V::Str(format!("{a}{b}").into())) }
        Op::Add if matches!(a, V::Str(_)) || matches!(b, V::Str(_)) => return Ok(V::Str(format!("{a}{b}").into())),
        Op::Shl | Op::Shr | Op::Ushr => {
            if !matches!(V::widths(a, b), Some(0 | 1)) { return if a.is_null() || b.is_null() { without(a) } else { cant() } }
            let n = b.long()? as u32;
            return Ok(match a {
                V::Long(v) => V::Long(match op { Op::Shl => v.wrapping_shl(n), Op::Shr => v.wrapping_shr(n), _ => (*v as u64).wrapping_shr(n) as i64 }),
                v => { let v = v.int()?; V::Int(match op { Op::Shl => v.wrapping_shl(n), Op::Shr => v.wrapping_shr(n), _ => (v as u32).wrapping_shr(n) as i32 }) }
            })
        }
        Op::And | Op::Or | Op::Xor if let (V::Bool(a), V::Bool(b)) = (a, b) => return Ok(V::Bool(match op { Op::And => a & b, Op::Or => a | b, _ => a ^ b })),
        _ => {}
    }
    if let (x, y) = (a.as_int(), b.as_int()) && (x.is_some() || y.is_some()) && let (x, y) = (x.as_ref().unwrap_or(a), y.as_ref().unwrap_or(b)) && V::widths(x, y).is_some() {
        if matches!(op, Op::And | Op::Or | Op::Xor) { return thrown("ClassCastException", format!("Cannot convert [{}] to an integral value.", if a.as_int().is_some() { a } else { b }.class())) }
        return two(op, x, y);
    }
    if matches!(op, Op::And | Op::Or | Op::Xor) && (a.is_null() || b.is_null()) { return thrown("NullPointerException", "Cannot invoke \"Object.getClass()\" because \"o\" is null") }
    let Some(width) = V::widths(a, b) else { return if a.is_null() || b.is_null() { without(a) } else { cant() } };
    macro_rules! compared { ($a:expr, $b:expr) => { match op { Op::Lt => return Ok(V::Bool($a < $b)), Op::Le => return Ok(V::Bool($a <= $b)), Op::Gt => return Ok(V::Bool($a > $b)), Op::Ge => return Ok(V::Bool($a >= $b)), _ => {} } } }
    macro_rules! whole { ($kind:ident, $a:expr, $b:expr) => {{
        let (a, b) = ($a, $b);
        compared!(a, b);
        if b == 0 && matches!(op, Op::Div | Op::Rem) { return thrown("ArithmeticException", "/ by zero") }
        V::$kind(match op { Op::Add => a.wrapping_add(b), Op::Sub => a.wrapping_sub(b), Op::Mul => a.wrapping_mul(b), Op::Div => a.wrapping_div(b), Op::Rem => a.wrapping_rem(b), Op::And => a & b, Op::Or => a | b, _ => a ^ b })
    }} }
    macro_rules! real { ($kind:ident, $a:expr, $b:expr) => {{
        let (a, b) = ($a, $b);
        compared!(a, b);
        V::$kind(match op { Op::Add => a + b, Op::Sub => a - b, Op::Mul => a * b, Op::Div => a / b, Op::Rem => a % b, _ => return cant() })
    }} }
    let single = |v: &V| -> Run<f32> { Ok(match v { V::Float(n) => *n, v => v.long()? as f32 }) };
    Ok(match width { 0 => whole!(Int, a.int()?, b.int()?), 1 => whole!(Long, a.long()?, b.long()?), 2 => real!(Float, single(a)?, single(b)?), _ => real!(Double, a.double()?, b.double()?) })
}
