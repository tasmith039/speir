//! Where sentences and words end, for `highlight`. Elasticsearch leaves that to Java, whose rules aren't Unicode's. These
//! tables were worked out from what Java answers for every short text, and compared with it on many long ones.
use unicode_general_category::{GeneralCategory as G, get_general_category};

/// Stop: what came before is complete.
const S: i8 = -1;
/// Stop, and go back to before the full stop.
const P: i8 = -2;
/// By what comes next: a letter that can start a sentence, a small letter, something that doesn't count, a digit, a
/// closing bracket, space, `?`, a quote, a full stop, the end of a paragraph, anything else, a danda.
const SENTENCE: [[i8; 12]; 13] = [
    [1, 1, 1, 1, 1, 1, 2, 1, 3, 4, 1, 5],
    [1, 1, 1, 1, 1, 1, 2, 1, 6, 4, 1, 5],
    [S, S, 2, S, 2, 7, 2, 2, 2, 4, S, S],
    [1, 1, 6, 1, 6, 8, 2, 9, 6, 4, 10, 10],
    [S, S, 4, S, S, S, S, S, S, S, S, S],
    [S, S, 5, S, S, 5, S, S, S, S, S, S],
    [1, 1, 6, 1, 6, 8, 2, 9, 6, 4, 10, 10],
    [S, S, 7, S, S, 7, S, S, S, 4, S, S],
    [S, 1, 8, 1, 1, 11, 2, 10, 6, 4, 10, 10],
    [S, S, 9, 1, 6, 8, 2, 9, 6, 4, 12, 12],
    [S, S, 10, 1, 1, 1, 2, 10, 6, 4, 10, 10],
    [S, S, 11, 1, 1, 11, 2, 12, 6, 4, 12, 12],
    [S, S, 12, P, P, P, P, 10, P, P, 10, 10],
];
/// By what comes next: a letter, anything else, a mark on a letter, a digit, katakana, hiragana, a currency sign, a
/// control character, a dash, an ideograph, space, `%`, a new line, a long vowel sign, a quote, a comma, a danda, a
/// voiced sound mark, a full stop, a carriage return.
const WORD: [[i8; 20]; 19] = [
    [1, 2, 3, 4, 5, 6, 7, 0, 2, 8, 9, 2, 3, 10, 2, 2, 2, 11, 7, 12],
    [1, S, 1, 4, S, S, S, 1, 13, S, S, S, S, S, 13, S, 14, 1, 13, S],
    [S, S, 2, S, S, S, S, 2, S, S, S, S, S, S, S, S, S, 2, S, S],
    [S, S, S, S, S, S, S, 3, S, S, S, S, S, S, S, S, S, S, S, S],
    [1, S, 4, 4, S, S, S, 4, S, S, S, 3, S, S, 15, 15, S, 4, 15, S],
    [S, S, 2, S, 16, S, S, 5, S, S, S, S, S, 16, S, S, S, 5, S, S],
    [S, S, 2, S, S, 17, S, 6, S, S, S, S, S, 17, S, S, S, 6, S, S],
    [S, S, 2, 4, S, S, S, 7, S, S, S, S, S, S, S, S, S, 2, S, S],
    [S, S, 2, S, S, S, S, 8, S, 18, S, S, S, S, S, S, S, 2, S, S],
    [S, S, 9, S, S, S, S, 9, S, S, 9, S, 3, S, S, S, S, 9, S, 12],
    [S, S, 2, S, 16, 17, S, 10, S, S, S, S, S, 11, S, S, S, 10, S, S],
    [S, S, S, S, 16, 17, S, 11, S, S, S, S, S, 11, S, S, S, 11, S, S],
    [S, S, S, S, S, S, S, 12, S, S, S, S, 3, S, S, S, S, S, S, S],
    [1, S, S, S, S, S, S, 13, S, S, S, S, S, S, S, S, S, S, S, S],
    [S, S, S, 4, S, S, S, 14, S, S, S, S, S, S, S, S, S, S, S, S],
    [S, S, S, 4, S, S, S, 15, S, S, S, S, S, S, S, S, S, S, S, S],
    [S, S, S, S, 16, S, S, 16, S, S, S, S, S, 16, S, S, S, 16, S, S],
    [S, S, S, S, S, 17, S, 17, S, S, S, S, S, 17, S, S, S, 17, S, S],
    [S, S, S, S, S, S, S, 18, S, 18, S, S, S, S, S, S, S, S, S, S],
];
/// Where a sentence, or a word, can be complete.
const SENTENCE_ENDS: [usize; 9] = [2, 3, 4, 5, 6, 7, 8, 9, 11];
const NOT_WORD_ENDS: [usize; 3] = [0, 13, 15];

fn sentence_class(c: char) -> usize {
    match c {
        '.' | '\u{ff0e}' => 8,
        '!' | '?' | '\u{3002}' | '\u{ff01}' | '\u{ff1f}' => 6,
        '"' | '\'' => 7,
        ',' => 3,
        '\u{964}' | '\u{965}' => 11,
        '\u{2029}' => 9,
        '\t' | '\n' | '\x0c' | '\r' | '\u{2028}' => 5,
        c => match get_general_category(c) {
            G::UppercaseLetter | G::OtherLetter | G::TitlecaseLetter | G::ModifierLetter => 0,
            G::LowercaseLetter => 1,
            G::NonspacingMark | G::EnclosingMark | G::Format => 2,
            G::DecimalNumber | G::OtherNumber | G::LetterNumber => 3,
            G::ClosePunctuation | G::FinalPunctuation => 4,
            G::SpaceSeparator => 5,
            _ => 10,
        },
    }
}
fn word_class(c: char) -> usize {
    match c {
        '.' => 18,
        '"' | '\'' => 14,
        ',' | '\u{66b}' => 15,
        '%' | '&' | '\u{a2}' | '\u{66a}' | '\u{2030}' | '\u{2031}' => 11,
        '\r' => 19,
        '\n' | '\x0c' | '\u{2028}' | '\u{2029}' => 12,
        '\t' => 10,
        '#' => 6,
        '\u{964}' | '\u{965}' => 16,
        '\u{ad}' | '\u{2027}' => 8,
        '\u{309b}' | '\u{309c}' | '\u{30fb}' | '\u{30fc}' => 13,
        '\u{3099}' | '\u{309a}' => 17,
        '\u{30a1}'..='\u{30fa}' | '\u{30fd}' | '\u{30fe}' => 4,
        '\u{3041}'..='\u{3094}' | '\u{309d}' | '\u{309e}' => 5,
        '\u{3005}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' => 9,
        c => match get_general_category(c) {
            G::UppercaseLetter | G::LowercaseLetter | G::OtherLetter | G::TitlecaseLetter | G::ModifierLetter | G::SpacingMark => 0,
            G::NonspacingMark | G::EnclosingMark => 2,
            G::DecimalNumber | G::OtherNumber | G::LetterNumber => 3,
            G::CurrencySymbol => 6,
            G::Format => 7,
            G::DashPunctuation | G::ConnectorPunctuation => 8,
            G::SpaceSeparator => 10,
            _ => 1,
        },
    }
}

/// The breaks in a text, found as far as they're needed. Everything is counted in UTF-16, as Java does.
pub struct Breaks<'t> { text: &'t [u16], sentences: bool, found: Vec<usize>, known: Option<usize> }
impl<'t> Breaks<'t> {
    pub fn sentences(text: &'t [u16]) -> Self { Breaks { text, sentences: true, found: vec![0], known: None } }
    pub fn words(text: &'t [u16]) -> Self { Breaks { text, sentences: false, found: vec![0], known: None } }
    fn next(&self, from: usize) -> usize {
        let (mut state, mut at, mut complete, mut plain) = (0usize, from, None, from + 1);
        for c in char::decode_utf16(self.text[from..].iter().copied()) {
            let c = c.unwrap_or('\u{fffd}');
            let next = if self.sentences { SENTENCE[state][sentence_class(c)] } else { WORD[state][word_class(c)] };
            if next == P { return plain }
            if next == S { return complete.unwrap_or(at.max(from + 1)) }
            state = next as usize;
            at += c.len_utf16();
            if self.sentences { if state == 1 { plain = at } else if SENTENCE_ENDS.contains(&state) { complete = Some(at) } } else if !NOT_WORD_ENDS.contains(&state) { complete = Some(at) }
        }
        // When a text ends just after something like ". -", Java goes back to before the full stop.
        match (self.sentences, state) { (true, 10 | 12) => plain, (false, 13 | 15) => complete.unwrap_or(at), _ => at }
    }
    fn reach(&mut self, offset: usize) {
        while let Some(last) = self.found.last().copied().filter(|l| *l <= offset && *l < self.text.len()) { self.found.push(self.next(last).min(self.text.len())) }
    }
    /// The first break after an offset.
    pub fn after(&mut self, offset: usize) -> Option<usize> { self.reach(offset); self.found.get(self.found.partition_point(|b| *b <= offset)).copied() }
    /// The same, and remember it as the last break given.
    pub fn following(&mut self, offset: usize) -> Option<usize> { self.known = self.after(offset); self.known }
    /// The last break before an offset.
    ///
    /// For sentences, Java starts from the break it gave last. Without one before the offset it goes back to a place that
    /// looks like a break: the last full stop with a symbol after it does, as in "Hi. - there", though it isn't one.
    pub fn preceding(&mut self, offset: usize) -> usize {
        self.reach(offset);
        let last = self.found[self.found.partition_point(|b| *b < offset).saturating_sub(1)];
        let mut now = match self.known { _ if !self.sentences => last, Some(k) if k < offset => k, _ => self.looks_like_one(last, offset).unwrap_or(last) };
        if now > last || self.found.binary_search(&now).is_err() { loop { let next = self.next(now); if next >= offset || next <= now { break } now = next } } else { now = last }
        self.known = Some(now);
        now
    }
    fn looks_like_one(&self, last: usize, offset: usize) -> Option<usize> {
        let (mut at, mut symbol) = (offset, false);
        for c in char::decode_utf16(self.text[last..offset].iter().copied()).collect::<Vec<_>>().into_iter().rev() {
            let c = c.unwrap_or('\u{fffd}');
            at -= c.len_utf16();
            let class = sentence_class(c);
            // (Not after only one character, however long that is in UTF-16.)
            if class == 8 && symbol { return (char::decode_utf16(self.text[..at].iter().copied()).take(2).count() > 1).then_some(at) }
            symbol = match class { 10 | 11 if !matches!(get_general_category(c), G::OpenPunctuation | G::InitialPunctuation) => true, 2 | 4 | 5 | 7 | 10 => symbol, _ => false };
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cut(text: &str, sentences: bool) -> Vec<String> {
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut b = if sentences { Breaks::sentences(&units) } else { Breaks::words(&units) };
        b.reach(units.len());
        b.found.windows(2).map(|w| String::from_utf16_lossy(&units[w[0]..w[1]])).collect()
    }
    #[test]
    fn sentences_end_where_java_ends_them() {
        assert_eq!(cut("Mr. Smith went. 3 dogs ran. e.g. this? no.", true), ["Mr. ", "Smith went. 3 dogs ran. e.g. this? ", "no."]);
        assert_eq!(cut("He said \"Stop.\" Then (left.) x\n\nY. - z", true), ["He said \"Stop.\" ", "Then (left.) x\n\nY. - z"]);
        assert_eq!(cut("a. -", true), ["a", ".", " -"]);
        let text: Vec<u16> = "Hi. - there".encode_utf16().collect();
        assert_eq!((Breaks::sentences(&text).preceding(7), Breaks::sentences(&text).following(1)), (2, Some(11)));
        assert_eq!(cut("日本語。次の文。", true), ["日本語。", "次の文。"]);
    }
    #[test]
    fn words_end_where_java_ends_them() {
        assert_eq!(cut("foo.bar  don't x-y 1,000.5% $5 (a)", false), ["foo.bar", "  ", "don't", " ", "x-y", " ", "1,000.5%", " ", "$5", " ", "(", "a", ")"]);
        assert_eq!(cut("end- 日本 です😀", false), ["end", "-", " ", "日本", " ", "です", "😀"]);
    }
}
