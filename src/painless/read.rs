//! Reading a script: from its text to what it says, before looking at what the names in it mean.
use super::Ty;
use super::value::{Run, Thrown, argument};

#[derive(Clone, Debug, PartialEq)]
enum T { Id(String), Int(String, u32), Dec(String), Str(String), Regex(String, String), Op(&'static str), End }
#[derive(Clone, Debug)]
struct Token { t: T, at: usize }

const OPS: [&str; 54] = [">>>=", ">>>", "<<=", ">>=", "===", "!==", "==~", "->", "::", "?.", "?:", "++", "--", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "&&", "||", "==", "!=", "<=", ">=", "=~", "<<", ">>", "{", "}", "[", "]", "(", ")", ".", ",", ";", ":", "?", "<", ">", "=", "+", "-", "*", "/", "%", "&", "|", "^", "!", "~"];

fn syntax<T>(why: impl Into<String>) -> Run<T> { argument(why) }

fn tokens(s: &str) -> Run<Vec<Token>> {
    let b = s.as_bytes();
    let (mut out, mut i): (Vec<Token>, usize) = (vec![], 0);
    while i < b.len() {
        let at = i;
        let c = b[i];
        if c.is_ascii_whitespace() { i += 1; continue }
        if s[i..].starts_with("//") { i += s[i..].find(['\n', '\r']).unwrap_or(s.len() - i); continue }
        if s[i..].starts_with("/*") { i += s[i..].find("*/").map(|n| n + 2).ok_or(()).or_else(|()| syntax("unexpected end of script in a comment"))?; continue }
        let after_dot = matches!(out.last(), Some(Token { t: T::Op("." | "?."), .. }));
        let t = if c.is_ascii_alphabetic() || c == b'_' {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') { i += 1 }
            T::Id(s[at..i].into())
        } else if c == b'$' { i += 1; T::Id("$".into()) }
        else if after_dot && c.is_ascii_digit() { while i < b.len() && b[i].is_ascii_digit() { i += 1 } T::Int(s[at..i].into(), 10) }
        else if c.is_ascii_digit() { number(s, &mut i)? }
        else if c == b'"' || c == b'\'' {
            let mut text = String::new();
            i += 1;
            loop {
                let Some(ch) = s[i..].chars().next() else { return syntax(format!("unexpected character [{}].", &s[at..])) };
                i += ch.len_utf8();
                match ch {
                    _ if ch == c as char => break,
                    '\\' => match s[i..].chars().next() { Some(e) if e == '\\' || e == c as char => { text.push(e); i += 1 } _ => return syntax(format!("unexpected character [{}]. The only valid escape sequences in strings starting with [{}] are [\\\\] and [\\{0}].", &s[at..i + s[i..].chars().next().map_or(0, char::len_utf8)], c as char)) },
                    ch => text.push(ch),
                }
            }
            T::Str(text)
        } else if c == b'/' && regex_next(&out) {
            i += 1;
            let mut text = String::new();
            loop {
                let Some(ch) = s[i..].chars().next().filter(|c| *c != '\n') else { return syntax(format!("unexpected character [{}].", &s[at..])) };
                i += ch.len_utf8();
                match ch { '/' => break, '\\' => { let e = s[i..].chars().next().filter(|c| *c != '\n').ok_or(()).or_else(|()| syntax("a regex that doesn't end"))?; i += e.len_utf8(); if e != '/' { text.push('\\') } text.push(e) } ch => text.push(ch) }
            }
            let flags = i;
            while i < b.len() && b"cilmsUux".contains(&b[i]) { i += 1 }
            T::Regex(text, s[flags..i].into())
        } else if let Some(op) = OPS.iter().find(|o| s[i..].starts_with(**o)) { i += op.len(); T::Op(op) }
        else { return syntax(format!("unexpected character [{}].", s[i..].chars().next().unwrap_or_default())) };
        out.push(Token { t, at });
    }
    out.push(Token { t: T::End, at: s.len() });
    Ok(out)
}
/// Whether a slash here starts a regex: not after something that can be divided.
fn regex_next(before: &[Token]) -> bool {
    // (After a word such as [return] there can be one, and not after a name.)
    if let [.., Token { t: T::Id(w), .. }] = before && WORDS.contains(&w.as_str()) && !matches!(before, [.., Token { t: T::Op("." | "?."), .. }, _]) { return true }
    !matches!(before.last(), Some(Token { t: T::Id(_) | T::Int(..) | T::Dec(_) | T::Str(_) | T::Regex(..) | T::Op(")" | "]"), .. }))
}
fn number(s: &str, i: &mut usize) -> Run<T> {
    let (b, at) = (s.as_bytes(), *i);
    let digits = |i: &mut usize| while *i < b.len() && b[*i].is_ascii_digit() { *i += 1 };
    if b[at] == b'0' && b.get(at + 1).is_some_and(|c| *c | 32 == b'x') {
        *i += 2;
        while *i < b.len() && b[*i].is_ascii_hexdigit() { *i += 1 }
        let end = *i;
        if b.get(*i).is_some_and(|c| *c | 32 == b'l') { *i += 1; return Ok(T::Int(format!("{}l", &s[at + 2..end]), 16)) }
        return Ok(T::Int(s[at + 2..end].into(), 16))
    }
    digits(i);
    let mut whole = true;
    if b.get(*i) == Some(&b'.') && b.get(*i + 1).is_some_and(u8::is_ascii_digit) { whole = false; *i += 1; digits(i) }
    if b.get(*i).is_some_and(|c| *c | 32 == b'e') {
        let mut j = *i + 1;
        if b.get(j).is_some_and(|c| b"+-".contains(c)) { j += 1 }
        if b.get(j).is_some_and(u8::is_ascii_digit) { whole = false; *i = j; digits(i) }
    }
    if whole && at + 1 < *i && b[at] == b'0' && s[at..*i].bytes().all(|c| c < b'8') { let end = *i; if b.get(*i).is_some_and(|c| *c | 32 == b'l') { *i += 1; return Ok(T::Int(format!("{}l", &s[at + 1..end]), 8)) } return Ok(T::Int(s[at + 1..end].into(), 8)) }
    if b.get(*i).is_some_and(|c| b"lLfFdD".contains(c)) && (whole || b[*i] | 32 != b'l') { *i += 1; if whole && b[*i - 1] | 32 != b'l' { whole = false } }
    if b.get(*i).is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_') { return syntax(format!("invalid sequence of tokens near ['{}'].", &s[at..=*i])) }
    let text = s[at..*i].to_lowercase();
    Ok(if whole { T::Int(text, 10) } else { T::Dec(text) })
}

// ---- what a script says ---------------------------------------------------------------------------------------------
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op { Mul, Div, Rem, Add, Sub, Find, Matches, Shl, Shr, Ushr, Lt, Le, Gt, Ge, Eq, Ne, Is, IsNot, And, Xor, Or, Both, Either }
impl Op {
    pub fn text(self) -> &'static str { match self { Op::Mul => "*", Op::Div => "/", Op::Rem => "%", Op::Add => "+", Op::Sub => "-", Op::Find => "=~", Op::Matches => "==~", Op::Shl => "<<", Op::Shr => ">>", Op::Ushr => ">>>", Op::Lt => "<", Op::Le => "<=", Op::Gt => ">", Op::Ge => ">=", Op::Eq => "==", Op::Ne => "!=", Op::Is => "===", Op::IsNot => "!==", Op::And => "&", Op::Xor => "^", Op::Or => "|", Op::Both => "&&", Op::Either => "||" } }
}
/// From the ones that bind most to those that bind least.
const LEVELS: [&[(&str, Op)]; 12] = [
    &[("*", Op::Mul), ("/", Op::Div), ("%", Op::Rem)], &[("+", Op::Add), ("-", Op::Sub)], &[("=~", Op::Find), ("==~", Op::Matches)], &[("<<", Op::Shl), (">>", Op::Shr), (">>>", Op::Ushr)],
    &[("<", Op::Lt), ("<=", Op::Le), (">", Op::Gt), (">=", Op::Ge)], &[], &[("==", Op::Eq), ("!=", Op::Ne), ("===", Op::Is), ("!==", Op::IsNot)], &[("&", Op::And)], &[("^", Op::Xor)], &[("|", Op::Or)], &[("&&", Op::Both)], &[("||", Op::Either)],
];
/// Where the one with `instanceof` is among them.
const INSTANCE: usize = 5;

#[derive(Clone, Debug)]
pub struct X { pub at: usize, pub is: Is }
#[derive(Clone, Debug)]
pub enum Is {
    Null, Bool(bool), Int(i32), Long(i64), Float(f32), Double(f64), Str(String), Regex(String, String),
    Name(String), Class(String), List(Vec<X>), Map(Vec<(X, X)>),
    Field(Box<X>, String, bool), Index(Box<X>, Box<X>), Method(Box<X>, String, Vec<X>, bool), Call(String, Vec<X>), New(String, Vec<X>), Array(Ty, Vec<X>, usize), Filled(Ty, Vec<X>),
    Set(Box<X>, Box<X>), Change(Box<X>, Op, Box<X>), Step(Box<X>, i32, bool),
    Not(Box<X>), Flip(Box<X>), Minus(Box<X>), Plus(Box<X>), Two(Op, Box<X>, Box<X>), If(Box<X>, Box<X>, Box<X>), Else(Box<X>, Box<X>), Cast(Ty, Box<X>), Instance(Box<X>, Ty),
    Lambda(Vec<(Option<Ty>, String)>, Body), Ref(String, String),
}
#[derive(Clone, Debug)]
pub enum Body { One(Box<X>), Many(Vec<S>) }
#[derive(Clone, Debug)]
pub enum S {
    Declare(Ty, Vec<(String, Option<X>, usize)>), Do(X), Return(Option<X>), If(X, Vec<S>, Option<Vec<S>>), While(X, Vec<S>), Until(Vec<S>, X), For(Option<Box<S>>, Option<X>, Option<X>, Vec<S>), Each(Ty, String, X, Vec<S>),
    Break, Continue, Throw(X), Try(Vec<S>, Vec<(String, String, Vec<S>)>),
}
#[derive(Debug)]
pub struct Function { pub gives: Ty, pub name: String, pub takes: Vec<(Ty, String)>, pub body: Vec<S> }
pub struct Script { pub functions: Vec<Function>, pub body: Vec<S> }

/// What's wrong comes with where it is.
pub fn read(s: &str) -> Result<Script, (Thrown, usize)> {
    let mut p = Reader { t: tokens(s).map_err(|t| (t, 0))?, i: 0, s, deep: 0 };
    p.script().map_err(|t| (t, p.at()))
}
struct Reader<'a> { t: Vec<Token>, i: usize, s: &'a str, deep: usize }
impl Reader<'_> {
    fn script(&mut self) -> Run<Script> {
        let mut functions = vec![];
        while let Some(f) = self.function()? { functions.push(f) }
        let mut body = vec![];
        while *self.now() != T::End { body.push(self.statement()?) }
        if body.is_empty() && functions.is_empty() { return if self.s.trim().is_empty() { syntax("invalid function definition: found no statements for function [execute] with [0] parameters") } else { self.unexpected() } }
        Ok(Script { functions, body })
    }
}

impl Reader<'_> {
    fn now(&self) -> &T { &self.t[self.i].t }
    fn ahead(&self, n: usize) -> &T { &self.t[(self.i + n).min(self.t.len() - 1)].t }
    fn at(&self) -> usize { self.t[self.i].at }
    fn next(&mut self) -> T { let t = self.now().clone(); if self.i + 1 < self.t.len() { self.i += 1 } t }
    fn is(&self, op: &str) -> bool { matches!(self.now(), T::Op(o) if *o == op) }
    fn word(&self, w: &str) -> bool { matches!(self.now(), T::Id(o) if o == w) }
    fn take(&mut self, op: &str) -> bool { let is = self.is(op); if is { self.next(); } is }
    fn take_word(&mut self, w: &str) -> bool { let is = self.word(w); if is { self.next(); } is }
    fn need(&mut self, op: &str) -> Run<()> { if self.take(op) { Ok(()) } else { self.unexpected_but(op) } }
    fn shown(&self) -> String { let end = self.t.get(self.i + 1).map_or(self.s.len(), |t| t.at); match self.now() { T::End => "<EOF>".into(), _ => self.s[self.at()..end].trim().into() } }
    fn unexpected<A>(&self) -> Run<A> { if *self.now() == T::End { return syntax("unexpected end of script.") } syntax(format!("unexpected token ['{}'] was expecting one of [<EOF>].", self.shown())) }
    fn unexpected_but<A>(&self, op: &str) -> Run<A> { if *self.now() == T::End { return syntax("unexpected end of script.") } syntax(format!("unexpected token ['{}'] was expecting one of ['{op}'].", self.shown())) }
    fn name(&mut self) -> Run<String> { match self.now() { T::Id(n) if !WORDS.contains(&n.as_str()) => { let n = n.clone(); self.next(); Ok(n) } _ => syntax(format!("invalid sequence of tokens near ['{}'].", self.shown())) } }

    /// A type from the token `n` further on, and how many tokens it is.
    fn type_from(&self, mut n: usize) -> Option<(Ty, usize)> {
        let start = n;
        let T::Id(first) = self.ahead(n) else { return None };
        n += 1;
        let mut ty = match Ty::simple(first) {
            Some(t) => t,
            None => {
                let mut name = first.clone();
                // The longest that is the name of a class.
                let mut found = super::class_named(&name).map(|c| (c, n));
                while let (T::Op("."), T::Id(more)) = (self.ahead(n), self.ahead(n + 1)) { name = format!("{name}.{more}"); n += 2; if let Some(c) = super::class_named(&name) { found = Some((c, n)) } }
                let (class, end) = found?;
                n = end;
                Ty::Class(class)
            }
        };
        while matches!((self.ahead(n), self.ahead(n + 1)), (T::Op("["), T::Op("]"))) { ty = Ty::Array(Box::new(ty)); n += 2 }
        Some((ty, n - start))
    }
    fn function(&mut self) -> Run<Option<Function>> {
        let Some((gives, n)) = self.type_from(0) else { return Ok(None) };
        let (T::Id(name), T::Op("(")) = (self.ahead(n).clone(), self.ahead(n + 1)) else { return Ok(None) };
        self.i += n + 2;
        let mut takes = vec![];
        while !self.take(")") {
            let Some((ty, n)) = self.type_from(0) else { return self.unexpected() };
            self.i += n;
            takes.push((ty, self.name()?));
            if !self.is(")") { self.need(",")? }
        }
        Ok(Some(Function { gives, name, takes, body: self.block()? }))
    }
    fn block(&mut self) -> Run<Vec<S>> {
        self.need("{")?;
        let mut out = vec![];
        while !self.take("}") { if *self.now() == T::End { return self.unexpected_but("}") } out.push(self.statement()?) }
        Ok(out)
    }
    /// What follows `if (…)` and the like: a block, or one statement.
    fn part(&mut self) -> Run<Vec<S>> {
        if self.is("{") { return self.block() }
        let s = self.statement()?;
        // Only the last thing in a block goes without a [;], and this is a part of that.
        if self.is("}") && !matches!(self.t[self.i - 1].t, T::Op(";" | "}")) { return syntax("unexpected token ['}'] was expecting one of [{<EOF>, ';'}].") }
        Ok(vec![s])
    }
    fn end(&mut self) -> Run<()> { if self.is("}") || *self.now() == T::End { Ok(()) } else { self.need(";") } }
    fn deeper(&mut self) -> Run<()> { self.deep += 1; if self.deep > 60 { return syntax("the script is nested too deeply") } Ok(()) }

    fn statement(&mut self) -> Run<S> { self.deeper()?; let s = self.statement_in(); self.deep -= 1; s }
    fn statement_in(&mut self) -> Run<S> {
        if let T::Id(w) = self.now().clone() {
            let known = ["if", "while", "do", "for", "try", "return", "break", "continue", "throw"].contains(&w.as_str());
            if known { self.next(); }
            match w.as_str() {
                "if" => {
                    self.need("(")?; let test = self.expression()?; self.need(")")?;
                    let then = self.part()?;
                    let other = if self.take_word("else") { Some(self.part()?) } else { None };
                    return Ok(S::If(test, then, other))
                }
                "while" => { self.need("(")?; let test = self.expression()?; self.need(")")?; return Ok(S::While(test, if self.take(";") { vec![] } else { self.part()? })) }
                "do" => { let body = self.block()?; if !self.take_word("while") { return self.unexpected_but("while") } self.need("(")?; let test = self.expression()?; self.need(")")?; self.end()?; return Ok(S::Until(body, test)) }
                "for" => return self.for_loop(),
                "try" => {
                    let body = self.block()?;
                    let mut catches = vec![];
                    while self.take_word("catch") {
                        self.need("(")?;
                        let Some((Ty::Class(class), n)) = self.type_from(0) else { return syntax(format!("cannot resolve type [{}]", self.shown())) };
                        self.i += n;
                        let name = self.name()?;
                        self.need(")")?;
                        catches.push((class.to_string(), name, self.block()?));
                    }
                    if catches.is_empty() { return self.unexpected_but("catch") }
                    return Ok(S::Try(body, catches))
                }
                "return" => { let v = if self.is(";") || self.is("}") || *self.now() == T::End { None } else { Some(self.expression()?) }; self.end()?; return Ok(S::Return(v)) }
                "break" => { self.end()?; return Ok(S::Break) }
                "continue" => { self.end()?; return Ok(S::Continue) }
                "throw" => { let v = self.expression()?; self.end()?; return Ok(S::Throw(v)) }
                _ => {}
            }
        }
        // (A block only comes after something, such as an [if].)
        if self.is("{") { return syntax("invalid sequence of tokens near ['{'].") }
        let s = self.simple()?;
        self.end()?;
        Ok(s)
    }
    /// A declaration or an expression.
    fn simple(&mut self) -> Run<S> {
        if let Some((ty, n)) = self.type_from(0) && matches!(self.ahead(n), T::Id(w) if w != "instanceof") {
            self.i += n;
            let mut names = vec![];
            loop { let at = self.at(); let name = self.name()?; let v = if self.take("=") { Some(self.expression()?) } else { None }; names.push((name, v, at)); if !self.take(",") { break } }
            return Ok(S::Declare(ty, names))
        }
        Ok(S::Do(self.expression()?))
    }
    fn for_loop(&mut self) -> Run<S> {
        self.need("(")?;
        if let (T::Id(name), T::Id(w)) = (self.now().clone(), self.ahead(1)) && w == "in" { self.i += 2; let of = self.expression()?; self.need(")")?; return Ok(S::Each(Ty::Def, name, of, self.part()?)) }
        if let Some((ty, n)) = self.type_from(0) && let (T::Id(name), T::Op(":")) = (self.ahead(n).clone(), self.ahead(n + 1)) { self.i += n + 2; let of = self.expression()?; self.need(")")?; return Ok(S::Each(ty, name, of, self.part()?)) }
        let first = if self.is(";") { None } else { Some(Box::new(self.simple()?)) };
        self.need(";")?;
        let test = if self.is(";") { None } else { Some(self.expression()?) };
        self.need(";")?;
        let step = if self.is(")") { None } else { Some(self.expression()?) };
        self.need(")")?;
        Ok(S::For(first, test, step, if self.take(";") { vec![] } else { self.part()? }))
    }

    pub fn expression(&mut self) -> Run<X> { self.deeper()?; let x = self.expression_in(); self.deep -= 1; x }
    fn expression_in(&mut self) -> Run<X> {
        let at = self.at();
        // (A function without a name is only for giving to a method.)
        if self.lambda_next() { return syntax("unexpected token ['->'] was expecting one of [{<EOF>, ';'}].") }
        let left = self.two(LEVELS.len())?;
        let x = |is| Ok(X { at, is });
        if self.take("?") { let a = self.expression()?; self.need(":")?; let b = self.expression()?; return x(Is::If(Box::new(left), Box::new(a), Box::new(b))) }
        if self.take("?:") { let b = self.expression()?; return x(Is::Else(Box::new(left), Box::new(b))) }
        let T::Op(op) = *self.now() else { return Ok(left) };
        let change = match op { "=" => None, "+=" => Some(Op::Add), "-=" => Some(Op::Sub), "*=" => Some(Op::Mul), "/=" => Some(Op::Div), "%=" => Some(Op::Rem), "&=" => Some(Op::And), "|=" => Some(Op::Or), "^=" => Some(Op::Xor), "<<=" => Some(Op::Shl), ">>=" => Some(Op::Shr), ">>>=" => Some(Op::Ushr), _ => return Ok(left) };
        if !matches!(left.is, Is::Name(_) | Is::Field(_, _, false) | Is::Index(..)) { return syntax("invalid assignment: cannot assign a value to a non-assignable expression") }
        self.next();
        let right = Box::new(self.expression()?);
        x(match change { None => Is::Set(Box::new(left), right), Some(op) => Is::Change(Box::new(left), op, right) })
    }
    fn two(&mut self, level: usize) -> Run<X> {
        if level == 0 { return self.unary() }
        let at = self.at();
        let mut left = self.two(level - 1)?;
        loop {
            if level - 1 == INSTANCE {
                if !self.take_word("instanceof") { return Ok(left) }
                let Some((ty, n)) = self.type_from(0) else { return syntax(format!("cannot resolve type [{}]", self.shown())) };
                self.i += n;
                left = X { at, is: Is::Instance(Box::new(left), ty) };
                continue
            }
            let T::Op(op) = *self.now() else { return Ok(left) };
            let Some((_, op)) = LEVELS[level - 1].iter().find(|(o, _)| *o == op) else { return Ok(left) };
            self.next();
            left = X { at, is: Is::Two(*op, Box::new(left), Box::new(self.two(level - 1)?)) };
        }
    }
    fn unary(&mut self) -> Run<X> { self.deeper()?; let x = self.unary_in(); self.deep -= 1; x }
    fn unary_in(&mut self) -> Run<X> {
        let at = self.at();
        let x = |is| Ok(X { at, is });
        if self.take("-") {
            // The lowest numbers can't be written without their sign.
            if let T::Int(s, base) = self.now().clone() && !matches!(self.ahead(1), T::Op("." | "[" | "?.")) { self.next(); return x(int(&s, base, true)?) }
            return x(Is::Minus(Box::new(self.unary()?)))
        }
        if self.take("+") { return x(Is::Plus(Box::new(self.unary()?))) }
        if self.take("!") { return x(Is::Not(Box::new(self.unary()?))) }
        if self.take("~") { return x(Is::Flip(Box::new(self.unary()?))) }
        for (op, by) in [("++", 1), ("--", -1)] { if self.take(op) { return x(Is::Step(Box::new(self.chain()?), by, false)) } }
        if self.is("(") && let Some((ty, n)) = self.type_from(1) && matches!(self.ahead(n + 1), T::Op(")")) {
            let next = self.ahead(n + 2);
            let plain = !matches!(ty, Ty::Class(_) | Ty::Array(_));
            if matches!(next, T::Id(w) if w != "instanceof") || matches!(next, T::Int(..) | T::Dec(_) | T::Str(_) | T::Regex(..) | T::Op("(" | "!" | "~" | "[")) || plain && matches!(next, T::Op("-" | "+" | "++" | "--")) {
                self.i += n + 2;
                return x(Is::Cast(ty, Box::new(self.unary()?)))
            }
        }
        let v = self.chain()?;
        for (op, by) in [("++", 1), ("--", -1)] { if self.take(op) { return x(Is::Step(Box::new(v), by, true)) } }
        Ok(v)
    }
    fn arguments(&mut self) -> Run<Vec<X>> {
        self.need("(")?;
        let mut out = vec![];
        while !self.take(")") { out.push(if self.lambda_next() { self.lambda()? } else { self.expression()? }); if !self.is(")") { self.need(",")? } }
        Ok(out)
    }
    fn chain(&mut self) -> Run<X> {
        let at = self.at();
        let mut x = self.primary()?;
        loop {
            let safe = self.is("?.");
            if safe || self.is(".") {
                self.next();
                let name = match self.next() { T::Id(n) => n, T::Int(n, _) => n, _ => { self.i -= 1; return self.unexpected() } };
                x = X { at, is: if self.is("(") { Is::Method(Box::new(x), name, self.arguments()?, safe) } else { Is::Field(Box::new(x), name, safe) } };
            } else if self.take("[") { let i = self.expression()?; self.need("]")?; x = X { at, is: Is::Index(Box::new(x), Box::new(i)) } }
            else { return Ok(x) }
        }
    }
    fn primary(&mut self) -> Run<X> {
        let at = self.at();
        let x = |is| Ok(X { at, is });
        // A class, for what's static in it.
        if let Some((ty, n)) = self.type_from(0) && matches!(self.ahead(n), T::Op("." | "::")) {
            let class = ty.name();
            self.i += n;
            if self.take("::") { let T::Id(name) = self.next() else { return self.unexpected() }; return x(Is::Ref(class, name)) }
            return x(Is::Class(class))
        }
        match self.next() {
            T::Op("(") => { let v = self.expression()?; self.need(")")?; Ok(v) }
            T::Int(s, base) => x(int(&s, base, false)?),
            T::Dec(s) => { let text = s.trim_end_matches(['f', 'd']); if s.ends_with('f') { let n: f32 = text.parse().unwrap_or(f32::NAN); x(Is::Float(n)) } else { let n: f64 = text.parse().unwrap_or(f64::NAN); x(Is::Double(n)) } }
            T::Str(s) => x(Is::Str(s)),
            T::Regex(s, f) => x(Is::Regex(s, f)),
            T::Op("[") => {
                if self.take(":") { self.need("]")?; return x(Is::Map(vec![])) }
                if self.take("]") { return x(Is::List(vec![])) }
                let first = self.expression()?;
                if self.take(":") {
                    let mut all = vec![(first, self.expression()?)];
                    while self.take(",") { let k = self.expression()?; self.need(":")?; all.push((k, self.expression()?)) }
                    self.need("]")?;
                    return x(Is::Map(all))
                }
                let mut all = vec![first];
                while self.take(",") { all.push(self.expression()?) }
                self.need("]")?;
                x(Is::List(all))
            }
            T::Id(w) => match w.as_str() {
                "true" => x(Is::Bool(true)), "false" => x(Is::Bool(false)), "null" => x(Is::Null),
                "new" => {
                    let Some((ty, n)) = self.type_from(0) else { return syntax(format!("cannot resolve type [{}]", self.shown())) };
                    self.i += n;
                    if let Ty::Array(of) = ty {
                        self.need("{")?;
                        let mut all = vec![];
                        while !self.take("}") { all.push(self.expression()?); if !self.is("}") { self.need(",")? } }
                        return x(Is::Filled(*of, all))
                    }
                    if self.is("[") {
                        let (mut sizes, mut more) = (vec![], 0);
                        while self.take("[") { if self.take("]") { more += 1; continue } sizes.push(self.expression()?); self.need("]")? }
                        return x(Is::Array(ty, sizes, more))
                    }
                    let Ty::Class(class) = ty else { return self.unexpected_but("[") };
                    x(Is::New(class.into(), self.arguments()?))
                }
                "this" if self.take("::") => { let T::Id(name) = self.next() else { return self.unexpected() }; x(Is::Ref("this".into(), name)) }
                _ if self.is("(") => { let a = self.arguments()?; x(Is::Call(w, a)) }
                _ if self.is("::") => { self.next(); let T::Id(name) = self.next() else { return self.unexpected() }; x(Is::Ref(w, name)) }
                _ if WORDS.contains(&w.as_str()) => { self.i -= 1; self.unexpected() }
                _ => x(Is::Name(w)),
            },
            T::End => self.unexpected(),
            T::Op(_) => { self.i -= 1; self.unexpected() }
        }
    }
    fn lambda_next(&self) -> bool {
        match (self.now(), self.ahead(1)) {
            (T::Id(_), T::Op("->")) => true,
            (T::Op("("), _) => { let mut n = 1; while matches!(self.ahead(n), T::Id(_) | T::Op("," | "." | "[" | "]")) { n += 1 } matches!(self.ahead(n), T::Op(")")) && matches!(self.ahead(n + 1), T::Op("->")) }
            _ => false,
        }
    }
    fn lambda(&mut self) -> Run<X> {
        let at = self.at();
        let mut takes = vec![];
        if self.take("(") {
            while !self.take(")") {
                let ty = match self.type_from(0) { Some((ty, n)) if matches!(self.ahead(n), T::Id(_)) => { self.i += n; Some(ty) } _ => None };
                takes.push((ty, self.name()?));
                if !self.is(")") { self.need(",")? }
            }
        } else { takes.push((None, self.name()?)) }
        self.need("->")?;
        let body = if self.is("{") { Body::Many(self.block()?) } else { Body::One(Box::new(self.expression()?)) };
        Ok(X { at, is: Is::Lambda(takes, body) })
    }
}
const WORDS: [&str; 20] = ["if", "in", "else", "while", "do", "for", "continue", "break", "return", "new", "try", "catch", "throw", "this", "instanceof", "true", "false", "null", "def", "void"];

fn int(s: &str, base: u32, minus: bool) -> Run<Is> {
    let long = s.ends_with('l');
    let digits = s.trim_end_matches('l');
    let n = i128::from_str_radix(digits, base).unwrap_or(i128::MAX);
    let n = if minus { -n } else { n };
    let sign = if minus { "-" } else { "" };
    if long { return i64::try_from(n).map(Is::Long).or_else(|_| syntax(format!("Invalid long constant [{sign}{digits}]."))) }
    i32::try_from(n).map(Is::Int).or_else(|_| if i64::try_from(n).is_ok() { syntax(format!("Invalid int constant [{sign}{digits}]. If you want a long constant then change it to [{sign}{digits}L].")) } else { syntax(format!("Invalid int constant [{sign}{digits}].")) })
}
