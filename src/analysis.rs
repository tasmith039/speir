//! Text analyzers. `standard` splits on Unicode word boundaries (UAX #29) and lowercases, like Lucene's.
use crate::error::{EsError, Res};
use serde_json::Value;
use std::collections::BTreeMap;
use tantivy::tokenizer::*;
use crate::porter;
use unicode_segmentation::UnicodeSegmentation;

const MAX_TOKEN_CHARS: usize = 255;
const ENGLISH_STOP: [&str; 33] = [
    "a", "an", "and", "are", "as", "at", "be", "but", "by", "for", "if", "in", "into", "is", "it", "no", "not", "of", "on",
    "or", "such", "that", "the", "their", "then", "there", "these", "they", "this", "to", "was", "will", "with",
];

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
const KEYCAP: char = '\u{20E3}';
/// Fractions, superscripts and circled numbers are numeric but aren't digits, so they aren't words: "½ cup" is "cup".
fn is_digit_or_letter(c: char) -> bool { c.is_alphanumeric() && !(c.is_numeric() && matches!(c as u32, 0xB2..=0xBE | 0x2070..=0x209C | 0x2150..=0x215F | 0x2189 | 0x2460..=0x249B | 0x24EA..=0x24FF | 0x2776..=0x2793 | 0x3192..=0x32BF)) }
fn is_word(s: &str) -> bool {
    s.chars().any(|c| is_digit_or_letter(c) || c == KEYCAP && s.chars().count() > 1 || c > '\u{A8}' && PICTURES.binary_search_by(|(a, b)| if *b < c as u32 { std::cmp::Ordering::Less } else if *a > c as u32 { std::cmp::Ordering::Greater } else { std::cmp::Ordering::Equal }).is_ok())
}

/// A filter that rewrites each word and never drops one.
#[derive(Clone)]
struct Rewrite(fn(&mut String));
#[derive(Clone)]
struct RewriteTokenizer<T>(T, fn(&mut String));
struct RewriteStream<T>(T, fn(&mut String));
impl TokenFilter for Rewrite {
    type Tokenizer<T: Tokenizer> = RewriteTokenizer<T>;
    fn transform<T: Tokenizer>(self, t: T) -> RewriteTokenizer<T> { RewriteTokenizer(t, self.0) }
}
impl<T: Tokenizer> Tokenizer for RewriteTokenizer<T> {
    type TokenStream<'a> = RewriteStream<T::TokenStream<'a>>;
    fn token_stream<'a>(&'a mut self, text: &'a str) -> Self::TokenStream<'a> { RewriteStream(self.0.token_stream(text), self.1) }
}
impl<T: TokenStream> TokenStream for RewriteStream<T> {
    fn advance(&mut self) -> bool { if !self.0.advance() { return false } (self.1)(&mut self.0.token_mut().text); true }
    fn token(&self) -> &Token { self.0.token() }
    fn token_mut(&mut self) -> &mut Token { self.0.token_mut() }
}
/// Letter by letter, as Java does it: "İ" becomes a plain "i".
const LOWERCASE: Rewrite = Rewrite(|w| if w.is_ascii() { w.make_ascii_lowercase() } else { *w = w.chars().filter_map(|c| c.to_lowercase().next()).collect() });
const STEM: Rewrite = Rewrite(|w| *w = porter::stem(w));
const DROP_POSSESSIVE: Rewrite = Rewrite(|w| for end in ["'s", "'S", "\u{2019}s", "\u{2019}S", "\u{FF07}s", "\u{FF07}S"] { if let Some(n) = w.strip_suffix(end).map(str::len) { w.truncate(n); return } });

/// Splits text with a function that returns each word and where it starts.
#[derive(Clone)]
struct Splitter(for<'a> fn(&'a str) -> Words<'a>, Token);
type Words<'a> = Box<dyn Iterator<Item = (usize, &'a str)> + 'a>;
struct SplitterStream<'a>(Words<'a>, &'a mut Token);
impl Tokenizer for Splitter {
    type TokenStream<'a> = SplitterStream<'a>;
    fn token_stream<'a>(&'a mut self, text: &'a str) -> SplitterStream<'a> { self.1.reset(); SplitterStream((self.0)(text), &mut self.1) }
}
impl TokenStream for SplitterStream<'_> {
    fn advance(&mut self) -> bool {
        let Some((start, word)) = self.0.next() else { return false };
        self.1.text.clear();
        self.1.text.push_str(word);
        self.1.position = self.1.position.wrapping_add(1);
        (self.1.offset_from, self.1.offset_to) = (start, start + word.len());
        true
    }
    fn token(&self) -> &Token { self.1 }
    fn token_mut(&mut self) -> &mut Token { self.1 }
}
/// Lucene cuts very long words into pieces.
fn pieces((mut start, mut word): (usize, &str)) -> impl Iterator<Item = (usize, &str)> {
    std::iter::from_fn(move || {
        if word.is_empty() { return None }
        let (piece, rest) = word.split_at(word.char_indices().nth(MAX_TOKEN_CHARS).map_or(word.len(), |c| c.0));
        let out = (start, piece);
        (start, word) = (start + piece.len(), rest);
        Some(out)
    })
}
/// What Java calls whitespace: not the no-break spaces.
fn is_space(c: char) -> bool { c.is_whitespace() && !matches!(c, '\u{85}' | '\u{A0}' | '\u{2007}' | '\u{202F}') || ('\u{1C}'..='\u{1F}').contains(&c) }

fn standard() -> Splitter { Splitter(|t| Box::new(t.split_word_bound_indices().filter(|w| is_word(w.1)).flat_map(pieces)), Token::default()) }
fn whitespace() -> Splitter { Splitter(|t| Box::new(t.split(is_space).filter(|w| !w.is_empty()).map(|w| (w.as_ptr() as usize - t.as_ptr() as usize, w)).flat_map(pieces)), Token::default()) }

/// Runs of letters, as Java sees them: no digits, and no marks that go with a letter.
fn letters() -> Splitter { Splitter(|t| Box::new(t.split(|c| !is_letter(c)).filter(|w| !w.is_empty()).map(|w| (w.as_ptr() as usize - t.as_ptr() as usize, w)).flat_map(pieces)), Token::default()) }
fn is_letter(c: char) -> bool {
    use unicode_general_category::{GeneralCategory::*, get_general_category};
    c.is_ascii_alphabetic() || !c.is_ascii() && matches!(get_general_category(c), UppercaseLetter | LowercaseLetter | TitlecaseLetter | ModifierLetter | OtherLetter)
}

fn stop_filter() -> StopWordFilter {
    StopWordFilter::remove(ENGLISH_STOP.iter().map(|s| s.to_string()))
}

/// Between the values of a list that is indexed as one text.
const NEXT_VALUE: &str = "\u{0}\u{1D}\u{0}";
pub fn join_values(values: &[String]) -> String { values.join(NEXT_VALUE) }

/// Leaves a gap between the values of a list, so that a phrase doesn't run from one into the next.
#[derive(Clone)]
struct Lists { inner: TextAnalyzer, gap: usize }
enum ListStream<'a> { One(BoxTokenStream<'a>), Many(std::vec::IntoIter<Token>, Token) }
impl Tokenizer for Lists {
    type TokenStream<'a> = ListStream<'a>;
    fn token_stream<'a>(&'a mut self, text: &'a str) -> ListStream<'a> {
        if !text.contains(NEXT_VALUE) { return ListStream::One(self.inner.token_stream(text)) }
        let (mut out, mut base) = (vec![], 0);
        for value in text.split(NEXT_VALUE) {
            let words = tokens(&self.inner, value);
            // Dropped words at the end still take up room: see where one more word would go.
            let used = tokens(&self.inner, &format!("{value} zz")).last().map_or(0, |t| t.position).max(words.last().map_or(0, |t| t.position + 1));
            out.extend(words.into_iter().map(|t| Token { position: base + t.position, ..t }));
            base += used + self.gap;
        }
        ListStream::Many(out.into_iter(), Token::default())
    }
}
impl TokenStream for ListStream<'_> {
    fn advance(&mut self) -> bool { match self { ListStream::One(s) => s.advance(), ListStream::Many(rest, now) => rest.next().map(|t| *now = t).is_some() } }
    fn token(&self) -> &Token { match self { ListStream::One(s) => s.token(), ListStream::Many(_, now) => now } }
    fn token_mut(&mut self) -> &mut Token { match self { ListStream::One(s) => s.token_mut(), ListStream::Many(_, now) => now } }
}

/// The analyzers an index can use: the built-in ones plus those in its `settings.analysis`. A normalizer is one that
/// changes a keyword and leaves it in one piece.
#[derive(Clone, Default)]
pub struct Analyzers { words: BTreeMap<String, TextAnalyzer>, normalizers: BTreeMap<String, TextAnalyzer>, whole: BTreeMap<String, TextAnalyzer> }

const BUILT_IN: [&str; 6] = ["standard", "simple", "stop", "whitespace", "keyword", "english"];

impl Analyzers {
    pub fn from_settings(analysis: Option<&Value>) -> Res<Self> {
        let mut out: BTreeMap<String, TextAnalyzer> = BTreeMap::new();
        out.insert("standard".into(), TextAnalyzer::builder(standard()).filter(LOWERCASE).build());
        out.insert("whitespace".into(), TextAnalyzer::builder(whitespace()).build());
        out.insert("keyword".into(), TextAnalyzer::builder(RawTokenizer::default()).build());
        out.insert("simple".into(), TextAnalyzer::builder(letters()).filter(LOWERCASE).build());
        out.insert("stop".into(), TextAnalyzer::builder(letters()).filter(LOWERCASE).filter(stop_filter()).build());
        out.insert(
            "english".into(),
            TextAnalyzer::builder(standard())
                .filter(DROP_POSSESSIVE)
                .filter(LOWERCASE)
                .filter(stop_filter())
                .filter(STEM)
                .build(),
        );
        let whole = || TextAnalyzer::builder(RawTokenizer::default());
        let mut normalizers = BTreeMap::from([("lowercase".to_string(), whole().filter(LOWERCASE).build())]);
        let mut wholes = BTreeMap::from(["standard", "english", "simple", "stop"].map(|n| (n.to_string(), whole().filter(LOWERCASE).build())));
        let Some(analysis) = analysis else { return Ok(Analyzers { words: out, normalizers, whole: wholes }) };
        let sections = analysis.as_object().ok_or_else(|| EsError::bad("[analysis] must be an object"))?;
        for (section, body) in sections {
            if section == "normalizer" {
                for (name, def) in body.as_object().into_iter().flatten() {
                    if def.get("tokenizer").is_some() { return Err(EsError::bad(format!("Custom normalizer [{name}] cannot configure a tokenizer"))) }
                    let list = match def.get("filter") { None => vec![], Some(Value::Array(a)) => a.clone(), Some(one) => vec![one.clone()] };
                    if let Some(f) = list.iter().find(|f| *f != "lowercase" && *f != "asciifolding") { return Err(EsError::unsupported(format!("token filter {f} in normalizer [{name}]"))) }
                    let mut def = def.clone();
                    def["tokenizer"] = "keyword".into();
                    normalizers.insert(name.clone(), custom(name, &def)?);
                }
                continue;
            }
            if section != "analyzer" {
                return Err(EsError::unsupported(format!("custom [analysis.{section}]; only [analysis.analyzer] and [analysis.normalizer]")));
            }
            for (name, def) in body.as_object().into_iter().flatten() {
                if name == "default_search" { return Err(EsError::unsupported("an analyzer named [default_search]")) }
                // One of the built-in ones under another name.
                if let Some(ty) = def["type"].as_str().filter(|t| *t != "custom") {
                    if !BUILT_IN.contains(&ty) { return Err(EsError::unsupported(format!("analyzer type [{ty}] in [{name}]; only [custom] and {BUILT_IN:?}"))) }
                    if let Some(k) = def.as_object().into_iter().flatten().map(|(k, _)| k).find(|k| *k != "type") { return Err(EsError::unsupported(format!("[{k}] in analyzer [{name}] of type [{ty}]"))) }
                    let plain = Analyzers::from_settings(None)?;
                    out.insert(name.clone(), plain.get(ty)?);
                    match plain.whole.get(ty) { Some(w) => wholes.insert(name.clone(), w.clone()), None => wholes.remove(name) };
                    continue;
                }
                out.insert(name.clone(), custom(name, def)?);
                let list = match def.get("filter") { None => vec![], Some(Value::Array(a)) => a.clone(), Some(one) => vec![one.clone()] };
                let kept: Vec<Value> = list.into_iter().filter(|f| f == "lowercase" || f == "asciifolding").collect();
                wholes.insert(name.clone(), custom(name, &serde_json::json!({"tokenizer": "keyword", "filter": kept}))?);
            }
        }
        Ok(Analyzers { words: out, normalizers, whole: wholes })
    }
    pub fn has_normalizer(&self, name: &str) -> bool { self.normalizers.contains_key(name) }
    pub fn normalize(&self, name: &str, s: &str) -> String { self.normalizers.get(name).and_then(|n| tokens(n, s).pop()).map(|t| t.text).unwrap_or_default() }
    /// Part of a word, such as the start of one: changed the way an analyzer changes letters, but not split or stemmed.
    pub fn letters(&self, name: &str, s: &str) -> String { self.whole.get(name).map_or_else(|| s.to_string(), |a| tokens(a, s).pop().map(|t| t.text).unwrap_or_default()) }
    /// Whether anything is left of these texts to search for.
    pub fn any_words(&self, name: &str, texts: &[String]) -> Res<bool> {
        let mut analyzer = self.get(name)?;
        Ok(texts.iter().any(|t| analyzer.token_stream(t).advance()))
    }
    /// The analyzer for storing a field, which may hold a list.
    pub fn for_lists(&self, name: &str, gap: usize) -> Res<TextAnalyzer> { Ok(TextAnalyzer::from(Lists { inner: self.get(name)?, gap })) }
    /// The analyzer of a text field that doesn't name one: an index can define its own [default].
    pub fn usual(&self) -> &'static str { if self.words.contains_key("default") { "default" } else { "standard" } }
    pub fn get(&self, name: &str) -> Res<TextAnalyzer> {
        self.words.get(name).cloned().ok_or_else(|| {
            EsError::mapping(format!("analyzer [{name}] has not been configured; Speir has {:?}", self.words.keys().collect::<Vec<_>>()))
        })
    }
}

fn custom(name: &str, def: &Value) -> Res<TextAnalyzer> {
    for key in def.as_object().into_iter().flat_map(|o| o.keys()) {
        if !["type", "tokenizer", "filter"].contains(&key.as_str()) {
            return Err(EsError::unsupported(format!("[{key}] in analyzer [{name}]")));
        }
    }
    let mut b = match def["tokenizer"].as_str() {
        Some("standard") => TextAnalyzer::builder(standard()).dynamic(),
        Some("whitespace") => TextAnalyzer::builder(whitespace()).dynamic(),
        Some("keyword") => TextAnalyzer::builder(RawTokenizer::default()).dynamic(),
        Some("letter") => TextAnalyzer::builder(letters()).dynamic(),
        Some("lowercase") => TextAnalyzer::builder(letters()).filter_dynamic(LOWERCASE),
        other => return Err(EsError::unsupported(format!("tokenizer {other:?} in analyzer [{name}]"))),
    };
    let filters = match def.get("filter") {
        None => vec![],
        Some(Value::Array(a)) => a.iter().collect(),
        Some(one) => vec![one],
    };
    for f in filters {
        b = match f.as_str() {
            Some("lowercase") => b.filter_dynamic(LOWERCASE),
            Some("asciifolding") => b.filter_dynamic(AsciiFoldingFilter),
            Some("stop") => b.filter_dynamic(stop_filter()),
            Some("porter_stem" | "stemmer") => b.filter_dynamic(STEM),
            _ => return Err(EsError::unsupported(format!("token filter {f} in analyzer [{name}]"))),
        };
    }
    Ok(b.build())
}

pub fn tokens(analyzer: &TextAnalyzer, text: &str) -> Vec<Token> {
    let mut out = vec![];
    analyzer.clone().token_stream(text).process(&mut |t| out.push(t.clone()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn words(name: &str, text: &str) -> Vec<String> {
        tokens(&Analyzers::from_settings(None).unwrap().get(name).unwrap(), text).into_iter().map(|t| t.text).collect()
    }
    #[test]
    fn standard_follows_unicode_words() {
        assert_eq!(words("standard", "The QUICK, brown-fox's 3.5\" café!"), ["the", "quick", "brown", "fox's", "3.5", "café"]);
        assert_eq!(words("standard", " -- ... # * "), Vec::<String>::new());
        assert_eq!(words("standard", "a👍b ❤️ 🇳🇴🇸🇪 #️⃣ → ©"), ["a", "👍", "b", "❤️", "🇳🇴", "🇸🇪", "#️⃣", "©"]);
        assert_eq!(words("standard", "½ cup, 5 m² İstanbul"), ["cup", "5", "m", "istanbul"]);
        assert_eq!(words("standard", &"x".repeat(300)).iter().map(String::len).collect::<Vec<_>>(), [255, 45]);
        assert_eq!(words("simple", "Red-Fox's 2nd café x²"), ["red", "fox", "s", "nd", "café", "x"]);
        assert_eq!(words("whitespace", "a\u{2003}b\u{A0}c"), ["a", "b\u{A0}c"]);
    }
    #[test]
    fn english_stems_and_drops_stop_words() {
        assert_eq!(words("english", "The runner's running lamps"), ["runner", "run", "lamp"]);
    }
    #[test]
    fn lists_leave_a_gap() {
        let a = Analyzers::from_settings(None).unwrap();
        let at = |name: &str, gap, values: &[&str]| tokens(&a.for_lists(name, gap).unwrap(), &join_values(&values.iter().map(|v| v.to_string()).collect::<Vec<_>>())).iter().map(|t| t.position).collect::<Vec<_>>();
        assert_eq!(at("standard", 100, &["red lamp", "blue"]), [0, 1, 102]);
        assert_eq!(at("keyword", 0, &["cake a", "filling b", "cake a"]), [0, 1, 2]);
        assert_eq!(at("english", 0, &["box of the", "lamp"]), [0, 3]);
    }
    #[test]
    fn stop_words_leave_position_gaps() {
        let a = Analyzers::from_settings(None).unwrap().get("english").unwrap();
        assert_eq!(tokens(&a, "lamp of brass").iter().map(|t| t.position).collect::<Vec<_>>(), [0, 2]);
    }
}
