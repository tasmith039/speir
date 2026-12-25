//! The words of a text on their way through an analyzer, and the tokenizers that split a text into them.
use super::stemmers::Rewrite;
use super::{is_letter, java::Pattern};
use crate::error::{EsError, Res};
use std::borrow::Cow;
use std::sync::Arc;
use unicode_general_category::{GeneralCategory as G, get_general_category as category};
use unicode_segmentation::UnicodeSegmentation;

pub const MAX_WORD: usize = 255;

/// One word. Where it was in the text is in bytes. `len` is how many places it takes up: a synonym can stand for several
/// words. A `kept` word isn't stemmed.
#[derive(Clone, Debug)]
pub struct Word<'a> { pub text: Cow<'a, str>, pub start: usize, pub end: usize, pub place: i32, pub len: i32, pub kept: bool, pub kind: &'static str }
/// The words of a text in order, and the place after the last one: words that were dropped still take up room.
#[derive(Clone, Debug, Default)]
pub struct Words<'a> { pub text: &'a str, pub list: Vec<Word<'a>>, pub next: i32 }

/// Java counts characters outside the first 65,536 twice.
pub fn units(s: &str) -> usize { if s.is_ascii() { s.len() } else { s.chars().map(char::len_utf16).sum() } }
/// How many bytes of a text come before this many of Java's units.
fn bytes(s: &str, mut units: usize) -> usize { s.char_indices().find(|(_, c)| { let here = units == 0; units = units.saturating_sub(c.len_utf16()); here }).map_or(s.len(), |c| c.0) }

impl<'a> Words<'a> {
    pub fn of(text: &'a str) -> Self { Words { text, list: vec![], next: 0 } }
    /// Where in the text a part of a word is, given in units, if the word stands there with nothing left out.
    pub fn part(&self, w: &Word, from: usize, to: usize) -> Option<(usize, usize)> {
        let there = &self.text[w.start..w.end];
        (units(there) == units(&w.text)).then(|| (w.start + bytes(there, from), w.start + bytes(there, to)))
    }
    pub fn push(&mut self, text: &'a str, start: usize, kind: &'static str) {
        self.list.push(Word { text: Cow::Borrowed(text), start, end: start + text.len(), place: self.next, len: 1, kept: false, kind });
        self.next += 1;
    }
    /// Lucene cuts very long words into pieces.
    fn push_pieces(&mut self, mut word: &'a str, mut start: usize, max: usize, kind: &'static str) {
        while word.len() > max && units(word) > max {
            // Up to the character that makes it long enough.
            let at = cut(word, max - 1);
            let at = at + word[at..].chars().next().filter(|_| units(&word[..at]) < max).map_or(0, char::len_utf8);
            self.push(&word[..at], start, kind);
            start += at;
            word = &word[at..];
        }
        if !word.is_empty() { self.push(word, start, kind) }
    }
}

/// Where to cut a word so that at most this many units come before: not inside a character, and never nowhere.
fn cut(word: &str, max: usize) -> usize {
    let mut n = 0;
    word.char_indices().find(|(_, c)| { n += c.len_utf16(); n > max }).map_or(word.len(), |c| c.0).max(word.chars().next().map_or(0, char::len_utf8))
}

pub type Split = Arc<dyn for<'a> Fn(&'a str) -> Words<'a> + Send + Sync>;

/// Unicode's Extended_Pictographic: the characters that make emoji. Lucene keeps them as words.
const PICTURES: [(u32, u32); 78] = [
    (0xA9, 0xA9), (0xAE, 0xAE), (0x203C, 0x203C), (0x2049, 0x2049), (0x2122, 0x2122), (0x2139, 0x2139), (0x2194, 0x2199), (0x21A9, 0x21AA), (0x231A, 0x231B), (0x2328, 0x2328), (0x2388, 0x2388), (0x23CF, 0x23CF), (0x23E9, 0x23F3),
    (0x23F8, 0x23FA), (0x24C2, 0x24C2), (0x25AA, 0x25AB), (0x25B6, 0x25B6), (0x25C0, 0x25C0), (0x25FB, 0x25FE), (0x2600, 0x2605), (0x2607, 0x2612), (0x2614, 0x2685), (0x2690, 0x2705), (0x2708, 0x2712), (0x2714, 0x2714), (0x2716, 0x2716),
    (0x271D, 0x271D), (0x2721, 0x2721), (0x2728, 0x2728), (0x2733, 0x2734), (0x2744, 0x2744), (0x2747, 0x2747), (0x274C, 0x274C), (0x274E, 0x274E), (0x2753, 0x2755), (0x2757, 0x2757), (0x2763, 0x2767), (0x2795, 0x2797), (0x27A1, 0x27A1),
    (0x27B0, 0x27B0), (0x27BF, 0x27BF), (0x2934, 0x2935), (0x2B05, 0x2B07), (0x2B1B, 0x2B1C), (0x2B50, 0x2B50), (0x2B55, 0x2B55), (0x3030, 0x3030), (0x303D, 0x303D), (0x3297, 0x3297), (0x3299, 0x3299), (0x1F000, 0x1F0FF), (0x1F10D, 0x1F10F),
    (0x1F12F, 0x1F12F), (0x1F16C, 0x1F171), (0x1F17E, 0x1F17F), (0x1F18E, 0x1F18E), (0x1F191, 0x1F19A), (0x1F1AD, 0x1F1FF), (0x1F201, 0x1F20F), (0x1F21A, 0x1F21A), (0x1F22F, 0x1F22F), (0x1F232, 0x1F23A), (0x1F23C, 0x1F23F), (0x1F249, 0x1F3FA),
    (0x1F400, 0x1F53D), (0x1F546, 0x1F64F), (0x1F680, 0x1F6FF), (0x1F774, 0x1F77F), (0x1F7D5, 0x1F7FF), (0x1F80C, 0x1F80F), (0x1F848, 0x1F84F), (0x1F85A, 0x1F85F), (0x1F888, 0x1F88F), (0x1F8AE, 0x1F8FF), (0x1F90C, 0x1F93A), (0x1F93C, 0x1F945),
    (0x1F947, 0x1FAFF), (0x1FC00, 0x1FFFD),
];
/// Scripts written without spaces that need a dictionary to split: Thai, Lao, Myanmar, Khmer and a few smaller ones.
const NO_SPACES: [(u32, u32); 23] = [
    (0xE01, 0xE3A), (0xE40, 0xE4E), (0xE81, 0xECD), (0xEDC, 0xEDF), (0x1000, 0x103F), (0x1050, 0x108F), (0x109A, 0x109F), (0x1780, 0x17D3), (0x17D7, 0x17D7), (0x17DC, 0x17DD), (0x1950, 0x1974), (0x1980, 0x19C9), (0x19DE, 0x19DF),
    (0x1A20, 0x1A5E), (0x1A60, 0x1A7C), (0x1AA0, 0x1AAD), (0xA9E0, 0xA9EF), (0xA9FA, 0xA9FE), (0xAA60, 0xAAC2), (0xAADB, 0xAADF), (0x11700, 0x1172B), (0x1173A, 0x1173B), (0x1173F, 0x1173F),
];
const HAN: [(u32, u32); 12] = [(0x2E80, 0x2E99), (0x2E9B, 0x2EF3), (0x2F00, 0x2FD5), (0x3007, 0x3007), (0x3021, 0x3029), (0x3038, 0x303A), (0x3400, 0x4DB5), (0x4E00, 0x9FEF), (0xF900, 0xFA6D), (0xFA70, 0xFAD9), (0x20000, 0x2FA1D), (0x30000, 0x323AF)];
const HIRAGANA: [(u32, u32); 4] = [(0x3041, 0x3096), (0x309D, 0x309F), (0x1B001, 0x1B152), (0x1F200, 0x1F200)];
const KATAKANA: [(u32, u32); 10] = [(0x3031, 0x3035), (0x309B, 0x309C), (0x30A0, 0x30FA), (0x30FC, 0x30FF), (0x31F0, 0x31FF), (0x32D0, 0x32FE), (0x3300, 0x3357), (0xFF66, 0xFF9D), (0x1B000, 0x1B000), (0x1B164, 0x1B167)];
const HANGUL: [(u32, u32); 6] = [(0x1100, 0x11FF), (0x3131, 0x318E), (0xA960, 0xA97C), (0xAC00, 0xD7A3), (0xD7B0, 0xD7FB), (0xFFA0, 0xFFDC)];
const SOUTHEAST_ASIAN: &str = "<SOUTHEAST_ASIAN>";
const KEYCAP: char = '\u{20E3}';

fn within(list: &[(u32, u32)], c: char) -> bool {
    let c = c as u32;
    list.binary_search_by(|(a, b)| if *b < c { std::cmp::Ordering::Less } else if *a > c { std::cmp::Ordering::Greater } else { std::cmp::Ordering::Equal }).is_ok()
}
/// Fractions, superscripts and circled numbers are numeric but aren't digits, so they aren't words: "½ cup" is "cup".
/// Neither are the characters that Unicode calls ideographs without putting them with the Chinese ones.
fn is_digit_or_letter(c: char) -> bool { c.is_alphanumeric() && !matches!(c as u32, 0x3006 | 0x16FE4 | 0x17000..=0x18DFF | 0x1B170..=0x1B2FF) && !(c.is_numeric() && matches!(c as u32, 0xB2..=0xBE | 0x2070..=0x209C | 0x2150..=0x215F | 0x2189 | 0x2460..=0x249B | 0x24EA..=0x24FF | 0x2776..=0x2793 | 0x3192..=0x32BF)) }
/// Marks that go with the letter before them and say nothing about what kind of word it is.
fn is_mark(c: char) -> bool { !c.is_ascii() && (matches!(c, '\u{FF9E}' | '\u{FF9F}') || matches!(category(c), G::NonspacingMark | G::SpacingMark | G::EnclosingMark | G::Format)) }

/// What Lucene calls this stretch between two word boundaries, if it's a word at all.
fn kind(s: &str) -> Option<&'static str> {
    if s.is_ascii() {
        return if s.bytes().any(|b| b.is_ascii_alphabetic()) { Some("<ALPHANUM>") } else if s.bytes().any(|b| b.is_ascii_digit()) { Some("<NUM>") } else { None };
    }
    let first = s.chars().next()?;
    if within(&HAN, first) { return Some("<IDEOGRAPHIC>") }
    if within(&HIRAGANA, first) { return Some("<HIRAGANA>") }
    if within(&NO_SPACES, first) { return Some(SOUTHEAST_ASIAN) }
    if s.contains(KEYCAP) && matches!(first, '0'..='9' | '#' | '*') || ('\u{1F3FB}'..='\u{1F3FF}').contains(&first) { return Some("<EMOJI>") }
    let letters = || s.chars().filter(|c| !is_mark(*c));
    if s.chars().any(|c| c > '\u{A8}' && within(&PICTURES, c)) && !letters().any(is_digit_or_letter) {
        // Half a flag is nothing.
        return Some("<EMOJI>").filter(|_| !('\u{1F1E6}'..='\u{1F1FF}').contains(&first) || s.chars().count() > 1);
    }
    if letters().next().is_some() {
        if letters().all(|c| within(&HANGUL, c)) { return Some("<HANGUL>") }
        if letters().all(|c| within(&KATAKANA, c)) { return Some("<KATAKANA>") }
    }
    if !letters().any(|c| is_digit_or_letter(c) || within(&KATAKANA, c)) { return None }
    Some(if s.chars().any(|c| c.is_alphabetic() && !is_mark(c) || within(&KATAKANA, c)) { "<ALPHANUM>" } else { "<NUM>" })
}

/// The same boundaries in plain ASCII, much quicker: runs of letters, digits and underscores, with a sign between two
/// letters or between two digits, as in "fox's" and "3.5".
fn each_ascii<'a>(text: &'a str, mut found: impl FnMut(&'a str, usize)) {
    let b = text.as_bytes();
    let mut at = 0;
    while at < b.len() {
        if !b[at].is_ascii_alphanumeric() && b[at] != b'_' { at += 1; continue }
        let from = at;
        loop {
            at += 1;
            let Some(&c) = b.get(at) else { break };
            if c.is_ascii_alphanumeric() || c == b'_' { continue }
            let (before, after) = (b[at - 1], b.get(at + 1).copied().unwrap_or(0));
            if matches!(c, b'.' | b'\'' | b':') && before.is_ascii_alphabetic() && after.is_ascii_alphabetic() || matches!(c, b'.' | b'\'' | b',' | b';') && before.is_ascii_digit() && after.is_ascii_digit() { continue }
            break;
        }
        found(&text[from..at], from);
    }
}

/// Unicode's word boundaries (UAX #29), as Lucene's standard tokenizer has them.
pub fn standard(max: usize) -> Split {
    fn split<'a>(text: &'a str, max: usize) -> Words<'a> {
        let mut out = Words { text, list: Vec::with_capacity(text.len() / 6), next: 0 };
        // A word that's too long is cut, and what's left is looked at anew.
        let put = |out: &mut Words<'a>, mut s: &'a str, mut at: usize, is: &'static str| {
            if s.len() <= max || units(s) <= max { return out.push(s, at, is) }
            while !s.is_empty() {
                let end = cut(s, max);
                let first = if is == SOUTHEAST_ASIAN { end } else { s[..end].split_word_bounds().next().map_or(end, str::len) };
                if let Some(is) = kind(&s[..first]) { out.push(&s[..first], at, is) }
                (s, at) = (&s[first..], at + first);
            }
        };
        if text.is_ascii() {
            each_ascii(text, |s, at| if let Some(kind) = kind(s) { put(&mut out, s, at, kind) });
            return out;
        }
        let mut run: Option<(usize, usize)> = None;
        for (at, s) in text.split_word_bound_indices() {
            // Text without spaces between the words stays in one piece.
            if !s.is_ascii() && s.chars().next().is_some_and(|c| within(&NO_SPACES, c)) {
                run = Some(match run { Some((from, to)) if to == at => (from, at + s.len()), _ => { if let Some((from, to)) = run { put(&mut out, &text[from..to], from, SOUTHEAST_ASIAN) } (at, at + s.len()) } });
                continue;
            }
            if let Some((from, to)) = run.take() { put(&mut out, &text[from..to], from, SOUTHEAST_ASIAN) }
            if let Some(kind) = kind(s) { put(&mut out, s, at, kind) }
        }
        if let Some((from, to)) = run { put(&mut out, &text[from..to], from, SOUTHEAST_ASIAN) }
        out
    }
    Arc::new(move |text| split(text, max))
}

/// What Java calls whitespace: not the no-break spaces.
pub fn is_space(c: char) -> bool { c.is_whitespace() && !matches!(c, '\u{85}' | '\u{A0}' | '\u{2007}' | '\u{202F}') || ('\u{1C}'..='\u{1F}').contains(&c) }
/// Runs of these characters.
pub fn runs(max: usize, of: impl Fn(char) -> bool + Send + Sync + 'static) -> Split {
    Arc::new(move |text| {
        let mut out = Words::of(text);
        for w in text.split(|c| !of(c)).filter(|w| !w.is_empty()) { out.push_pieces(w, w.as_ptr() as usize - text.as_ptr() as usize, max, "word") }
        out
    })
}
pub fn whitespace(max: usize) -> Split { runs(max, |c| !is_space(c)) }
/// Runs of letters, as Java sees them: no digits, and no marks that go with a letter.
pub fn letters() -> Split { runs(MAX_WORD, is_letter) }
/// The same in lower case.
pub fn small_letters() -> Split {
    fn split<'a>(text: &'a str, letters: &Split, low: &Filter) -> Words<'a> { let mut w = letters(text); low(&mut w); w }
    let (letters, low) = (letters(), lowercase());
    Arc::new(move |text| split(text, &letters, &low))
}
pub fn whole() -> Split { Arc::new(|text| { let mut out = Words::of(text); out.push(text, 0, "word"); out }) }

/// The kinds of characters an n-gram tokenizer can keep.
#[derive(Clone, Default)]
pub struct Chars { pub letter: bool, pub digit: bool, pub whitespace: bool, pub punctuation: bool, pub symbol: bool, pub custom: Vec<char> }
impl Chars {
    pub fn has(&self, c: char) -> bool {
        self.letter && is_letter(c) || self.digit && category(c) == G::DecimalNumber || self.whitespace && is_space(c) || self.custom.contains(&c)
            || self.punctuation && matches!(category(c), G::OpenPunctuation | G::ClosePunctuation | G::OtherPunctuation | G::ConnectorPunctuation | G::DashPunctuation | G::InitialPunctuation | G::FinalPunctuation)
            || self.symbol && matches!(category(c), G::CurrencySymbol | G::MathSymbol | G::OtherSymbol | G::ModifierSymbol)
    }
}
/// Every piece of `min` to `max` characters, or only those at the start of a word.
pub fn grams(min: usize, max: usize, edges: bool, chars: Option<Chars>) -> Split {
    Arc::new(move |text| {
        let mut out = Words::of(text);
        let at: Vec<usize> = text.char_indices().map(|c| c.0).chain([text.len()]).collect();
        let good: Vec<bool> = text.chars().map(|c| chars.as_ref().is_none_or(|k| k.has(c))).collect();
        for from in 0..good.len() {
            if edges && from > 0 && (chars.is_none() || good[from - 1]) { continue }
            let run = good[from..].iter().take(max).take_while(|g| **g).count();
            for n in min..=run { out.push(&text[at[from]..at[from + n]], at[from], "word") }
        }
        out
    })
}

/// "/a/b/c" is "/a", "/a/b" and "/a/b/c"; in reverse "a/b/c" is "a/b/c", "b/c" and "c".
pub fn paths(delimiter: char, replacement: char, skip: usize, reverse: bool) -> Split {
    Arc::new(move |text| {
        let mut out = Words::of(text);
        let mut push = |from: usize, to: usize| {
            out.push(&text[from..to], from, "word");
            if delimiter != replacement && let Some(w) = out.list.last_mut() { w.text = w.text.replace(delimiter, replacement.encode_utf8(&mut [0; 4])).into() }
        };
        if reverse {
            // Where each part starts, and the end.
            let mut starts: Vec<usize> = [0].into_iter().chain(text.match_indices(delimiter).map(|(i, d)| i + d.len())).collect();
            if starts.last().is_some_and(|l| *l < text.len()) { starts.push(text.len()) }
            if starts.len() > skip + 1 { let end = starts[starts.len() - 1 - skip]; for s in &starts[..starts.len() - 1 - skip] { push(*s, end) } }
        } else {
            // A delimiter belongs to the part after it.
            let mut starts: Vec<usize> = [0].into_iter().chain(text.match_indices(delimiter).map(|m| m.0).filter(|i| *i > 0)).collect();
            if text.is_empty() { starts.clear() }
            for i in skip..starts.len() { push(starts[skip], starts.get(i + 1).copied().unwrap_or(text.len())) }
        }
        out
    })
}

/// What's between the matches of a pattern, or one group of each match.
pub fn pattern(p: Pattern, group: Option<usize>) -> Split {
    Arc::new(move |text| {
        let (mut out, mut from) = (Words::of(text), 0);
        p.each(text, |m| {
            match group {
                Some(g) => if let Some(m) = m.get(g) && !m.range().is_empty() { out.push(&text[m.range()], m.start(), "word") },
                None => { let all = m.get(0).map_or(0..0, |m| m.range()); if all.start > from { out.push(&text[from..all.start], from, "word") } from = all.end }
            }
        });
        if group.is_none() && from < text.len() { out.push(&text[from..], from, "word") }
        out
    })
}

/// The longest matches of one of Lucene's own regular expressions, or what's between them.
pub fn longest(pattern: &str, between: bool) -> Res<Split> {
    use regex_automata::{Anchored, Input, MatchKind, hybrid::dfa::DFA};
    let rust = crate::regexp::translate(pattern, crate::regexp::Flags::ALL, false)?;
    // A pattern that has no text to match, such as an empty one, never does.
    let dfa = DFA::builder().configure(DFA::config().match_kind(MatchKind::All)).build(&rust).map_err(|e| EsError::bad(format!("[{pattern}] isn't a regular expression Speir can use: {e}")))?;
    Ok(Arc::new(move |text| {
        let (mut out, mut at, mut from, mut cache) = (Words::of(text), 0, 0, dfa.create_cache());
        while at < text.len() {
            let end = dfa.try_search_fwd(&mut cache, &Input::new(text).range(at..).anchored(Anchored::Yes)).ok().flatten().map_or(at, |m| m.offset());
            if end == at { at += text[at..].chars().next().map_or(1, char::len_utf8); continue }
            if !between { out.push(&text[at..end], at, "word") } else if at > from { out.push(&text[from..at], from, "word") }
            (at, from) = (end, end);
        }
        if between && from < text.len() { out.push(&text[from..], from, "word") }
        out
    }))
}

pub type Filter = Arc<dyn for<'a> Fn(&mut Words<'a>) + Send + Sync>;

/// Rewrites every word, except those that stay as they are when `stems`.
pub fn rewrite(f: Rewrite, stems: bool) -> Filter {
    Arc::new(move |w| for w in w.list.iter_mut().filter(|w| !stems || !w.kept) { f(w.text.to_mut()) })
}
/// Rewrites letter by letter. Most words don't change, so they aren't copied.
pub fn each_letter(f: fn(char) -> char) -> Filter {
    Arc::new(move |w| for w in &mut w.list { if w.text.chars().any(|c| f(c) != c) { w.text = w.text.chars().map(f).collect::<String>().into() } })
}
/// As Java does it, letter by letter: "İ" becomes a plain "i".
pub fn lower(c: char) -> char { if c.is_ascii() { c.to_ascii_lowercase() } else { c.to_lowercase().next().unwrap_or(c) } }
pub fn upper(c: char) -> char { if c.is_ascii() { c.to_ascii_uppercase() } else {
    let mut u = c.to_uppercase();
    if u.len() == 1 { return u.next().unwrap_or(c) }
    // Greek letters with an iota below have a capital of their own, which Rust writes as two letters.
    match c as u32 { n @ (0x1F80..=0x1F87 | 0x1F90..=0x1F97 | 0x1FA0..=0x1FA7) => char::from_u32(n + 8).unwrap_or(c), n @ (0x1FB3 | 0x1FC3 | 0x1FF3) => char::from_u32(n + 9).unwrap_or(c), _ => c }
} }
pub fn lowercase() -> Filter {
    Arc::new(|w| for w in &mut w.list {
        if w.text.is_ascii() { if w.text.bytes().any(|b| b.is_ascii_uppercase()) { w.text.to_mut().make_ascii_lowercase() } }
        else if w.text.chars().any(|c| lower(c) != c) { w.text = w.text.chars().map(lower).collect::<String>().into() }
    })
}
pub fn keep_if(f: impl Fn(&Word) -> bool + Send + Sync + 'static) -> Filter { Arc::new(move |w| w.list.retain(|w| f(w))) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ascii_is_no_different() {
        let mut seed = 7u32;
        for _ in 0..20_000 {
            let text: String = (0..12).map(|_| { seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345); b"ab1.,:;'_ -\"Z\n\r"[(seed >> 16) as usize % 15] as char }).collect();
            let mut quick = vec![];
            each_ascii(&text, |s, at| if kind(s).is_some() { quick.push((at, s)) });
            assert_eq!(quick, text.split_word_bound_indices().filter(|w| kind(w.1).is_some()).collect::<Vec<_>>(), "{text:?}");
        }
    }
}
