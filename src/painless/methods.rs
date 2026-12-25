//! The methods that scripts can call on what they have, with the types of what each takes and gives: Java's own and the few that
//! Painless adds, a class on each line.
use super::{Ty, also, class_named, short};
use std::collections::HashMap;
use std::sync::LazyLock;

pub struct Method { pub takes: Vec<Ty>, pub gives: Ty }
/// By class and by name, one for each number of arguments.
type Table = HashMap<&'static str, HashMap<&'static str, Vec<Method>>>;
static ALL: LazyLock<Table> = LazyLock::new(|| table(|class| Some(class).filter(|c| !c.starts_with("static "))));
static FIXED: LazyLock<Table> = LazyLock::new(|| table(|class| class.strip_prefix("static ")));
fn table(which: impl Fn(&'static str) -> Option<&'static str>) -> Table {
    let mut all = Table::new();
    for line in include_str!("methods.txt").lines() {
        let Some((class, methods)) = line.split_once(": ").and_then(|(class, methods)| Some((which(class)?, methods))) else { continue };
        for m in methods.split(' ') {
            let Some((name, (takes, gives))) = m.split_once('(').and_then(|(name, rest)| Some((name, rest.split_once(')')?))) else { continue };
            let takes: Vec<Ty> = if takes.is_empty() { vec![] } else { takes.split(',').map(ty).collect() };
            all.entry(class).or_default().entry(name).or_default().push(Method { takes, gives: ty(gives) });
        }
    }
    all
}
/// A type by its name. One that scripts here can't name can be anything.
fn ty(name: &'static str) -> Ty {
    if let Some(of) = name.strip_suffix("[]") { return Ty::Array(Box::new(ty(of))) }
    match name { "boolean" => Ty::Bool, "byte" => Ty::Byte, "short" => Ty::Short, "char" => Ty::Char, "int" => Ty::Int, "long" => Ty::Long, "float" => Ty::Float, "double" => Ty::Double, "void" => Ty::Void, c => class_named(c).map_or(Ty::Def, Ty::Class) }
}
/// A method of a class, or of one that it is as well.
pub fn find(class: &str, name: &str, n: usize) -> Option<&'static Method> {
    let class = short(class);
    std::iter::once(class).chain(also(class).iter().copied()).chain(["Object"]).find_map(|c| ALL.get(c)?.get(name)?.iter().find(|m| m.takes.len() == n))
}
/// A static method of a class. (In the table there's `static` before those.)
pub fn fixed(class: &str, name: &str, n: usize) -> Option<&'static Method> { FIXED.get(short(class))?.get(name)?.iter().find(|m| m.takes.len() == n) }
/// What reading `.name` gives, if there's a method for that: [getName] or [isName].
pub fn getter(class: &str, name: &str) -> Option<Ty> { ["get", "is"].iter().find_map(|way| find(class, &format!("{way}{}", capital(name)), 0)).map(|m| m.gives.clone()) }
pub fn capital(name: &str) -> String { let mut c = name.chars(); c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect()) }
