//! Looking at what the names in a script mean, and at what type things have as far as that shows from reading it.
use super::read::{self, Body, Is, Op, S, X};
use super::value::{Run, Thrown, argument, thrown, unsupported};
use super::run::folded;
use super::{Ty, full_name};
use crate::analysis::java::Pattern;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub enum K { Null, Bool(bool), Int(i32), Long(i64), Float(f32), Double(f64), Str(Arc<str>), Regex(Regex) }
#[derive(Clone)]
pub struct Regex(pub Arc<Pattern>, pub Arc<str>);
impl std::fmt::Debug for Regex { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "/{}/", self.1) } }
#[derive(Debug, Clone)]
pub enum E {
    Const(K), Local(usize), Class(&'static str, String), List(Vec<E>), Map(Vec<(E, E)>),
    Field(Box<E>, Arc<str>, bool), Index(Box<E>, Box<E>), Method(Box<E>, Arc<str>, Vec<E>, bool), Static(&'static str, Arc<str>, Vec<E>), Own(usize, Vec<E>), Host(Arc<str>, Vec<E>), New(&'static str, Vec<E>), Array(Ty, Vec<E>, usize), Filled(Ty, Vec<E>),
    /// Give a place a value. With an operator, one worked out from what it had. `true`: this is what it had before.
    Set(Place, Option<Op>, Box<E>, bool, Option<Ty>),
    Not(Box<E>), Flip(Box<E>), Minus(Box<E>), Plus(Box<E>), Two(Op, Box<E>, Box<E>), If(Box<E>, Box<E>, Box<E>, Option<Ty>), Else(Box<E>, Box<E>), Cast(Ty, bool, Box<E>), /** Of this class already, or it fails. */ Exactly(Ty, Box<E>), Instance(Box<E>, Ty),
    /// A function, with the variables around it that it uses.
    Lambda(usize, Vec<usize>), Ref(Arc<str>, Arc<str>), Mine(usize), Bound(Box<E>, Arc<str>),
}
#[derive(Debug, Clone)]
pub enum Place { Local(usize), Field(Box<E>, Arc<str>), Index(Box<E>, Box<E>) }
#[derive(Debug, Clone)]
pub enum D {
    Do(E), Return(Option<E>), If(E, Vec<D>, Vec<D>), While(E, Vec<D>), Until(Vec<D>, E), For(Vec<D>, Option<E>, Option<E>, Vec<D>), Each(usize, Ty, E, Vec<D>), Break, Continue, Throw(E), Try(Vec<D>, Vec<(String, usize, Vec<D>)>),
}
#[derive(Debug, Default)]
pub struct Fun { pub slots: usize, pub takes: Vec<Ty>, pub gives: Option<Ty>, pub body: Vec<D> }
/// A script that's ready to run.
#[derive(Debug)]
pub struct Program { pub main: Fun, pub functions: Vec<Fun>, pub text: String, /** Which of the names it's given it uses. */ pub uses: BTreeSet<String> }

/// What a script is given, by name, and what it can call. `gives` is the type of its answer.
pub struct Given<'a> { pub names: &'a [(&'a str, Ty)], pub calls: &'a [(&'a str, &'a [Ty])], pub gives: Ty }

/// Read a script for a certain use, or say what's wrong with it, and where.
pub fn program(text: &str, given: &Given) -> Result<Program, (Thrown, Option<usize>)> {
    if text.len() < 1000 { return made(text, given) }
    // How deep it goes is only known once it's read, and a long one could need more of the stack than there is.
    std::thread::scope(|s| match std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(s, || made(text, given)) { Ok(t) => t.join().unwrap_or_else(|_| Err((Thrown { class: "UnsupportedError", why: "Speir can't read this script".into() }, None))), Err(_) => made(text, given) })
}
/// How deep expressions can be in each other.
const DEEPEST: usize = 1000;
fn made(text: &str, given: &Given) -> Result<Program, (Thrown, Option<usize>)> {
    let script = read::read(text).map_err(|(t, at)| (t, Some(at)))?;
    let mut l = Lower { own: HashMap::new(), done: vec![], given, scopes: vec![], uses: Default::default(), deep: 0, wrong: None };
    lowered(&mut l, text, script).map_err(|t| (t, l.wrong))
}
fn lowered(l: &mut Lower, text: &str, script: read::Script) -> Run<Program> {
    let given = l.given;
    for (i, f) in script.functions.iter().enumerate() {
        if l.own.insert((f.name.clone(), f.takes.len()), (i, f.gives.clone(), f.takes.iter().map(|t| t.0.clone()).collect())).is_some() { return argument(format!("Function [{}] is already defined.", f.name)) }
        l.done.push(Fun::default());
    }
    for (i, f) in script.functions.iter().enumerate() {
        l.scopes = vec![Scope::default()];
        for (ty, name) in &f.takes { l.declare(name, ty.clone(), false)?; }
        let body = l.whole(&f.body, &f.gives)?;
        if f.gives != Ty::Void && !ends(&body) { return argument(format!("not all paths provide a return value for function [{}] with [{}] parameters", f.name, f.takes.len())) }
        l.done[i] = Fun { slots: l.scopes[0].most, takes: f.takes.iter().map(|t| t.0.clone()).collect(), gives: Some(f.gives.clone()), body };
    }
    l.scopes = vec![Scope::default()];
    for (name, ty) in given.names { l.declare(name, ty.clone(), true)?; }
    l.uses.clear();
    let body = l.whole(&script.body, &given.gives)?;
    Ok(Program { main: Fun { slots: l.scopes[0].most, takes: vec![], gives: Some(given.gives.clone()), body }, functions: std::mem::take(&mut l.done), text: text.into(), uses: std::mem::take(&mut l.uses) })
}

/// The variables of one function. A lambda has its own, and gets those around it that it uses.
#[derive(Default)]
struct Scope { names: Vec<(String, usize, Ty, bool)>, most: usize, /** Those from outside, and the place they have here. */ kept: Vec<usize>, /** What a loop goes through, one at a time: these can't be changed. */ each: Vec<String> }
/// How strict a place is about the type of what it's given: a variable takes what loses nothing (`Kept`), what a function takes and
/// gives can also go into and out of a class such as [Integer] (`Passed`), and a cast can lose something (`Asked`).
#[derive(Clone, Copy, PartialEq)]
enum How { Kept, Passed, Asked }
struct Lower<'a> { own: HashMap<(String, usize), (usize, Ty, Vec<Ty>)>, done: Vec<Fun>, given: &'a Given<'a>, scopes: Vec<Scope>, uses: BTreeSet<String>, deep: usize, /** Where the expression is that something is wrong with. */ wrong: Option<usize> }

/// Whether nothing after these is ever reached.
fn ends(body: &[D]) -> bool {
    match body.last() {
        Some(D::Return(_) | D::Throw(_)) => true, Some(D::If(_, a, b)) => ends(a) && ends(b), Some(D::Try(b, c)) => ends(b) && c.iter().all(|c| ends(&c.2)),
        Some(D::While(E::Const(K::Bool(true)), b) | D::For(_, None, _, b)) => !breaks(b), _ => false,
    }
}
fn breaks(body: &[D]) -> bool { body.iter().any(|d| match d { D::Break => true, D::If(_, a, b) => breaks(a) || breaks(b), D::Try(b, c) => breaks(b) || c.iter().any(|c| breaks(&c.2)), _ => false }) }
/// Whether what follows in the same block is never reached.
fn leaves(d: &D) -> bool { matches!(d, D::Break | D::Continue) || ends(std::slice::from_ref(d)) || matches!(d, D::If(_, a, b) if a.last().is_some_and(leaves) && b.last().is_some_and(leaves)) }

impl Lower<'_> {
    fn declare(&mut self, name: &str, ty: Ty, fixed: bool) -> Run<usize> {
        if self.scopes.iter().any(|s| s.names.iter().any(|n| n.0 == name)) { return argument(format!("variable [{name}] is already defined")) }
        let scope = self.scopes.last_mut().expect("there's always one");
        let slot = scope.most;
        scope.most += 1;
        scope.names.push((name.into(), slot, ty, fixed));
        Ok(slot)
    }
    fn find(&mut self, name: &str) -> Option<(usize, Ty, bool)> { let at = self.scopes.len() - 1; self.find_in(at, name) }
    fn find_in(&mut self, at: usize, name: &str) -> Option<(usize, Ty, bool)> {
        if let Some((_, slot, ty, fixed)) = self.scopes[at].names.iter().find(|n| n.0 == name) { if at == 0 && *fixed { self.uses.insert(name.into()); } return Some((*slot, ty.clone(), *fixed)) }
        if at == 0 { return None }
        let (outer, ty, _) = self.find_in(at - 1, name)?;
        let scope = &mut self.scopes[at];
        let slot = scope.most;
        scope.most += 1;
        scope.names.insert(0, (name.into(), slot, ty.clone(), true));
        scope.kept.push(outer);
        // Where it is here, for when the function is called.
        scope.kept.push(slot);
        Some((slot, ty, true))
    }
    /// The body of a function: the last thing in it is what it gives, if that's an expression.
    fn whole(&mut self, body: &[S], gives: &Ty) -> Run<Vec<D>> { self.statements(body, Some(gives)) }
    fn statements(&mut self, body: &[S], last: Option<&Ty>) -> Run<Vec<D>> {
        let mut out: Vec<D> = vec![];
        for (i, s) in body.iter().enumerate() {
            if out.last().is_some_and(leaves) { return argument("extraneous statement: no statement can follow it") }
            let give = last.filter(|t| i + 1 == body.len() && **t != Ty::Void);
            self.statement(s, give, last, &mut out)?;
        }
        Ok(out)
    }
    fn block(&mut self, body: &[S], gives: Option<&Ty>) -> Run<Vec<D>> { self.last_block(body, None, gives) }
    /// The same for one that's the last thing in a function, so the last thing in it is what that gives.
    fn last_block(&mut self, body: &[S], give: Option<&Ty>, gives: Option<&Ty>) -> Run<Vec<D>> {
        let mark = self.mark();
        let mut out = vec![];
        for (i, s) in body.iter().enumerate() { if out.last().is_some_and(leaves) { return argument("extraneous statement: no statement can follow it") } self.statement(s, give.filter(|_| i + 1 == body.len()), gives, &mut out)?; }
        self.leave(mark);
        Ok(out)
    }
    fn mark(&self) -> (usize, usize) { self.scopes.last().map_or((0, 0), |s| (s.names.len(), s.kept.len())) }
    /// Forget what was declared since. Names from outside are put first, and stay.
    fn leave(&mut self, (names, kept): (usize, usize)) { if let Some(s) = self.scopes.last_mut() { s.names.truncate(names + (s.kept.len() - kept) / 2) } }
    fn test(&mut self, x: &X) -> Run<E> { self.to(x, &Ty::Bool, How::Kept) }
    /// `give`: this is the last statement, and what it comes to is the answer. `gives`: what a [return] has to be.
    fn statement(&mut self, s: &S, give: Option<&Ty>, gives: Option<&Ty>, out: &mut Vec<D>) -> Run<()> {
        let mark = self.mark();
        let d = match s {
            S::Declare(ty, names) => {
                if *ty == Ty::Void { return argument("Invalid type [void]") }
                for (name, v, _) in names {
                    let e = match v { Some(v) => self.to(v, ty, How::Kept)?, None => E::Const(match ty { Ty::Bool => K::Bool(false), Ty::Long => K::Long(0), Ty::Float => K::Float(0.0), Ty::Double => K::Double(0.0), Ty::Byte | Ty::Short | Ty::Char | Ty::Int => K::Int(0), _ => K::Null }) };
                    let e = if v.is_none() && matches!(ty, Ty::Byte | Ty::Short | Ty::Char) { E::Cast(ty.clone(), true, Box::new(e)) } else { e };
                    let slot = self.declare(name, ty.clone(), false)?;
                    out.push(D::Do(E::Set(Place::Local(slot), None, Box::new(e), false, None)));
                }
                return Ok(())
            }
            S::Do(x) => {
                // A choice of two takes on the type that's needed.
                if let (Some(give), Is::If(..) | Is::Else(..)) = (give, &x.is) { out.push(D::Return(Some(self.to(x, give, How::Passed)?))); return Ok(()) }
                let (e, ty) = self.x(x)?;
                if let Some(give) = give { if ty == Ty::Void { D::Do(e) } else { if matches!(x.is, Is::Null) && *give != Ty::Def { return thrown("ClassCastException", format!("Cannot cast from [java.lang.Object] to [{}].", give.name())) } D::Return(Some(self.fit(e, &ty, give, How::Passed)?)) } }
                else if matches!(x.is, Is::Set(..) | Is::Change(..) | Is::Step(..) | Is::Method(..) | Is::Call(..) | Is::New(..)) { D::Do(e) }
                else { return argument(if let Is::Field(..) = x.is { "not a statement: result of dot operator [.] not used".into() } else { format!("not a statement: result not used from {}", described(x)) }) }
            }
            S::Return(None) => { if let Some(g) = gives.filter(|g| **g != Ty::Void) { return thrown("ClassCastException", format!("cannot cast from [{}] to [void]", g.name())) } D::Return(None) }
            S::Return(Some(x)) => match gives { Some(Ty::Void) => { let ty = self.x(x)?.1; return thrown("ClassCastException", format!("Cannot cast from [{}] to [void].", ty.name())) } Some(g) => D::Return(Some(self.to(x, g, How::Passed)?)), None => D::Return(Some(self.x(x)?.0)) },
            S::If(x, a, b) => { let test = self.test(x)?; if matches!(test, E::Const(K::Bool(_))) { return argument("extraneous if block") } D::If(test, self.last_block(a, give, gives)?, match b { Some(b) => self.last_block(b, give, gives)?, None => vec![] }) }
            S::While(x, b) => { let test = self.test(x)?; D::While(test, self.block(b, gives)?) }
            S::Until(b, x) => { let b = self.block(b, gives)?; D::Until(b, self.test(x)?) }
            S::For(first, test, step, b) => {
                let mut start = vec![];
                match first.as_deref() { Some(S::Do(x)) => start.push(D::Do(self.x(x)?.0)), Some(s) => self.statement(s, None, gives, &mut start)?, None => {} }
                let test = test.as_ref().map(|x| self.test(x)).transpose()?;
                let step = step.as_ref().map(|x| Ok(self.x(x)?.0)).transpose()?;
                D::For(start, test, step, self.block(b, gives)?)
            }
            S::Each(ty, name, of, b) => {
                let of = self.x(of)?.0;
                let slot = self.declare(name, ty.clone(), false)?;
                self.scopes.last_mut().expect("there's always one").each.push(name.clone());
                let b = self.block(b, gives)?;
                self.scopes.last_mut().expect("there's always one").each.pop();
                D::Each(slot, ty.clone(), of, b)
            }
            S::Break => D::Break, S::Continue => D::Continue, S::Throw(x) => D::Throw(self.x(x)?.0),
            S::Try(b, catches) => {
                let b = self.last_block(b, give, gives)?;
                let mut all = vec![];
                for (class, name, c) in catches {
                    let mark = self.mark();
                    let slot = self.declare(name, Ty::Def, false)?;
                    let c = self.last_block(c, give, gives)?;
                    self.leave(mark);
                    all.push((class.clone(), slot, c));
                }
                D::Try(b, all)
            }
        };
        // The variable of a loop is gone after it.
        self.leave(mark);
        out.push(d);
        Ok(())
    }
    /// What `x` comes to, as a value of the type that's needed. Of a choice of two, each becomes one of that type.
    fn to(&mut self, x: &X, ty: &Ty, how: How) -> Run<E> {
        match &x.is {
            Is::If(t, a, b) => return Ok(E::If(Box::new(self.test(t)?), Box::new(self.to(a, ty, how)?), Box::new(self.to(b, ty, how)?), None)),
            Is::Else(a, b) => {
                needed(a, b)?;
                let from = self.x(a)?.1;
                if ty.width().is_some() || *ty == Ty::Bool { return argument("Elvis operator cannot return primitives") }
                if !matches!(a.is, Is::If(..) | Is::Else(..)) && (from.width().is_some() || from == Ty::Bool) { return argument("Extraneous elvis operator. LHS is a primitive.") }
                return Ok(E::Else(Box::new(self.to(a, ty, how)?), Box::new(self.to(b, ty, how)?)))
            }
            _ => {}
        }
        // A number that's written out can become a smaller one that it fits in.
        let small = match &x.is { Is::Int(n) => Some(*n), Is::Minus(m) if let Is::Int(n) = m.is => n.checked_neg(), _ => None };
        let small = small.is_some_and(|n| match ty { Ty::Byte => i8::try_from(n).is_ok(), Ty::Short => i16::try_from(n).is_ok(), Ty::Char => u16::try_from(n).is_ok(), _ => false });
        let (e, from) = self.x(x)?;
        self.fit(e, &from, ty, if small { How::Asked } else { how })
    }
    /// Make a value of the type that's needed, or say why that can't be.
    fn fit(&self, e: E, from: &Ty, to: &Ty, how: How) -> Run<E> {
        let cant = || thrown("ClassCastException", format!("Cannot cast from [{}] to [{}].", from.name(), to.name()));
        if *from == Ty::Void || *to == Ty::Void { return cant() }
        if matches!(e, E::Const(K::Null)) && (to.width().is_some() || *to == Ty::Bool) { return argument(format!("Cannot cast null to a primitive type [{}].", to.name())) }
        if from == to || *to == Ty::Def { return Ok(e) }
        let cast = |e| Ok(E::Cast(to.clone(), how == How::Asked, Box::new(e)));
        if *from == Ty::Def { return cast(e) }
        // Into and out of [Integer] and the like only where that's allowed, and only when it loses nothing.
        let (a, b) = if how == How::Passed { (plain(from), plain(to)) } else { (from.clone(), to.clone()) };
        match (&a, &b) {
            _ if a == b => Ok(e),
            (Ty::Class("String"), Ty::Char) | (Ty::Char, Ty::Class("String")) if how == How::Asked => if matches!(&e, E::Const(K::Str(s)) if s.encode_utf16().count() != 1) { cant() } else { cast(e) },
            (x, y) if let (Some(m), Some(n)) = (x.width(), y.width()) => if how == How::Asked { cast(e) } else if m < n || m == 0 && y == &Ty::Int || matches!((x, y), (Ty::Byte, Ty::Short)) { Ok(E::Cast(b.clone(), true, Box::new(e))) } else { cant() },
            (x, Ty::Class("Object")) if how == How::Passed || matches!(x, Ty::Class(_) | Ty::Array(_)) => Ok(e),
            (x, Ty::Class("Number")) if how == How::Passed && x.width().is_some() && *x != Ty::Char => Ok(e),
            (Ty::Class(x), Ty::Class(y)) if super::also(x).contains(y) => Ok(e),
            (Ty::Class(x), Ty::Class(y)) if how == How::Asked && (*x == "Object" || super::also(y).contains(x)) => Ok(E::Exactly(to.clone(), Box::new(e))),
            (Ty::Array(x), Ty::Array(y)) if matches!(**y, Ty::Def | Ty::Class("Object")) && x.width().is_none() && **x != Ty::Bool => Ok(e),
            (Ty::Class("Object"), Ty::Array(_)) if how == How::Asked => Ok(E::Exactly(to.clone(), Box::new(e))),
            _ => cant(),
        }
    }
    fn all(&mut self, xs: &[X]) -> Run<Vec<E>> { xs.iter().map(|x| { let (e, ty) = self.x(x)?; if ty == Ty::Void { return thrown("ClassCastException", "Cannot cast from [void] to [def].") } Ok(e) }).collect() }
    fn x(&mut self, x: &X) -> Run<(E, Ty)> {
        self.deep += 1;
        // Something like [a + b + c + …] is as deep as it's long.
        if self.deep > DEEPEST { return thrown("IllegalArgumentException", "the script is nested too deeply") }
        let out = self.x_in(x);
        if out.is_err() { self.wrong.get_or_insert(x.at); }
        self.deep -= 1;
        out
    }
    fn x_in(&mut self, x: &X) -> Run<(E, Ty)> {
        let string = || Ty::Class("String");
        Ok(match &x.is {
            Is::Null => (E::Const(K::Null), Ty::Def), Is::Bool(b) => (E::Const(K::Bool(*b)), Ty::Bool), Is::Int(n) => (E::Const(K::Int(*n)), Ty::Int), Is::Long(n) => (E::Const(K::Long(*n)), Ty::Long), Is::Float(n) => (E::Const(K::Float(*n)), Ty::Float), Is::Double(n) => (E::Const(K::Double(*n)), Ty::Double),
            Is::Str(s) => (E::Const(K::Str(s.as_str().into())), string()),
            Is::Regex(s, flags) => {
                let flags: Vec<&str> = flags.chars().map(|c| match c { 'i' => "CASE_INSENSITIVE", 'm' => "MULTILINE", 's' => "DOTALL", 'x' => "COMMENTS", 'l' => "LITERAL", 'c' => "CANON_EQ", 'u' => "UNICODE_CASE", 'd' => "UNIX_LINES", _ => "UNICODE_CHARACTER_CLASS" }).collect();
                let p = Pattern::new(s, &flags.join("|")).or_else(|e| argument(format!("Error compiling regex: {}", e.reason)))?;
                (E::Const(K::Regex(Regex(Arc::new(p), s.as_str().into()))), Ty::Class("Pattern"))
            }
            Is::Name(n) => match self.find(n) { Some((slot, ty, _)) => (E::Local(slot), ty), None => return argument(format!("cannot resolve symbol [{n}]")) },
            Is::Class(c) => return argument(format!("cannot resolve symbol [{c}]")),
            Is::List(all) => (E::List(self.all(all)?), Ty::Class("ArrayList")),
            Is::Map(all) => { let mut out = vec![]; for (k, v) in all { out.push((self.x(k)?.0, self.x(v)?.0)) } (E::Map(out), Ty::Class("HashMap")) }
            Is::Field(of, name, safe) => {
                if let Is::Class(c) = &of.is { let class = named(c)?; let ty = super::library::constant(class, name).map(|v| kind(&v)).ok_or(()).or_else(|()| argument(format!("static field [{}, {name}] not found", full_name(class))))?; return Ok((E::Class(class, name.clone()), ty)) }
                let (e, ty) = self.x(of).map(open)?;
                if let Ty::Class(c) = ty && let Some(all) = super::readable(c) { return all.iter().find(|(n, _)| n == name).map(|(_, ty)| (E::Field(Box::new(e), name.as_str().into(), *safe), ty.clone())).ok_or(()).or_else(|()| argument(format!("field [{}, {name}] not found", full_name(c)))) }
                if ty.width().is_some() || ty == Ty::Bool { return argument(format!("field [{}, {name}] not found", ty.name())) }
                let gives = match (&ty, kin(&ty)) {
                    (Ty::Def, _) => Ty::Def,
                    (Ty::Array(_), _) if name == "length" => Ty::Int,
                    (Ty::Class(c), kin) => match (super::methods::getter(c, name), kin) {
                        // What can be read by its name and set in another way isn't read by its name.
                        (Some(_), _) if super::methods::find(c, &format!("set{}", super::methods::capital(name)), 1).is_some_and(|m| m.gives != Ty::Void) => return argument(format!("Illegal set shortcut on field [{name}] for type [{}].", full_name(c))),
                        (Some(ty), _) => ty, (None, Ty::Class("List")) if name == "length" => Ty::Int, (None, Ty::Class("Map" | "List")) => Ty::Def,
                        _ => return argument(format!("field [{}, {name}] not found", full_name(c))),
                    },
                    _ => return argument(format!("field [{}, {name}] not found", ty.name())),
                };
                if *safe && (gives.width().is_some() || gives == Ty::Bool) { return argument("Result of null safe operator must be nullable") }
                (E::Field(Box::new(e), name.as_str().into(), *safe), gives)
            }
            Is::Index(of, i) => { let (e, ty) = self.x(of)?; let i = self.x(i)?.0; (E::Index(Box::new(e), Box::new(i)), if let Ty::Array(of) = ty { *of } else { Ty::Def }) }
            Is::Method(of, name, args, safe) => {
                if let Is::Class(c) = &of.is {
                    let class = named(c)?;
                    let known = super::methods::fixed(class, name, args.len());
                    if !super::library::is_static(class, name, args.len()) { return if known.is_some() { unsupported(format!("[{class}.{name}] in scripts")) } else { argument(format!("static method [{}, {name}/{}] not found", full_name(class), args.len())) } }
                    let args = match known { Some(m) => args.iter().zip(&m.takes).map(|(x, to)| self.to(x, to, How::Passed)).collect::<Run<_>>()?, None => self.all(args)? };
                    return Ok((E::Static(class, name.as_str().into(), args), known.map_or(Ty::Double, |m| m.gives.clone())))
                }
                let (e, ty) = self.x(of).map(open)?;
                if let Ty::Class(c) = ty && let Some(all) = super::readable(c) {
                    let found = all.iter().find(|(n, ty)| args.is_empty() && *name == if *ty == Ty::Bool { getter(n).replacen("get", "is", 1) } else { getter(n) });
                    return found.map(|(_, ty)| (E::Method(Box::new(e), name.as_str().into(), vec![], *safe), ty.clone())).ok_or(()).or_else(|()| argument(format!("member method [{}, {name}/0] not found", full_name(c))))
                }
                let (args, out) = match &ty {
                    Ty::Def => (self.all(args)?, Ty::Def),
                    ty => {
                        let Some(m) = (if let Ty::Class(c) = &boxed(ty) { super::methods::find(c, name, args.len()) } else { None }) else { return argument(format!("member method [{}, {name}/{}] not found", ty.name(), args.len())) };
                        (args.iter().zip(&m.takes).map(|(x, to)| self.to(x, to, How::Passed)).collect::<Run<_>>()?, m.gives.clone())
                    }
                };
                if *safe && (out.width().is_some() || out == Ty::Bool) { return argument("Result of null safe operator must be nullable") }
                (E::Method(Box::new(e), name.as_str().into(), args, *safe), out)
            }
            Is::Call(name, args) => {
                let n = args.len();
                if let Some((i, ty, takes)) = self.own.get(&(name.clone(), n)).cloned() { return Ok((E::Own(i, args.iter().zip(&takes).map(|(x, to)| self.to(x, to, How::Passed)).collect::<Run<_>>()?), ty)) }
                let Some(f) = self.given.calls.iter().find(|f| f.0 == name && f.1.len() == n) else { return argument(format!("Unknown call [{name}] with [{n}] arguments.")) };
                let args = args.iter().zip(f.1).map(|(x, to)| self.to(x, to, How::Passed)).collect::<Run<_>>()?;
                (E::Host(f.0.into(), args), if name == "emit" { Ty::Void } else if ["$", "field"].contains(&name.as_str()) { Ty::Def } else if name == "metadata" { Ty::Class("Metadata") } else if name == "parse" { Ty::Long } else { Ty::Double })
            }
            Is::New(class, args) => {
                let class = named(class)?;
                if !super::library::is_new(class, args.len()) { return argument(format!("constructor [{}, <init>/{}] not found", full_name(class), args.len())) }
                (E::New(class, self.all(args)?), Ty::Class(class))
            }
            Is::Array(ty, sizes, more) => {
                let sizes = sizes.iter().map(|x| self.to(x, &Ty::Int, How::Passed)).collect::<Run<Vec<_>>>()?;
                let whole = (0..sizes.len() + more).fold(ty.clone(), |t, _| Ty::Array(Box::new(t)));
                (E::Array(ty.clone(), sizes, *more), whole)
            }
            Is::Filled(ty, all) => { let all = all.iter().map(|x| self.to(x, ty, How::Passed)).collect::<Run<Vec<_>>>()?; (E::Filled(ty.clone(), all), Ty::Array(Box::new(ty.clone()))) }
            Is::Set(to, v) => {
                let (place, ty) = self.place(to)?;
                (E::Set(place, None, Box::new(self.to(v, &ty, How::Kept)?), false, None), ty)
            }
            Is::Change(to, op, v) => {
                let (v, mut from) = self.x(v)?;
                if matches!(v, E::Const(K::Null)) { from = Ty::Class("Object") }
                let (place, ty) = self.place(to)?;
                // (With [&=] two booleans are fine, and with [&] they aren't.)
                let made = if ty == Ty::Bool && from == Ty::Bool && matches!(op, Op::And | Op::Or) { Ty::Bool } else { self.check(*op, &ty, &from)? };
                if made == string() && !matches!(ty, Ty::Def | Ty::Class("String")) { return self.fit(v, &made, &ty, How::Asked).and_then(|_| thrown("ClassCastException", format!("Cannot cast from [java.lang.String] to [{}].", ty.name()))) }
                (E::Set(place, Some(*op), Box::new(v), false, Some(ty.clone())), ty)
            }
            Is::Step(to, by, after) => {
                let (place, ty) = self.place(to)?;
                if ty == Ty::Bool || matches!(ty, Ty::Class(_) | Ty::Array(_)) && (ty != string() || *by < 0) { return thrown("ClassCastException", format!("Cannot cast from [{}] to [int].", ty.name())) }
                (E::Set(place, Some(if *by > 0 { Op::Add } else { Op::Sub }), Box::new(E::Const(K::Int(1))), *after, Some(ty.clone())), ty)
            }
            Is::Not(x) => (E::Not(Box::new(self.test(x)?)), Ty::Bool),
            Is::Flip(x) => { let (e, ty) = self.x(x)?; let ty = self.number("bitwise not operator [~]", &ty)?; if matches!(ty, Ty::Float | Ty::Double) { return thrown("ClassCastException", format!("cannot apply the bitwise not operator [~] to the type [{}]", ty.name())) } (folded(E::Flip(Box::new(e)))?, ty) }
            Is::Minus(x) => { let (e, ty) = self.x(x)?; let ty = self.number("subtraction operator [-]", &ty)?; (folded(E::Minus(Box::new(e)))?, ty) }
            Is::Plus(x) => { let (e, ty) = self.x(x)?; (E::Plus(Box::new(e)), self.number("addition operator [+]", &ty)?) }
            Is::Two(op, a, b) => {
                if matches!(op, Op::Eq | Op::Ne | Op::Is | Op::IsNot) && matches!((&a.is, &b.is), (Is::Null, Is::Null)) { return argument("extraneous comparison of [null] constants") }
                let ((a, mut x), (b, mut y)) = (self.x(a)?, self.x(b)?);
                for (e, ty) in [(&a, &mut x), (&b, &mut y)] { if matches!(e, E::Const(K::Null)) { *ty = Ty::Class("Object") } }
                // Of two plain numbers it's the numbers that count, and otherwise whether they're one and the same thing.
                let op = &match op { Op::Is if x.width().is_some() && y.width().is_some() => Op::Eq, Op::IsNot if x.width().is_some() && y.width().is_some() => Op::Ne, op => *op };
                if matches!(op, Op::Both | Op::Either) { return Ok((E::Two(*op, Box::new(self.fit(a, &x, &Ty::Bool, How::Kept)?), Box::new(self.fit(b, &y, &Ty::Bool, How::Kept)?)), Ty::Bool)) }
                let ty = self.check(*op, &x, &y)?;
                (folded(E::Two(*op, Box::new(a), Box::new(b)))?, ty)
            }
            Is::If(x, a, b) => {
                let test = self.test(x)?;
                let ((a, x), (b, y)) = (self.x(a)?, self.x(b)?);
                let ty = either(&a, &x, &b, &y)?;
                (E::If(Box::new(test), Box::new(a), Box::new(b), ty.width().is_some().then(|| ty.clone())), ty)
            }
            Is::Else(a, b) => {
                needed(a, b)?;
                let ((a, x), (b, y)) = (self.x(a)?, self.x(b)?);
                if x.width().is_some() || x == Ty::Bool { return argument("Extraneous elvis operator. LHS is a primitive.") }
                let ty = either(&a, &x, &b, &y)?;
                (E::Else(Box::new(a), Box::new(b)), ty)
            }
            Is::Cast(ty, x) => {
                (self.to(x, ty, How::Asked)?, ty.clone())
            }
            Is::Instance(x, ty) => { let e = self.x(x)?.0; (E::Instance(Box::new(e), ty.clone()), Ty::Bool) }
            Is::Lambda(takes, body) => {
                self.scopes.push(Scope::default());
                for (ty, name) in takes { self.declare(name, ty.clone().unwrap_or(Ty::Def), false)?; }
                let body = match body {
                    Body::One(x) => { let (e, ty) = self.x(x)?; vec![if ty == Ty::Void { D::Do(e) } else { D::Return(Some(e)) }] }
                    Body::Many(b) => { let b = self.whole(b, &Ty::Def)?; if !ends(&b) { return argument("not all paths return a value for lambda") } b }
                };
                let scope = self.scopes.pop().expect("just put there");
                self.done.push(Fun { slots: scope.most, takes: takes.iter().map(|t| t.0.clone().unwrap_or(Ty::Def)).collect(), gives: None, body });
                (E::Lambda(self.done.len() - 1, scope.kept), Ty::Def)
            }
            Is::Ref(class, name) if class == "this" => match self.own.iter().find(|(k, _)| k.0 == *name) { Some((_, (i, ..))) => (E::Mine(*i), Ty::Def), None => return argument(format!("function reference [this::{name}] not found")) },
            Is::Ref(class, name) => {
                if let Some((slot, ..)) = self.find(class) { return Ok((E::Bound(Box::new(E::Local(slot)), name.as_str().into()), Ty::Def)) }
                (E::Ref(super::short(class).into(), name.as_str().into()), Ty::Def)
            }
        })
    }
    fn place(&mut self, x: &X) -> Run<(Place, Ty)> {
        Ok(match &x.is {
            // (What a script is given can be changed, but not from inside a lambda.)
            Is::Name(n) if self.scopes.last().is_some_and(|s| s.each.contains(n)) => return argument(format!("Variable [{n}] is read-only.")),
            Is::Name(n) => match self.find(n) { Some((_, _, true)) if self.scopes.len() > 1 => return argument(format!("invalid assignment: cannot assign a value to the read-only variable [{n}]")), Some((slot, ty, _)) => (Place::Local(slot), ty), None => return argument(format!("cannot resolve symbol [{n}]")) },
            Is::Field(of, name, _) => {
                if matches!(of.is, Is::Class(_)) { return argument(format!("invalid assignment: cannot assign a value to the static field [{name}]")) }
                let (e, ty) = self.x(of).map(open)?;
                if let Ty::Class(c) = ty && super::readable(c).is_some() { return argument(format!("Illegal shortcut on field [{name}] for type [{}]", full_name(c))) }
                (Place::Field(Box::new(e), name.as_str().into()), Ty::Def)
            }
            Is::Index(of, i) => { let (e, ty) = self.x(of)?; (Place::Index(Box::new(e), Box::new(self.x(i)?.0)), if let Ty::Array(of) = ty { *of } else { Ty::Def }) }
            _ => return argument("invalid assignment: cannot assign a value"),
        })
    }
    fn number(&self, what: &str, ty: &Ty) -> Run<Ty> { match ty { Ty::Def => Ok(Ty::Def), t => t.width().map(Ty::wide).ok_or(()).or_else(|()| thrown("ClassCastException", format!("cannot apply the {what} to the type [{}]", t.name()))) } }
    /// What an operator makes of two types.
    fn check(&self, op: Op, a: &Ty, b: &Ty) -> Run<Ty> {
        let cant = |what: &str| thrown("ClassCastException", format!("cannot apply the {what} operator [{}] to the types [{}] and [{}]", op.text(), a.name(), b.name()));
        if *a == Ty::Void || *b == Ty::Void { return thrown("ClassCastException", "Cannot cast from [void] to [def].") }
        // What isn't known until it runs goes with anything. The classes of numbers aren't calculated with.
        let wide = match (a.width(), b.width()) { _ if *a == Ty::Def || *b == Ty::Def => Some(Ty::Def), (Some(x), Some(y)) => Some(Ty::wide(x.max(y))), _ => None };
        let real = matches!(a, Ty::Float | Ty::Double) || matches!(b, Ty::Float | Ty::Double);
        let whole = |t: &Ty| *t == Ty::Def || t.width().is_some_and(|w| w < 2);
        match op {
            Op::Add if *a == Ty::Class("String") || *b == Ty::Class("String") => Ok(Ty::Class("String")),
            Op::Add | Op::Sub | Op::Mul | Op::Div | Op::Rem => match wide { Some(t) => Ok(t), None => cant(match op { Op::Add => "addition", Op::Sub => "subtraction", Op::Mul => "multiplication", Op::Div => "division", _ => "remainder" }) },
            Op::Shl | Op::Shr | Op::Ushr => match wide { None => cant("shift"), _ if !whole(a) || !whole(b) => cant("shift"), Some(Ty::Def) => Ok(Ty::Def), Some(_) => Ok(a.width().map_or(Ty::Def, Ty::wide)) },
            Op::And | Op::Or | Op::Xor => match wide { _ if *a == Ty::Bool && *b == Ty::Bool && op == Op::Xor => Ok(Ty::Bool), None => cant("bitwise"), Some(t) if real && t != Ty::Def => cant("bitwise"), Some(t) => Ok(t) },
            Op::Lt | Op::Le | Op::Gt | Op::Ge => match wide { Some(_) => Ok(Ty::Bool), None => cant(match op { Op::Lt => "less than", Op::Le => "less than or equals", Op::Gt => "greater than", _ => "greater than or equals" }) },
            Op::Find | Op::Matches => if matches!(a, Ty::Def | Ty::Class("String")) && matches!(b, Ty::Def | Ty::Class("Pattern")) { Ok(Ty::Bool) } else { cant(if op == Op::Find { "find" } else { "match" }) },
            _ => { let plain = |t: &Ty| *t == Ty::Bool || t.width().is_some(); if wide.is_none() && a != b && (plain(a) || plain(b)) { cant(if matches!(op, Op::Eq | Op::Is) { "equals" } else { "not equals" }) } else { Ok(Ty::Bool) } }
        }
    }
}
/// The type that a class like [Integer] is for.
fn plain(t: &Ty) -> Ty { match t { Ty::Class("Integer") => Ty::Int, Ty::Class("Long") => Ty::Long, Ty::Class("Double") => Ty::Double, Ty::Class("Float") => Ty::Float, Ty::Class("Short") => Ty::Short, Ty::Class("Byte") => Ty::Byte, Ty::Class("Character") => Ty::Char, Ty::Class("Boolean") => Ty::Bool, t => t.clone() } }
/// The other way around: the class that has the methods of a plain value.
fn boxed(t: &Ty) -> Ty { match t { Ty::Int => Ty::Class("Integer"), Ty::Long => Ty::Class("Long"), Ty::Double => Ty::Class("Double"), Ty::Float => Ty::Class("Float"), Ty::Short => Ty::Class("Short"), Ty::Byte => Ty::Class("Byte"), Ty::Char => Ty::Class("Character"), Ty::Bool => Ty::Class("Boolean"), t => t.clone() } }
/// The kind of list or map that a class is, for what its methods give.
fn kin(t: &Ty) -> Ty { match t { Ty::Class("ArrayList" | "LinkedList") => Ty::Class("List"), Ty::Class("HashMap" | "TreeMap" | "LinkedHashMap" | "SortedMap") => Ty::Class("Map"), t => t.clone() } }
/// The type of one of two values, when nothing says what's needed.
fn either(a: &E, x: &Ty, b: &E, y: &Ty) -> Run<Ty> {
    let of = |e: &E, t: &Ty| if matches!(e, E::Const(K::Null)) { Ty::Class("Object") } else { t.clone() };
    let (x, y) = (of(a, x), of(b, y));
    if x == Ty::Void || y == Ty::Void { return argument("a conditional needs values") }
    if x == y || y == Ty::Def { return Ok(y) }
    if x == Ty::Def { return Ok(x) }
    if let (Some(m), Some(n)) = (x.width(), y.width()) {
        if matches!((&x, &y), (Ty::Byte, Ty::Short) | (Ty::Short, Ty::Byte)) { return thrown("ClassCastException", format!("cannot apply the conditional operator [?:] to the types [{}] and [{}]", x.name(), y.name())) }
        return Ok(Ty::wide(m.max(n)))
    }
    for t in [&x, &y] { if *t == Ty::Bool || t.width().is_some() { return thrown("ClassCastException", format!("Cannot cast from [{}] to [java.lang.Object].", t.name())) } }
    Ok(Ty::Class("Object"))
}
/// Whether an `?:` makes sense at all.
fn needed(a: &X, b: &X) -> Run<()> {
    if matches!(a.is, Is::Null) { return argument("Extraneous elvis operator. LHS is null.") }
    if matches!(a.is, Is::Bool(_) | Is::Int(_) | Is::Long(_) | Is::Float(_) | Is::Double(_) | Is::Str(_)) { return argument("Extraneous elvis operator. LHS is a constant.") }
    if matches!(b.is, Is::Null) { return argument("Extraneous elvis operator. RHS is null.") }
    Ok(())
}
fn named(class: &str) -> Run<&'static str> { super::class_named(class).ok_or(()).or_else(|()| argument(format!("cannot resolve symbol [{class}]"))) }
fn getter(name: &str) -> String { let mut c = name.chars(); format!("get{}{}", c.next().unwrap_or_default().to_uppercase(), c.as_str()) }
fn kind(v: &super::V) -> Ty { use super::V; match v { V::Bool(_) => Ty::Bool, V::Byte(_) => Ty::Byte, V::Short(_) => Ty::Short, V::Char(_) => Ty::Char, V::Int(_) => Ty::Int, V::Long(_) => Ty::Long, V::Float(_) => Ty::Float, V::Double(_) => Ty::Double, V::Str(_) => Ty::Class("String"), v => super::class_named(super::short(v.class())).map_or(Ty::Def, Ty::Class) } }
/// What `metadata()` gives has other fields for each kind of script, so those are only known when it runs.
fn open((e, ty): (E, Ty)) -> (E, Ty) { (e, if ty == Ty::Class("Metadata") { Ty::Def } else { ty }) }
fn described(x: &X) -> String {
    match &x.is {
        Is::Two(op, ..) => format!("{} operation [{}]", match op { Op::Add => "addition", Op::Sub => "subtraction", Op::Mul => "multiplication", Op::Div => "division", Op::Rem => "remainder", Op::Eq => "equals", Op::Ne => "not equals", Op::Both => "boolean and", Op::Either => "boolean or", Op::Lt => "less than", Op::Le => "less than or equals", Op::Gt => "greater than", Op::Ge => "greater than or equals", _ => "binary" }, op.text()),
        Is::Name(n) => format!("variable [{n}]"), Is::Null => "null constant".into(), Is::Bool(_) => "boolean constant".into(), Is::Int(_) | Is::Long(_) | Is::Float(_) | Is::Double(_) => "numeric constant".into(), Is::Str(_) => "string constant".into(), Is::Index(..) => "brace operator".into(), _ => "expression".into(),
    }
}
