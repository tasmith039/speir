//! What happens to a text before it's split into words: HTML tags go, characters are replaced. Every filter says where the
//! characters it leaves were before, so that highlighting still finds them.
//!
//! The rules for HTML follow Lucene's HTMLStripCharFilter (Apache License 2.0: see NOTICE).
use super::java::{Pattern, Replacement};
use super::words::{is_space, units};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

/// The text it became, and by how much characters moved: from which one on, and how far in all. This is counted the way
/// Java does it, where characters outside the first 65,536 are two.
#[derive(Default)]
pub struct Changed { pub text: Vec<char>, size: usize, moved: Vec<(usize, isize)> }
impl Changed {
    fn push(&mut self, c: char) { self.text.push(c); self.size += c.len_utf16() }
    fn extend(&mut self, chars: impl IntoIterator<Item = char>) { for c in chars { self.push(c) } }
    fn moves(&mut self, from: usize, by: isize) { match self.moved.last_mut() { Some(l) if l.0 == from => l.1 = by, _ => self.moved.push((from, by)) } }
    fn so_far(&self) -> isize { self.moved.last().map_or(0, |m| m.1) }
}
pub type CharFilter = Arc<dyn Fn(&[char]) -> Changed + Send + Sync>;

/// A text after its char filters, and for each byte of it where that was.
pub struct Filtered { pub text: String, from: Vec<usize> }
impl Filtered {
    pub fn new(text: &str, filters: &[CharFilter]) -> Self {
        let mut now: Vec<char> = text.chars().collect();
        // Where each unit starts in the text, in bytes, and which one it was before the filters.
        let bytes: Vec<usize> = text.char_indices().flat_map(|(at, c)| std::iter::repeat_n(at, c.len_utf16())).chain([text.len()]).collect();
        let mut from: Vec<usize> = (0..bytes.len()).collect();
        for f in filters {
            let out = f(&now);
            let (mut next, mut by, last) = (out.moved.iter().peekable(), 0, from.len() as isize - 1);
            from = (0..=out.size).map(|i| {
                while let Some(m) = next.next_if(|m| m.0 <= i) { by = m.1 }
                from[(i as isize + by).clamp(0, last) as usize]
            }).collect();
            now = out.text;
        }
        let (mut whole, mut unit) = (Vec::with_capacity(now.len() + 1), 0);
        for c in &now { whole.extend(std::iter::repeat_n(bytes[from[unit]], c.len_utf8())); unit += c.len_utf16() }
        whole.push(bytes[from[unit]]);
        Filtered { text: now.into_iter().collect(), from: whole }
    }
    pub fn origin(&self, at: usize) -> usize { self.from[at.min(self.from.len() - 1)] }
}

/// Replaces the longest text that fits at each place.
pub fn mapping(rules: Vec<(Vec<char>, Vec<char>)>) -> CharFilter {
    let longest = rules.iter().map(|r| r.0.len()).max().unwrap_or(0);
    let first: std::collections::HashSet<char> = rules.iter().map(|r| r.0[0]).collect();
    let rules: HashMap<Vec<char>, Vec<char>> = rules.into_iter().collect();
    Arc::new(move |text| {
        let (mut out, mut at) = (Changed::default(), 0);
        while at < text.len() {
            let found = if first.contains(&text[at]) { (1..=longest.min(text.len() - at)).rev().find_map(|n| Some((n, rules.get(&text[at..at + n])?))) } else { None };
            let Some((n, to)) = found else { out.push(text[at]); at += 1; continue };
            replaced(&mut out, size(&text[at..at + n]), size(to));
            out.extend(to.iter().copied());
            at += n;
        }
        out
    })
}
fn size(s: &[char]) -> usize { s.iter().map(|c| c.len_utf16()).sum() }
/// `was` units are about to become `now` ones.
fn replaced(out: &mut Changed, was: usize, now: usize) {
    let (start, by) = (out.size, out.so_far());
    if now < was { out.moves(start + now, by + (was - now) as isize) }
    for i in was..now { out.moves(start + i, by - (i - was) as isize - 1) }
}

pub fn pattern_replace(p: Pattern, to: Replacement) -> CharFilter {
    Arc::new(move |text| {
        let s: String = text.iter().collect();
        let (mut out, mut from) = (Changed::default(), 0);
        p.each(&s, |m| {
            let all = m.get(0).map_or(0..0, |m| m.range());
            out.extend(s[from..all.start].chars());
            from = all.end;
            let mut put = String::new();
            to.write(m, &mut put);
            replaced(&mut out, units(&s[all]), units(&put));
            out.extend(put.chars());
        });
        out.extend(s[from..].chars());
        out
    })
}

static ENTITIES: LazyLock<HashMap<&str, char>> = LazyLock::new(|| include_str!("lists/entities.txt").lines().filter_map(|l| { let (name, code) = l.split_once(' ')?; Some((name, char::from_u32(u32::from_str_radix(code, 16).ok()?)?)) }).collect());
const INLINE: [&str; 33] = [
    "a", "b", "i", "q", "s", "u", "abbr", "acronym", "basefont", "bdo", "big", "cite", "code", "dfn", "em", "font", "img", "input", "kbd", "label", "samp", "select", "small", "span", "strike", "strong", "sub", "sup", "textarea", "tt", "var", "B", "I",
];

/// Takes out HTML's tags, comments, scripts and styles, and turns `&eacute;` into é. A tag that starts a new block becomes
/// a line break. `keep` are the tags to leave in.
pub fn html_strip(keep: Vec<String>) -> CharFilter {
    let keep: Vec<String> = keep.into_iter().map(|t| t.to_lowercase()).collect();
    Arc::new(move |text| {
        let mut h = Html { s: text, at: 0, out: Changed::default(), keep: &keep };
        while h.at < text.len() { h.step() }
        h.out
    })
}
struct Html<'a> { s: &'a [char], at: usize, out: Changed, keep: &'a [String] }
impl Html<'_> {
    fn keeps(&self, tag: &str) -> bool { self.keep.iter().any(|k| k.eq_ignore_ascii_case(tag)) }
    fn is(&self, at: usize, s: &str) -> bool { s.chars().enumerate().all(|(i, c)| self.s.get(at + i).is_some_and(|x| x.eq_ignore_ascii_case(&c))) }
    fn spaces(&self, mut at: usize) -> usize { while self.s.get(at).is_some_and(|c| is_blank(*c)) { at += 1 } at }
    /// Everything up to `to` is replaced with this, or with nothing.
    fn replace(&mut self, to: usize, with: Option<char>) {
        let by = self.out.so_far() + size(&self.s[self.at..to]) as isize - with.map_or(0, char::len_utf16) as isize;
        if let Some(c) = with { self.out.push(c) }
        self.out.moves(self.out.size, by);
        self.at = to;
    }
    fn copy(&mut self, to: usize) { self.out.extend(self.s[self.at..to].iter().copied()); self.at = to }

    fn step(&mut self) {
        match self.s[self.at] {
            '&' => self.entity(),
            '<' => self.tag(),
            _ => self.copy(self.at + 1),
        }
    }
    fn entity(&mut self) {
        let at = self.at + 1;
        if self.s.get(at) == Some(&'#') {
            let hex = self.s.get(at + 1).is_some_and(|c| *c == 'x' || *c == 'X');
            let from = at + 1 + hex as usize;
            let n = self.s[from.min(self.s.len())..].iter().take_while(|c| c.is_digit(if hex { 16 } else { 10 })).count();
            // Two halves of one character, as in &#xD83D;&#xDE00;
            if let Some((c, end)) = self.pair() { return self.replace(end, Some(c)) }
            if n == 0 { return self.copy(at + 1) }
            let digits: String = self.s[from..from + n].iter().collect();
            let code = u32::from_str_radix(&digits, if hex { 16 } else { 10 }).ok().filter(|c| *c <= 0x10FFFF && n <= if hex { 5 } else { 7 });
            let Some(code) = code else { return self.copy(from + n) };
            return self.reference(from + n, char::from_u32(code).unwrap_or('\u{FFFD}'));
        }
        // The longest name there is.
        let n = self.s[at..].iter().take(8).take_while(|c| c.is_ascii_alphanumeric()).count();
        let name: String = self.s[at..at + n].iter().collect();
        match (1..=n).rev().find_map(|n| Some((n, *ENTITIES.get(&name[..n])?))) {
            Some((n, c)) => self.reference(at + n, c),
            None => self.copy(at),
        }
    }
    /// A character that was written as its name or number needs a semicolon after it, or the end of the text.
    fn reference(&mut self, end: usize, c: char) {
        match self.s.get(end) { Some(';') => self.replace(end + 1, Some(c)), None => self.replace(end, Some(c)), _ => self.copy(end) }
    }
    fn pair(&self) -> Option<(char, usize)> {
        let half = |at: usize| -> Option<(u32, usize)> {
            if !self.is(at, "&#") { return None }
            let hex = self.is(at + 2, "x");
            let (from, n) = if hex { (at + 3, 4) } else { (at + 2, 5) };
            let digits: String = self.s.get(from..from + n)?.iter().collect();
            (self.s.get(from + n) == Some(&';')).then_some(())?;
            Some((u32::from_str_radix(&digits, if hex { 16 } else { 10 }).ok()?, from + n + 1))
        };
        let (high, next) = half(self.at)?;
        let (low, end) = half(next)?;
        ((0xD800..0xDC00).contains(&high) && (0xDC00..0xE000).contains(&low)).then_some(())?;
        Some((char::from_u32(0x10000 + ((high - 0xD800) << 10) + low - 0xDC00)?, end))
    }

    /// Letters, digits and a few signs, from a letter on.
    fn name(&self, at: usize) -> usize {
        use unicode_general_category::{GeneralCategory::*, get_general_category as kind};
        // Unicode's ID_Start and ID_Continue.
        let start = |c: char| c == ':' || c == '_' || super::is_letter(c) || !c.is_ascii() && (kind(c) == LetterNumber || matches!(c, '\u{1885}' | '\u{1886}' | '\u{2118}' | '\u{212E}' | '\u{309B}' | '\u{309C}'));
        let more = |c: char| start(c) || matches!(c, '-' | '.' | '0'..='9' | '·' | '\u{387}' | '\u{1369}'..='\u{1371}' | '\u{19DA}') || !c.is_ascii() && matches!(kind(c), NonspacingMark | SpacingMark | DecimalNumber | ConnectorPunctuation);
        if !self.s.get(at).is_some_and(|c| start(*c)) { return 0 }
        self.s[at..].iter().take_while(|c| more(**c)).count()
    }
    /// The rest of a tag, up to the last bracket that can close it: brackets between quotes don't count.
    fn close(&self, at: usize) -> Option<usize> {
        let (mut open, mut best) = (std::collections::BTreeSet::from([at]), None);
        if self.s.get(at) == Some(&'=') { open.insert(self.spaces(at + 1)); }
        while let Some(at) = open.pop_first() {
            let Some(c) = self.s.get(at) else { continue };
            match c {
                '>' => best = Some(at + 1),
                '<' => if self.is(at, "<!--#") { self.include(at + 5, &mut open) },
                _ => {
                    open.insert(at + 1);
                    if !is_blank(*c) { continue }
                    let name = self.spaces(at);
                    let equals = self.spaces(name + self.name(name));
                    if equals == name || self.s.get(equals) != Some(&'=') { continue }
                    let quote = self.spaces(equals + 1);
                    if let Some(q @ ('"' | '\'')) = self.s.get(quote) { self.quoted(quote + 1, *q, &mut open) }
                }
            }
        }
        best
    }
    /// Where a text in quotes can end: at the first quote, or at a later one if there's a backslash before each until then.
    fn quoted(&self, from: usize, q: char, ends: &mut std::collections::BTreeSet<usize>) {
        for i in from..self.s.len() { if self.s[i] == q { ends.insert(i + 1); if self.s[i - 1] != '\\' || i == from { return } } }
    }
    fn include(&self, from: usize, ends: &mut std::collections::BTreeSet<usize>) {
        let mut quote = None;
        for i in from..self.s.len() {
            match (quote, self.s[i]) {
                (None, '-') if self.is(i, "-->") => { ends.insert(i + 3); }
                (None, c @ ('"' | '\'')) => quote = Some(c),
                (Some(q), c) if c == q && self.s[i - 1] != '\\' => quote = None,
                _ => {}
            }
        }
    }

    fn tag(&mut self) {
        let at = self.at + 1;
        match self.s.get(at) {
            None => return self.copy(at),
            Some('!') => return self.bang(at + 1),
            Some('/') => return self.end_tag(at + 1),
            Some('?') => {
                // <?xml ... ?>
                let end = self.s[at + 1..].iter().position(|c| *c == '>').map(|n| at + 1 + n);
                if let Some(e) = end && e > at + 1 && matches!(self.s[e - 1], '/' | '?') { return self.replace(e + 1, None) }
                return self.copy(at);
            }
            _ => {}
        }
        let name = self.spaces(at);
        let n = self.name(name);
        // These are looked for by how the name starts, so <broken> is a line break too.
        for (tag, script) in [("br", false), ("script", true), ("style", true)] {
            if !self.is(name, tag) { continue }
            let Some(end) = self.close(name + tag.len()) else { continue };
            if !script { return if self.keeps("br") { self.copy(end) } else { self.replace(end, Some('\n')) } }
            return self.raw(end, tag);
        }
        if n == 0 { return self.copy(name) }
        let tag: String = self.s[name..name + n].iter().collect();
        self.finish(name + n, &tag, self.close(name + n));
    }
    /// After the name of a tag: `end` is where the tag ends, if it does.
    fn finish(&mut self, name_end: usize, tag: &str, end: Option<usize>) {
        // Scripts, styles and line breaks are only kept from their start tags on.
        let keeps = self.keeps(tag) && !["script", "style", "br"].iter().any(|t| t.eq_ignore_ascii_case(tag));
        let inline = INLINE.iter().any(|t| t.eq_ignore_ascii_case(tag));
        match end {
            Some(end) if keeps => self.copy(end),
            Some(end) => self.replace(end, if inline { None } else { Some('\n') }),
            // A tag at the very end of the text that never closes.
            None if name_end >= self.s.len() && !keeps => self.replace(name_end, None),
            None => self.copy(name_end),
        }
    }
    fn end_tag(&mut self, at: usize) {
        let name = self.spaces(at);
        let close = |h: &Self, at: usize| { let e = h.spaces(at); (h.s.get(e) == Some(&'>')).then_some(e + 1) };
        if self.is(name, "br") && let Some(end) = close(self, name + 2) { return if self.keeps("br") { self.copy(end) } else { self.replace(end, Some('\n')) } }
        let n = self.name(name);
        if n == 0 { return self.copy(name) }
        let tag: String = self.s[name..name + n].iter().collect();
        self.finish(name + n, &tag, close(self, name + n));
    }
    fn bang(&mut self, at: usize) {
        if self.is(at, "--") { return self.comment(at + 2) }
        if self.is(at, "[CDATA[") {
            self.replace(at + 7, None);
            while self.at < self.s.len() && !self.is(self.at, "]]>") { self.copy(self.at + 1) }
            if self.at < self.s.len() { self.replace(self.at + 3, None) }
            return;
        }
        match self.s[at..].iter().position(|c| *c == '>') { Some(n) => self.replace(at + n + 1, None), None => self.copy(self.s.len()) }
    }
    fn comment(&mut self, mut at: usize) {
        while at < self.s.len() {
            if self.is(at, "-->") { return self.replace(at + 3, None) }
            at = if self.is(at, "<!--#") { self.server_side(at + 5) } else { at + 1 };
        }
        self.replace(self.s.len(), None);
    }
    /// <!--#include file="..." -->, inside a comment. Gives where it ends.
    fn server_side(&self, mut at: usize) -> usize {
        while at < self.s.len() {
            if self.is(at, "-->") { return at + 3 }
            at = if matches!(self.s[at], '"' | '\'') { self.string(at) } else { at + 1 };
        }
        at
    }
    fn string(&self, from: usize) -> usize {
        let mut at = from + 1;
        while at < self.s.len() && self.s[at] != self.s[from] { at += 1 + (self.s[at] == '\\') as usize }
        at + 1
    }
    /// A script or a style, up to its end tag.
    fn raw(&mut self, start: usize, tag: &str) {
        let keep = self.keeps(tag);
        if keep { self.copy(start) }
        let (mut at, mut comment) = (start, false);
        while at < self.s.len() {
            if comment {
                at = if self.is(at, "-->") { comment = false; at + 3 } else if self.is(at, "<!--#") { self.server_side(at + 5) } else if matches!(self.s[at], '"' | '\'') { self.string(at) } else { at + 1 };
                continue;
            }
            if self.is(at, "<!--") { comment = true; at += 4; continue }
            if self.is(at, "</") {
                let name = self.spaces(at + 2);
                let end = self.spaces(name + tag.len());
                if self.is(name, tag) && self.s.get(end) == Some(&'>') {
                    if keep { self.replace(at, None); return self.copy(end + 1) }
                    return self.replace(end + 1, Some('\n'));
                }
            }
            at += 1;
        }
        self.replace(self.s.len(), None);
    }
}
fn is_blank(c: char) -> bool { is_space(c) && !('\u{1C}'..='\u{1F}').contains(&c) || c == '\u{85}' }

#[cfg(test)]
mod tests {
    use super::*;
    fn strip(s: &str) -> (String, Vec<usize>) { let f = Filtered::new(s, &[html_strip(vec![])]); (f.text.clone(), (0..=f.text.len()).map(|i| f.origin(i)).collect()) }
    #[test]
    fn html() {
        assert_eq!(strip("<p>I&apos;m so <b>happy</b>!</p>").0, "\nI'm so happy!\n");
        assert_eq!(strip("a<script>if (a < b) { x('</script>') }</script>b").0, "a\n') }\nb");
        assert_eq!(strip("&eacute;&#233;&#xE9 &bogus; a < b").0, "éé&#xE9 &bogus; a ");
        assert_eq!(strip("<a title=\"x > y\">z</a><!-- no -->w").0, "zw");
        let (text, at) = strip("a <b>c</b>d");
        assert_eq!((text.as_str(), at), ("a cd", vec![0, 1, 5, 10, 11]));
    }
    #[test]
    fn mapped() {
        let f = Filtered::new("x:) é", &[mapping(vec![(vec![':', ')'], "_happy_".chars().collect()), (vec!['é'], vec!['e'])])]);
        assert_eq!(f.text, "x_happy_ e");
        assert_eq!((f.origin(1), f.origin(8), f.origin(9), f.origin(10)), (1, 3, 4, 6));
    }
}
