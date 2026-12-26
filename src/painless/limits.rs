//! What keeps a script or a template from taking the server with it: how long it runs, how much memory it uses, and how deep
//! things can be in each other. Elasticsearch leaves that to Java, and there a mistake in a script can stop the server.
use super::library::Fun;
use super::value::{Dict, List, Obj, Run, V, thrown};
use std::alloc::{GlobalAlloc, Layout};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

/// How long one run of a script can take.
const LONGEST: Duration = Duration::from_secs(30);
/// How much more memory there can be in use than when it started.
const MOST: isize = 64 << 20;
/// The stack of the threads that scripts run on, and how much of it they can use. The rest is for what a script calls.
pub const STACK: usize = 8 << 20;
const USED: usize = 5 << 20;
/// How deep lists and maps can be in each other, and how much there can be in what a script gives.
const DEEPEST: u32 = 500;
const LARGEST: u64 = 4_000_000;
/// The clock and the memory are looked at once in so many steps.
const STEPS: u32 = 1 << 10;

/// Counts the memory that each thread has asked for and not given back.
pub struct Counted;
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 { more(l.size() as isize); unsafe { mimalloc::MiMalloc.alloc(l) } }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 { more(l.size() as isize); unsafe { mimalloc::MiMalloc.alloc_zeroed(l) } }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) { more(-(l.size() as isize)); unsafe { mimalloc::MiMalloc.dealloc(p, l) } }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 { more(size as isize - l.size() as isize); unsafe { mimalloc::MiMalloc.realloc(p, l, size) } }
}
#[inline] fn more(n: isize) { let _ = HELD.try_with(|h| h.set(h.get().wrapping_add(n))); }

#[derive(Clone, Copy, PartialEq)]
enum Over { Nothing, Deep, Size, Time, Late, Regex }
struct State { floor: Cell<usize>,  deep: Cell<u32>, left: Cell<u32>, over: Cell<Over>, running: Cell<bool>, held: Cell<isize>, since: Cell<Option<Instant>>, until: Cell<Option<Instant>> }
thread_local! {
    static HELD: Cell<isize> = const { Cell::new(0) };
    static NOW: State = const { State { floor: Cell::new(0), deep: Cell::new(0), left: Cell::new(STEPS), over: Cell::new(Over::Nothing), running: Cell::new(false), held: Cell::new(0), since: Cell::new(None), until: Cell::new(None) } };
    /// The lists and maps that something was put in that may lead back to them, and that something if it wasn't clear.
    static TIED: RefCell<Vec<(Tied, Option<V>)>> = const { RefCell::new(vec![]) };
    static SPOILED: Cell<bool> = const { Cell::new(false) };
    static FALLING: RefCell<(bool, Vec<V>)> = const { RefCell::new((false, vec![])) };
}
impl Over {
    fn thrown<T>(self) -> Run<T> {
        match self {
            Over::Deep => thrown("StackOverflowError", "lists or maps that are too deep in each other, or in themselves"), Over::Size => thrown("OutOfMemoryError", format!("the script uses more than {} MB", MOST >> 20)),
            Over::Late => thrown(LATE, "Time exceeded"), Over::Regex => thrown("PainlessError", "a regular expression takes too many steps on this text"), _ => thrown("PainlessError", format!("Speir stops a script after {} seconds", LONGEST.as_secs())),
        }
    }
}
/// What a script ends with when the search has no time left.
pub const LATE: &str = "TimeExceededError";
/// What it ends with when it gives something that's inside itself.
pub const LOOPED: &str = "LoopedError";

/// While a script runs. One that asks a field with a script of its own starts another.
pub struct Turn { over: Over, running: bool, held: isize, since: Option<Instant>, /** How many of those tied are from before. */ tied: usize }
impl Turn {
    pub fn start() -> Turn { NOW.with(|s| { if !s.running.get() { s.floor.set(here().saturating_sub(USED)) } let t = Turn { tied: TIED.with(|t| t.borrow().len()), over: s.over.get(), running: s.running.get(), held: s.held.get(), since: s.since.get() }; s.over.set(Over::Nothing); s.running.set(true); s.since.set(None); s.held.set(HELD.get()); t }) }
}
impl Drop for Turn { fn drop(&mut self) { NOW.with(|s| { s.over.set(self.over); s.running.set(self.running); s.held.set(self.held); s.since.set(self.since) }) } }

/// About where the stack is now. It grows towards zero.
#[inline(always)] pub fn here() -> usize { let here = 0u8; std::ptr::from_ref(&here).addr() }
/// Where the stack ends for the script that's running.
pub fn floor() -> usize { NOW.with(|s| s.floor.get()) }
/// Whether there's enough of the stack left.
#[inline(always)] pub fn above(floor: usize) -> Run<()> { if here() < floor { NOW.with(|s| if s.over.get() == Over::Nothing { s.over.set(Over::Deep) }); return thrown("StackOverflowError", "functions or parts of the script that are too deep in each other") } Ok(()) }

/// Until when the scripts of this thread can run.
pub struct Until(Option<Instant>);
impl Until { pub fn new(at: Option<Instant>) -> Until { Until(NOW.with(|s| s.until.replace(at))) } pub fn now() -> Option<Instant> { NOW.with(|s| s.until.get()) } }
impl Drop for Until { fn drop(&mut self) { NOW.with(|s| s.until.set(self.0)) } }

impl State {
    fn look(&self) {
        self.left.set(STEPS);
        if self.over.get() != Over::Nothing || !self.running.get() { return }
        let now = Instant::now();
        if self.until.get().is_some_and(|u| now > u) { return self.over.set(Over::Late) }
        match self.since.get() { None => self.since.set(Some(now)), Some(s) if now - s > LONGEST => self.over.set(Over::Time), _ => {} }
    }
    #[inline] fn step(&self) { match self.left.get() { 0 => self.look(), n => self.left.set(n - 1) } }
    fn sound(&self) -> Run<()> { match self.over.get() { Over::Nothing => Ok(()), o => o.thrown() } }
}
/// Something was done that a script can do any number of times.
#[inline] pub fn step() -> Run<()> { NOW.with(|s| { s.step(); s.sound()?; if s.running.get() && HELD.get().wrapping_sub(s.held.get()) > MOST { s.over.set(Over::Size); return s.sound() } Ok(()) }) }
/// The same for something that's as much work as so many steps.
pub fn steps(n: usize) -> Run<()> { NOW.with(|s| s.left.set(s.left.get().saturating_sub(u32::try_from(n).unwrap_or(u32::MAX)))); step() }
/// Whether to go on, in the middle of something that can't fail. The script fails afterwards.
pub fn going() -> bool { NOW.with(|s| { s.step(); s.over.get() == Over::Nothing && fits(0) }) }
/// A regular expression gave up. That isn't the same as not matching.
pub fn gave_up() { NOW.with(|s| if s.running.get() && s.over.get() == Over::Nothing { s.over.set(Over::Regex) }) }
/// Whether there's room for this much more. When there isn't, the script ends.
pub fn fits(bytes: usize) -> bool { NOW.with(|s| { if !s.running.get() { return true } let fits = HELD.get().wrapping_sub(s.held.get()).saturating_add(isize::try_from(bytes).unwrap_or(isize::MAX)) <= MOST; if !fits && s.over.get() == Over::Nothing { s.over.set(Over::Size) } fits }) }
pub fn room(bytes: usize) -> Run<()> { if fits(bytes) { Ok(()) } else { Over::Size.thrown() } }

/// What scripts keep from one record to the next.
pub struct Kept(isize);
impl Kept {
    pub fn new() -> Kept { Kept(HELD.get()) }
    pub fn fits(&self) -> Run<()> { if HELD.get().wrapping_sub(self.0) > 4 * MOST { return thrown("OutOfMemoryError", format!("the scripts keep more than {} MB", (4 * MOST) >> 20)) } Ok(()) }
}

/// One step deeper into a list or map. There's none when it's too deep, and then the script ends.
pub struct Down;
impl Down {
    pub fn new() -> Option<Down> {
        NOW.with(|s| {
            s.step();
            if s.over.get() != Over::Nothing { return None }
            if s.deep.get() >= DEEPEST { if s.running.get() { s.over.set(Over::Deep) } return None }
            s.deep.set(s.deep.get() + 1);
            Some(Down)
        })
    }
}
impl Drop for Down { fn drop(&mut self) { NOW.with(|s| s.deep.set(s.deep.get() - 1)) } }

impl V {
    /// Whether it can have other things in it.
    pub fn holds(&self) -> bool { match self { V::List(_) | V::Map(_) | V::Set(_) => true, V::Obj(o) => !matches!(**o, Obj::Builder(_) | Obj::Pattern(..) | Obj::Matcher(_) | Obj::Stats(_) | Obj::Time(_) | Obj::Point(_) | Obj::Big(_) | Obj::Error(_) | Obj::Term(_)), _ => false } }
    fn at(&self) -> *const () { match self { V::List(l) => Rc::as_ptr(l).cast(), V::Map(d) | V::Set(d) => Rc::as_ptr(d).cast(), V::Obj(o) => Rc::as_ptr(o).cast(), _ => std::ptr::null() } }
    /// What's in it that can have other things in it.
    fn inside(&self, out: &mut Vec<V>) {
        let mut add = |v: &V| if v.holds() { out.push(v.clone()) };
        match self {
            V::List(l) => { l.all.borrow().iter().for_each(&mut add); if let Some((of, _)) = &l.part { add(of) } }
            V::Map(d) | V::Set(d) => { d.all.borrow().iter().for_each(|(k, v)| { add(&k.0); add(v) }); if let Some(v) = &d.view { add(&V::Map(v.of.clone())) } }
            V::Obj(o) => match &**o {
                Obj::Entry(k, v, d) => { add(k); add(&v.borrow()); if let Some(d) = d { add(&V::Map(d.clone())) } } Obj::Optional(Some(v)) => add(v), Obj::Stream(s) => if let Some(s) = &*s.borrow() { s.each().iter().for_each(&mut add) },
                Obj::Fun(f) => f.each(&mut add), Obj::Iter(i) => add(&i.borrow().over), Obj::Thing(t) => if let Some(v) = t.holds() { add(&v) }, _ => {}
            },
            _ => {}
        }
    }
}
impl Fun {
    fn each(&self, add: &mut dyn FnMut(&V)) {
        match self { Fun::Own(_, kept) => kept.iter().for_each(|(_, v)| add(v)), Fun::Bound(v, _) => add(v), Fun::By(a, b) => { add(a); if let Some(b) = b { add(b) } } Fun::Then(a, b) => { add(a); add(b) } Fun::Turned(Some(v)) | Fun::EntryKey(Some(v)) | Fun::EntryValue(Some(v)) => add(v), _ => {} }
    }
}

// ---- what's inside itself -----------------------------------------------------------------------------------------------
enum Tied { List(Weak<List>), Dict(Weak<Dict>) }
impl Tied { fn there(&self) -> Option<V> { Some(match self { Tied::List(l) => V::List(l.upgrade()?), Tied::Dict(d) => V::Map(d.upgrade()?) }) } }
/// Whether one of these leads to another, if that can be told by looking at so many.
fn leads(from: Vec<V>, to: *const (), mut most: usize) -> Option<bool> {
    let (mut left, mut seen) = (from, std::collections::HashSet::new());
    while let Some(v) = left.pop() {
        if v.at() == to { return Some(true) }
        if !seen.insert(v.at()) { continue }
        if most == 0 { return None }
        most -= 1;
        v.inside(&mut left);
    }
    Some(false)
}
fn tie(to: *const (), it: impl FnOnce() -> Tied, v: &V) {
    if !v.holds() { return }
    match leads(vec![v.clone()], to, 32) { Some(false) => {} Some(true) => TIED.with(|t| t.borrow_mut().push((it(), None))), None => TIED.with(|t| t.borrow_mut().push((it(), Some(v.clone())))) }
}
/// Something was put in a list or map. What's inside itself is never cleaned up otherwise.
pub fn put_in(l: &Rc<List>, v: &V) { tie(Rc::as_ptr(l).cast(), || Tied::List(Rc::downgrade(l)), v) }
pub fn put_in_map(d: &Rc<Dict>, v: &V) { tie(Rc::as_ptr(d).cast(), || Tied::Dict(Rc::downgrade(d)), v) }

/// After a run: whether what it gives makes sense, and what it had to begin with still does. What was inside itself is taken apart.
pub fn settle(turn: &Turn, gives: Run<V>, given: &[V]) -> Run<V> {
    let mut gives = gives.and_then(|v| NOW.with(State::sound).map(|()| v));
    if let Ok(v) = &gives && let Err(t) = fine(v) { gives = Err(t) }
    let tied = TIED.with(|t| t.borrow_mut().split_off(turn.tied));
    for (it, by) in tied {
        let Some(it) = it.there() else { continue };
        let mut inside = vec![];
        match by { Some(v) => inside.push(v), None => it.inside(&mut inside) }
        if leads(inside, it.at(), usize::MAX) != Some(true) { continue }
        if leads(given.iter().filter(|v| v.holds()).cloned().collect(), it.at(), usize::MAX) == Some(true) { SPOILED.set(true); if gives.is_ok() { gives = itself() } }
        // Taken out first, as this may be all that keeps it there.
        match &it { V::List(l) => drop(std::mem::take(&mut *l.all.borrow_mut())), V::Map(d) => drop(std::mem::take(&mut *d.all.borrow_mut())), _ => {} }
    }
    gives
}
/// Whether that was done to something that a script had to begin with, since this was last asked. It isn't whole anymore.
pub fn spoiled() -> bool { SPOILED.replace(false) }
fn itself<T>() -> Run<T> { thrown(LOOPED, "Iterable object is self-referencing itself") }
/// Whether something can be written: it isn't inside itself, too deep or too large.
pub fn fine(v: &V) -> Run<()> {
    /// How large each is with everything in it, or nothing while it's being looked at.
    fn size(v: &V, deep: u32, known: &mut HashMap<*const (), Option<u64>>) -> Run<u64> {
        match v { V::Str(s) => return Ok(1 + s.len() as u64 / 32), V::List(_) | V::Set(_) | V::Map(_) => {} V::Obj(o) => match &**o { Obj::Thing(t) if let Some(Ok(all)) = t.items() => return Ok(all.len() as u64), _ => return Ok(1) }, _ => return Ok(1) }
        match known.get(&v.at()) { Some(None) => return itself(), Some(Some(n)) => return Ok(*n), None => {} }
        // As it's inside itself, or has too much in it.
        if deep == 0 { return Over::Deep.thrown() }
        known.insert(v.at(), None);
        let mut n = 1u64;
        let mut add = |v: &V| -> Run<()> { n = n.saturating_add(size(v, deep - 1, known)?); Ok(()) };
        match v { V::List(l) => l.all.borrow().iter().try_for_each(&mut add)?, V::Set(d) => d.keys().iter().try_for_each(&mut add)?, V::Map(d) => d.pairs().iter().try_for_each(|(k, v)| { add(k)?; add(v) })?, _ => {} }
        known.insert(v.at(), Some(n));
        Ok(n)
    }
    if !v.holds() { return Ok(()) }
    if size(v, DEEPEST, &mut HashMap::new())? > LARGEST { return thrown("OutOfMemoryError", "a script gives more than fits in an answer") }
    Ok(())
}

// ---- letting go ---------------------------------------------------------------------------------------------------------
/// Let go of what was in something one by one, as going down into it could take more of the stack than there is.
fn let_go(all: &mut dyn Iterator<Item = V>) {
    let mut first = false;
    let added = FALLING.try_with(|f| { let mut f = f.borrow_mut(); first = !std::mem::replace(&mut f.0, true); f.1.extend(all) });
    if added.is_err() || !first { return }
    while let Some(v) = FALLING.with(|f| { let v = f.borrow_mut().1.pop(); v }) { drop(v) }
    FALLING.with(|f| f.borrow_mut().0 = false);
}
impl Drop for List { fn drop(&mut self) { let all = self.all.get_mut(); if self.part.is_some() || all.iter().any(V::holds) { let part = self.part.take().map(|p| p.0); let_go(&mut std::mem::take(all).into_iter().chain(part).filter(V::holds)) } } }
impl Drop for Dict { fn drop(&mut self) { let all = self.all.get_mut(); if all.iter().any(|(k, v)| k.0.holds() || v.holds()) { let_go(&mut std::mem::take(all).into_iter().flat_map(|(k, v)| [k.0, v]).filter(V::holds)) } } }
impl Drop for Obj {
    fn drop(&mut self) {
        let take = |v: &mut V| std::mem::replace(v, V::Null);
        match self {
            Obj::Entry(k, v, _) => let_go(&mut [take(k), take(v.get_mut())].into_iter().filter(V::holds)), Obj::Optional(Some(v)) if v.holds() => let_go(&mut std::iter::once(take(v))),
            Obj::Fun(Fun::Own(_, kept)) => let_go(&mut std::mem::take(kept).into_iter().map(|k| k.1).filter(V::holds)), Obj::Fun(Fun::Bound(v, _) | Fun::Turned(Some(v)) | Fun::EntryKey(Some(v)) | Fun::EntryValue(Some(v))) => let_go(&mut std::iter::once(take(v))),
            Obj::Fun(Fun::By(a, b)) => let_go(&mut std::iter::once(take(a)).chain(b.take())), Obj::Fun(Fun::Then(a, b)) => let_go(&mut [take(a), take(b)].into_iter()),
            Obj::Stream(s) => if let Some(s) = s.get_mut().take() { let_go(&mut s.all().into_iter().filter(V::holds)) },
            _ => {}
        }
    }
}
