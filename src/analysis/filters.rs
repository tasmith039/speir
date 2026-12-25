//! The token filters that drop, add or join words. Where Lucene does something in a way of its own, so does this
//! (Apache License 2.0: see NOTICE).
use super::java::{Pattern, Replacement};
use super::words::{Filter, Word, Words, keep_if, lower, units};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};
use tantivy::tokenizer::{AsciiFoldingFilter, RawTokenizer, TextAnalyzer};
use unicode_general_category::{GeneralCategory as G, get_general_category as category};

/// A list of words to look things up in.
#[derive(Clone)]
pub struct Set { words: HashSet<String>, any_case: bool }
impl Set {
    pub fn new(words: impl IntoIterator<Item = String>, any_case: bool) -> Self { Set { words: words.into_iter().map(|w| if any_case { small(&w) } else { w }).collect(), any_case } }
    pub fn has(&self, w: &str) -> bool { if self.any_case { self.words.contains(&small(w)) } else { self.words.contains(w) } }
}
fn small(w: &str) -> String { w.chars().map(lower).collect() }

/// Gives words new places, one input word after the other.
struct Places { seen: i32, last: i32 }
impl Places {
    fn new() -> Self { Places { seen: -1, last: -1 } }
    /// How far this word is from the one before it.
    fn step(&mut self, w: &Word) -> i32 { let n = w.place - self.seen; self.seen = w.place; n }
    fn put(&mut self, by: i32) -> i32 { self.last += by; self.last }
    fn next(&self, was: i32) -> i32 { self.last + (was - self.seen).max(1) }
}

pub fn stop(set: Set, trailing: bool) -> Filter {
    Arc::new(move |w| {
        // The last word stays when it could be the start of a longer one.
        let last = w.list.pop_if(|l| !trailing && l.end == w.text.len() && set.has(&l.text));
        let end = last.as_ref().or(w.list.last()).map_or(-1, |l| l.place);
        w.list.retain(|w| !set.has(&w.text));
        w.list.extend(last.map(|l| Word { kept: true, ..l }));
        // (Lucene has another filter for that, which forgets the places of what it dropped at the end.)
        if !trailing { w.next += w.list.last().map_or(-1, |l| l.place) - end }
    })
}
pub fn keep(set: Set) -> Filter { keep_if(move |w| set.has(&w.text)) }
pub fn kinds(types: Vec<String>, keep: bool) -> Filter { keep_if(move |w| types.iter().any(|t| t == w.kind) == keep) }
pub fn length(min: usize, max: usize) -> Filter { keep_if(move |w| (min..=max).contains(&units(&w.text))) }
pub fn limit(n: usize) -> Filter { Arc::new(move |w| { if w.list.len() > n { w.list.truncate(n); w.next = w.list.last().map_or(0, |l| l.place + 1) } }) }
pub fn protect(is: impl Fn(&str) -> bool + Send + Sync + 'static) -> Filter { Arc::new(move |w| for w in &mut w.list { if is(&w.text) { w.kept = true } }) }
pub fn overrides(to: HashMap<String, String>) -> Filter { Arc::new(move |w| for w in w.list.iter_mut().filter(|w| !w.kept) { if let Some(t) = to.get(w.text.as_ref()) { w.text = t.clone().into(); w.kept = true } }) }

pub fn trim(w: &mut String) {
    let t = w.trim_matches(super::words::is_space);
    if t.len() < w.len() { *w = t.to_string() }
}
pub fn truncate(n: usize) -> Filter {
    Arc::new(move |w| for w in &mut w.list {
        if w.kept || units(&w.text) <= n { continue }
        let mut left = n;
        w.text = w.text.chars().take_while(|c| { let fits = c.len_utf16() <= left; left -= c.len_utf16().min(left); fits }).collect::<String>().into();
    })
}
pub fn reverse(w: &mut String) { *w = w.chars().rev().collect() }
/// Cuts a word off at its first apostrophe.
pub fn apostrophe(w: &mut String) { if let Some(at) = w.find(['\'', '\u{2019}']) { w.truncate(at) } }
/// Takes off an article: "l'avion" is "avion".
pub fn elision(articles: Set) -> Filter {
    Arc::new(move |w| for w in &mut w.list {
        if let Some(at) = w.text.find(['\'', '\u{2019}']) && articles.has(&w.text[..at]) {
            let n = w.text[at..].chars().next().map_or(1, char::len_utf8);
            w.text = w.text[at + n..].to_string().into();
        }
    })
}
/// Digits of any script become 0 to 9. They come in rows of ten.
pub fn digit(c: char) -> char {
    let is = |c: char| category(c) == G::DecimalNumber;
    if c.is_ascii() || !is(c) { return c }
    if ('\u{1D7CE}'..='\u{1D7FF}').contains(&c) { return char::from(b'0' + ((c as u32 - 0x1D7CE) % 10) as u8) }
    let before = (1..10).take_while(|n| char::from_u32(c as u32 - n).is_some_and(is)).count();
    char::from(b'0' + before as u8)
}

static FOLDED: LazyLock<HashMap<char, String>> = LazyLock::new(|| {
    let mut fold = TextAnalyzer::builder(RawTokenizer::default()).filter(AsciiFoldingFilter).build();
    [0x80..0x250u32, 0x1D00..0x1F00, 0x2000..0x2E80, 0xA720..0xA800, 0xFB00..0xFB07, 0xFF00..0xFF5F].into_iter().flatten().filter_map(char::from_u32).filter_map(|c| {
        let mut to = String::new();
        fold.token_stream(c.encode_utf8(&mut [0; 4])).process(&mut |t| to.clone_from(&t.text));
        (!to.starts_with(c)).then_some((c, to))
    }).collect()
});
fn fold(w: &str) -> Option<String> {
    if w.is_ascii() || !w.chars().any(|c| FOLDED.contains_key(&c)) { return None }
    let mut out = String::with_capacity(w.len());
    for c in w.chars() { match FOLDED.get(&c) { Some(s) => out.push_str(s), None => out.push(c) } }
    Some(out)
}
pub fn ascii(preserve: bool) -> Filter {
    if !preserve { return Arc::new(|w| for w in &mut w.list { if let Some(t) = fold(&w.text) { w.text = t.into() } }) }
    spread(|w, out| { let folded = fold(&w.text); if let Some(t) = &folded { out.push(Word { text: t.clone().into(), ..w.clone() }) } out.push(w) })
}
/// Every word becomes several in the same place, or none.
pub fn spread(f: impl for<'a> Fn(Word<'a>, &mut Vec<Word<'a>>) + Send + Sync + 'static) -> Filter {
    Arc::new(move |w| { let list = std::mem::take(&mut w.list); w.list = Vec::with_capacity(list.len() * 2); for x in list { f(x, &mut w.list) } })
}

/// All pieces of `min` to `max` characters of each word.
pub fn grams(min: usize, max: usize, edges: bool, from_end: bool, preserve: bool) -> Filter {
    let cut = spread(move |w, out| {
        let at: Vec<usize> = w.text.char_indices().map(|c| c.0).chain([w.text.len()]).collect();
        let len = at.len() - 1;
        if preserve && len < min { return out.push(w) }
        let piece = |from: usize, to: usize| Word { text: match &w.text { Cow::Borrowed(s) => Cow::Borrowed(&s[at[from]..at[to]]), Cow::Owned(s) => Cow::Owned(s[at[from]..at[to]].to_string()) }, ..w.clone() };
        if edges { for n in min..=max.min(len) { out.push(if from_end { piece(len - n, len) } else { piece(0, n) }) } }
        else { for from in 0..len { for n in min..=max.min(len - from) { out.push(piece(from, from + n)) } } }
        if preserve && len > max { out.push(w) }
    });
    // Words that were dropped before, at the end of the text, no longer count.
    Arc::new(move |w| { w.next = w.list.last().map_or(0, |l| l.place + 1); cut(w) })
}

pub struct Shingles { pub min: usize, pub max: usize, pub singles: bool, pub singles_if_none: bool, pub between: String, pub filler: String }
/// Words next to each other as one: "please divide", "divide this".
pub fn shingles(s: Shingles) -> Filter {
    Arc::new(move |w| {
        // The words in a row, with a filler where some were dropped.
        let (mut row, mut seen): (Vec<(Word, bool)>, i32) = (vec![], -1);
        let end = w.text.len();
        for x in std::mem::take(&mut w.list) {
            for _ in 0..((x.place - seen - 1).max(0) as usize).min(s.max - 1) { row.push((Word { text: s.filler.clone().into(), end: x.start, ..x.clone() }, true)) }
            seen = x.place;
            row.push((x, false));
        }
        let after = (w.next - seen - 1).max(0);
        for _ in 0..(after as usize).min(s.max - 1) { row.push((Word { text: s.filler.clone().into(), start: end, end, place: 0, len: 1, kept: false, kind: "word" }, true)) }
        let least = if s.singles || s.singles_if_none && row.len() < s.min { 1 } else { s.min };
        let mut place = -1;
        for from in 0..row.len() {
            // Lucene is done when a gap comes first and too few words are left for even the shortest that has one of them.
            let gap = row[from..].iter().take_while(|p| p.1).count();
            if gap > 0 && row.len() - from < s.min.max(gap + 1) { break }
            let mut any = false;
            for n in (least..=least.min(1)).chain(s.min..=s.max) {
                let Some(part) = row.get(from..from + n) else { break };
                if part.iter().all(|p| p.1) { continue }
                if !any { place += 1; any = true }
                let text = if n == 1 { part[0].0.text.clone() } else { part.iter().map(|p| p.0.text.as_ref()).collect::<Vec<_>>().join(&s.between).into() };
                let len = if s.singles { n } else { (n + 1).saturating_sub(s.min).max(1) };
                w.list.push(Word { text, end: part[n - 1].0.end, place, len: len as i32, kind: if n > 1 { "shingle" } else { part[0].0.kind }, ..part[0].0 });
            }
        }
        w.next = place + 1 + after;
    })
}

pub fn unique(same_place: bool) -> Filter {
    Arc::new(move |w| {
        let (mut seen, mut place): (HashSet<String>, i32) = (HashSet::new(), -1);
        w.list.retain(|x| { if same_place && x.place != place { seen.clear(); place = x.place } seen.insert(x.text.to_string()) });
    })
}
pub fn repeat() -> Filter { spread(|w, out| { out.push(Word { kept: true, ..w.clone() }); out.push(Word { kept: false, ..w }) }) }
pub fn fingerprint(between: char, most: usize) -> Filter {
    Arc::new(move |w| {
        let words: std::collections::BTreeSet<Vec<u16>> = w.list.iter().map(|w| w.text.encode_utf16().collect()).collect();
        let size = words.iter().map(|w| w.len() + 1).sum::<usize>();
        w.list.clear();
        // Lucene counts one place more than there is.
        w.next = 1;
        if words.is_empty() || size - 1 > most { return }
        let mut text = String::new();
        for w in words { if !text.is_empty() { text.push(between) } text.push_str(&String::from_utf16_lossy(&w)) }
        w.list.push(Word { text: text.into(), start: 0, end: w.text.len(), place: 0, len: 1, kept: false, kind: "fingerprint" });
        w.next = 2;
    })
}
pub fn replace(p: Pattern, to: Replacement, all: bool) -> Filter {
    Arc::new(move |w| for w in &mut w.list {
        // What it becomes, and how far into the word that is.
        let mut done: Option<(String, usize)> = None;
        p.each(&w.text, |m| {
            if done.is_some() && !all { return }
            let (mut out, at) = done.take().unwrap_or_default();
            let range = m.get(0).map_or(0..0, |m| m.range());
            out.push_str(&w.text[at..range.start]);
            to.write(m, &mut out);
            done = Some((out, range.end));
        });
        if let Some((mut out, at)) = done { out.push_str(&w.text[at..]); w.text = out.into() }
    })
}
pub fn capture(patterns: Vec<Pattern>, preserve: bool) -> Filter {
    spread(move |w, out| {
        // Groups in the order they start; the patterns take turns at the same place.
        let mut found: Vec<(usize, usize, usize)> = vec![];
        for (i, p) in patterns.iter().enumerate() {
            p.each(&w.text, |m| for g in 1..=p.groups { if let Some(g) = m.get(g) && !g.range().is_empty() && !(preserve && g.range() == (0..w.text.len())) { found.push((g.start(), i, g.end())) } });
        }
        let mut queues: Vec<std::collections::VecDeque<(usize, usize)>> = patterns.iter().enumerate().map(|(i, _)| found.iter().filter(|f| f.1 == i).map(|f| (f.0, f.2)).collect()).collect();
        if preserve || found.is_empty() { out.push(w.clone()) }
        while let Some(i) = (0..queues.len()).filter(|i| !queues[*i].is_empty()).min_by_key(|i| queues[*i][0].0) {
            let Some((from, to)) = queues[i].pop_front() else { break };
            out.push(Word { text: w.text[from..to].to_string().into(), ..w.clone() });
        }
    })
}
/// Very common words are also joined to the one next to them: "the_quick". When searching only those are left.
pub fn common_grams(set: Set, searching: bool) -> Filter {
    Arc::new(move |w| {
        let list = std::mem::take(&mut w.list);
        let common: Vec<bool> = list.iter().map(|w| set.has(&w.text)).collect();
        let joined = |i: usize| i + 1 < list.len() && (common[i] || common[i + 1]);
        let mut places = Places::new();
        for (i, x) in list.iter().enumerate() {
            let step = places.step(x);
            let gram = joined(i).then(|| Word { text: format!("{}_{}", x.text, list[i + 1].text).into(), end: list[i + 1].end, kind: "gram", ..x.clone() });
            if !searching {
                let place = places.put(step);
                w.list.push(Word { place, ..x.clone() });
                if let Some(g) = gram { w.list.push(Word { place, len: 2, ..g }) }
            } else if let Some(g) = gram {
                w.list.push(Word { place: places.put(1), len: 1, kept: false, ..g });
            } else if i + 1 < list.len() || i == 0 || !joined(i - 1) {
                w.list.push(Word { place: places.put(step), ..x.clone() });
            }
        }
        w.next = places.next(w.next);
    })
}
/// The words that each of these chains makes of a word, all in its place.
pub fn multiplex(chains: Vec<Vec<Filter>>, preserve: bool) -> Filter {
    let once = unique(true);
    Arc::new(move |w| {
        for x in std::mem::take(&mut w.list) {
            if preserve { w.list.push(x.clone()) }
            for chain in &chains {
                let mut one = Words { text: w.text, list: vec![x.clone()], next: x.place + 1 };
                for f in chain { f(&mut one) }
                w.list.append(&mut one.list);
            }
        }
        once(w);
    })
}

/// Half-width kana and full-width letters in their usual width.
pub fn width(w: &mut String) {
    const KANA: &str = "・ヲァィゥェォャュョッーアイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワン\u{3099}\u{309A}";
    if !w.chars().any(|c| ('\u{FF01}'..='\u{FF9F}').contains(&c)) { return }
    let mut out: Vec<char> = Vec::with_capacity(w.len());
    for c in w.chars() {
        let up = |n: u32| char::from_u32(c as u32 - n).unwrap_or(c);
        match c {
            '\u{FF01}'..='\u{FF5E}' => out.push(up(0xFEE0)),
            '\u{FF65}'..='\u{FF9F}' => {
                // A separate voiced mark joins the letter before it.
                let marked = out.last().and_then(|l| match (c, l) {
                    ('\u{FF9E}', 'ウ') => Some('ヴ'),
                    ('\u{FF9E}', 'ワ' | 'ヰ' | 'ヱ' | 'ヲ') => char::from_u32(*l as u32 + 8),
                    ('\u{FF9E}', 'カ' | 'キ' | 'ク' | 'ケ' | 'コ' | 'サ' | 'シ' | 'ス' | 'セ' | 'ソ' | 'タ' | 'チ' | 'ツ' | 'テ' | 'ト' | 'ハ' | 'ヒ' | 'フ' | 'ヘ' | 'ホ' | 'ヽ') => char::from_u32(*l as u32 + 1),
                    ('\u{FF9F}', 'ハ' | 'ヒ' | 'フ' | 'ヘ' | 'ホ') => char::from_u32(*l as u32 + 2),
                    _ => None,
                });
                match marked { Some(m) => { out.pop(); out.push(m) } None => out.push(KANA.chars().nth(c as usize - 0xFF65).unwrap_or(c)) }
            }
            _ => out.push(c),
        }
    }
    *w = out.into_iter().collect();
}

pub const SCRIPTS: [&str; 4] = ["<IDEOGRAPHIC>", "<HIRAGANA>", "<KATAKANA>", "<HANGUL>"];
/// Chinese, Japanese and Korean text in pairs of characters.
pub fn bigrams(scripts: Vec<&'static str>, singles: bool) -> Filter {
    Arc::new(move |w| {
        let list = std::mem::take(&mut w.list);
        let mut places = Places::new();
        let mut run: Vec<(char, usize, usize)> = vec![];
        let flush = |run: &mut Vec<(char, usize, usize)>, out: &mut Vec<Word>, places: &mut Places| {
            for (i, (c, start, end)) in run.iter().enumerate() {
                let next = run.get(i + 1);
                if singles || run.len() == 1 { out.push(Word { text: c.to_string().into(), start: *start, end: *end, place: places.put(1), len: 1, kept: false, kind: "<SINGLE>" }) }
                if let Some((d, _, end)) = next { out.push(Word { text: format!("{c}{d}").into(), start: *start, end: *end, place: if singles { places.last } else { places.put(1) }, len: if singles { 2 } else { 1 }, kept: false, kind: "<DOUBLE>" }) }
            }
            run.clear();
        };
        for x in list {
            let step = places.step(&x);
            if !scripts.contains(&x.kind) {
                flush(&mut run, &mut w.list, &mut places);
                w.list.push(Word { place: places.put(step), ..x });
                continue;
            }
            if run.last().is_some_and(|l| l.2 != x.start) { flush(&mut run, &mut w.list, &mut places) }
            let mut at = 0;
            for c in x.text.chars() { let n = c.len_utf16(); let (start, end) = w.part(&x, at, at + n).unwrap_or((x.start, x.end)); run.push((c, start, end)); at += n }
        }
        flush(&mut run, &mut w.list, &mut places);
        w.next = places.next(w.next);
    })
}

#[derive(Clone)]
pub struct Parts {
    pub words: bool, pub numbers: bool, pub join_words: bool, pub join_numbers: bool, pub join_all: bool, pub preserve: bool, pub case: bool, pub numerics: bool, pub possessive: bool, pub skip_kept: bool, pub offsets: bool,
    pub protected: Option<Set>, pub types: HashMap<char, u8>,
}
pub const LOWER: u8 = 1;
pub const UPPER: u8 = 2;
pub const DIGIT: u8 = 4;
pub const DELIMITER: u8 = 8;
pub const ALPHA: u8 = 3;
impl Parts {
    fn kind(&self, c: char) -> u8 {
        if let Some(t) = self.types.get(&c) { return *t }
        // Lucene has a table for these, unless there are types of one's own.
        let first = (c as u32) < 256 && self.types.is_empty();
        match category(c) {
            G::UppercaseLetter => UPPER,
            G::LowercaseLetter => LOWER,
            G::OtherLetter if first => if c.is_lowercase() { LOWER } else { DELIMITER },
            G::TitlecaseLetter | G::ModifierLetter | G::OtherLetter | G::NonspacingMark | G::EnclosingMark | G::SpacingMark => ALPHA,
            G::DecimalNumber => DIGIT,
            G::LetterNumber | G::OtherNumber if !first => DIGIT,
            _ if c as u32 > 0xFFFF => ALPHA | DIGIT,
            _ => DELIMITER,
        }
    }
    /// The parts of a word: where each starts and ends, and whether it's letters or digits.
    fn split(&self, s: &[char]) -> (Vec<(usize, usize, u8)>, bool) {
        let kinds: Vec<u8> = s.iter().map(|c| if *c as u32 > 0xFFFF { ALPHA | DIGIT } else { self.kind(*c) }).collect();
        let (mut from, mut to) = (0, s.len());
        while from < to && kinds[from] & DELIMITER != 0 { from += 1 }
        while to > from && kinds[to - 1] & DELIMITER != 0 { to -= 1 }
        let possessive = |at: usize| self.possessive && at > 2 && s[at - 2] == '\'' && matches!(s[at - 1], 's' | 'S') && kinds[at - 3] & ALPHA != 0 && (at == to || kinds[at] & DELIMITER != 0);
        let final_s = possessive(to);
        let breaks = |last: u8, now: u8| {
            if now & last != 0 { return false }
            if !self.case && last & ALPHA != 0 && now & ALPHA != 0 { return false }
            if last & UPPER != 0 && now & ALPHA != 0 { return false }
            self.numerics || !(last & ALPHA != 0 && now & DIGIT != 0 || last & DIGIT != 0 && now & ALPHA != 0)
        };
        let (mut out, mut at) = (vec![], from);
        loop {
            while at < to && kinds[at] & DELIMITER != 0 { at += 1 }
            if at >= to { break }
            let mut end = at + 1;
            while end < to && !breaks(kinds[end - 1], kinds[end]) { end += 1 }
            out.push((at, end, if matches!(kinds[at], LOWER | UPPER) { ALPHA } else { kinds[at] }));
            at = end;
            if end + 1 < to && possessive(end + 2) { at += 2 }
        }
        let single = out.first().is_some_and(|p| p.0 == from && p.1 == if final_s { to - 2 } else { to });
        (out, single)
    }
}
/// Splits "PowerShot500" into its parts, and joins them again.
pub fn delimited(p: Parts) -> Filter {
    #[derive(Default)]
    struct Join { text: String, from: usize, to: usize, place: i32, kind: u8, count: usize }
    Arc::new(move |w| {
        let list = std::mem::take(&mut w.list);
        let (mut places, mut waiting) = (Places::new(), 0);
        let mut last_start = 0;
        for x in list {
            let step = places.step(&x);
            if p.skip_kept && x.kept { w.list.push(Word { place: places.put(step), ..x }); continue }
            waiting += step;
            let s: Vec<char> = x.text.chars().collect();
            let (parts, single) = p.split(&s);
            if parts.first().is_some_and(|f| f.0 == 0 && f.1 == s.len()) || p.protected.as_ref().is_some_and(|k| k.has(&x.text)) {
                w.list.push(Word { place: places.put(std::mem::take(&mut waiting)), ..x });
                continue;
            }
            if parts.is_empty() {
                if p.preserve { waiting = 0; w.list.push(Word { place: places.put(step), ..x }) }
                continue;
            }
            // Where each starts and ends, in places and in letters, and what it is when it was joined.
            let mut out: Vec<(i32, i32, usize, usize, Option<String>)> = vec![];
            let mut at = 0;
            if p.preserve { out.push((0, 1, 0, s.len(), None)) }
            let makes = |kind: u8| p.words && kind & ALPHA != 0 || p.numbers && kind & DIGIT != 0;
            if single {
                out.push((at, at + 1, parts[0].0, parts[0].1, None));
                at += 1;
            } else {
                let (mut join, mut all, mut last_count) = (Join::default(), Join::default(), 0);
                let add = |j: &mut Join, part: &(usize, usize, u8), at: i32| {
                    if j.text.is_empty() { (j.kind, j.from, j.place) = (part.2, part.0, at) }
                    j.text.extend(&s[part.0..part.1]);
                    j.count += 1;
                    j.to = part.1;
                };
                let mut flush = |join: &mut Join, at: &mut i32, out: &mut Vec<_>| {
                    if *at == join.place { *at += 1 }
                    last_count = join.count;
                    let j = std::mem::take(join);
                    if j.count != 1 || !makes(j.kind) { out.push((j.place, *at, j.from, j.to, Some(j.text))) }
                };
                for part in &parts {
                    if !join.text.is_empty() && join.kind & part.2 == 0 { flush(&mut join, &mut at, &mut out) }
                    if p.join_words && part.2 & ALPHA != 0 || p.join_numbers && part.2 & DIGIT != 0 { add(&mut join, part, at) }
                    if p.join_all { add(&mut all, part, at) }
                    if makes(part.2) { out.push((at, at + 1, part.0, part.1, None)); at += 1 }
                }
                if !join.text.is_empty() { flush(&mut join, &mut at, &mut out) }
                if !all.text.is_empty() && all.count > last_count {
                    if at == all.place { at += 1 }
                    out.push((all.place, at, all.from, all.to, Some(all.text)));
                }
            }
            if p.preserve { out[0].1 = at.max(1) }
            out[p.preserve as usize..].sort_by(|a, b| a.2.cmp(&b.2).then(b.3.cmp(&a.3)));
            let unit: Vec<usize> = [0].into_iter().chain(s.iter().scan(0, |n, c| { *n += c.len_utf16(); Some(*n) })).collect();
            let mut before = 0;
            for (from, to, a, b, text) in out {
                let (start, end) = w.part(&x, unit[a], unit[b]).filter(|_| p.offsets).unwrap_or((x.start, x.end));
                let (start, end) = (start.max(last_start), end.max(last_start));
                last_start = start;
                let place = places.put(std::mem::take(&mut waiting) + from - before);
                before = from;
                w.list.push(Word { text: text.unwrap_or_else(|| s[a..b].iter().collect()).into(), start, end, place, len: to - from, ..x.clone() });
            }
        }
        w.next = places.next(w.next);
    })
}
