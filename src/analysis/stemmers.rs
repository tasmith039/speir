//! What a word is reduced to in each language, and how its letters are evened out.
//!
//! `snowball/` holds the stemmers made by the Snowball compiler, `light.rs` Lucene's own. Below are the few of Lucene's
//! that are mostly tables (Apache License 2.0: see NOTICE).
use super::{is_letter, light, snowball};
use std::sync::LazyLock;

pub type Rewrite = fn(&mut String);

/// Lets one of Lucene's functions work on a word's letters. They look a little past the end of the word.
fn letters(w: &mut String, f: impl FnOnce(&mut Vec<char>, i32) -> i32) {
    let mut s: Vec<char> = w.chars().collect();
    let len = s.len() as i32;
    s.resize(s.len() + 4, '\0');
    let len = f(&mut s, len);
    w.clear();
    w.extend(&s[..len as usize]);
}
macro_rules! snow { ($name:ident) => { |w: &mut String| {
    let mut env = snowball::SnowballEnv::create(w);
    snowball::$name::stem(&mut env);
    if let std::borrow::Cow::Owned(s) = env.get_current() { *w = s }
} } }
macro_rules! light { ($name:ident) => { |w: &mut String| letters(w, |s, n| light::$name::stem(s, n)) } }
macro_rules! even { ($name:ident) => { |w: &mut String| letters(w, |s, n| light::$name::normalize(s, n)) } }

/// The languages of the [stemmer] filter.
pub fn stemmer(language: &str) -> Option<Rewrite> {
    Some(match language {
        "arabic" => light!(arabic),
        "bengali" => light!(bengali),
        "brazilian" => brazilian,
        "bulgarian" => light!(bulgarian),
        "czech" => light!(czech),
        "english" | "porter" => |w| *w = crate::porter::stem(w),
        "porter2" => snow!(english),
        "minimal_english" => light!(english_minimal),
        "possessive_english" => possessive,
        "light_finnish" => light!(finnish_light),
        "light_french" => light!(french_light),
        "minimal_french" => light!(french_minimal),
        "galician" => |w| letters(w, galician),
        "minimal_galician" => |w| letters(w, |s, n| GALICIAN["Plural"].apply(s, n)),
        "light_german" => light!(german_light),
        "minimal_german" => light!(german_minimal),
        "greek" => light!(greek),
        "hindi" => light!(hindi),
        "light_hungarian" => light!(hungarian_light),
        "indonesian" => |w| letters(w, |s, n| light::indonesian::Stemmer::default().stem(s, n, true)),
        "light_italian" => light!(italian_light),
        "latvian" => light!(latvian),
        "light_norwegian" => |w| letters(w, |s, n| light::norwegian_light::Stemmer { use_bokmaal: true, use_nynorsk: false }.stem(s, n)),
        "light_nynorsk" => |w| letters(w, |s, n| light::norwegian_light::Stemmer { use_bokmaal: false, use_nynorsk: true }.stem(s, n)),
        "minimal_norwegian" => |w| letters(w, |s, n| light::norwegian_minimal::Stemmer { use_bokmaal: true, use_nynorsk: false }.stem(s, n)),
        "minimal_nynorsk" => |w| letters(w, |s, n| light::norwegian_minimal::Stemmer { use_bokmaal: false, use_nynorsk: true }.stem(s, n)),
        "persian" => light!(persian),
        "light_portuguese" => light!(portuguese_light),
        "minimal_portuguese" => |w| letters(w, |s, n| PORTUGUESE["Plural"].apply(s, n)),
        "portuguese_rslp" => |w| letters(w, portuguese),
        "light_russian" => light!(russian_light),
        "sorani" => light!(sorani),
        "light_spanish" => light!(spanish_light),
        "spanish_plural" => light!(spanish_plural),
        "light_swedish" => light!(swedish_light),
        "german2" => snow!(german),
        other => return snowball(other),
    })
}

/// The languages of the [snowball] filter, in lower case.
pub fn snowball(language: &str) -> Option<Rewrite> {
    Some(match language {
        "arabic" => snow!(arabic),
        "armenian" => snow!(armenian),
        "basque" => snow!(basque),
        "catalan" => snow!(catalan),
        "danish" => snow!(danish),
        "dutch" => snow!(dutch),
        "english" => snow!(english),
        "estonian" => snow!(estonian),
        "finnish" => snow!(finnish),
        "french" => snow!(french),
        "german" | "german2" => snow!(german),
        "greek" => snow!(greek),
        "hindi" => snow!(hindi),
        "hungarian" => snow!(hungarian),
        "indonesian" => snow!(indonesian),
        "irish" => snow!(irish),
        "italian" => snow!(italian),
        "lithuanian" => snow!(lithuanian),
        "nepali" => snow!(nepali),
        "norwegian" => snow!(norwegian),
        "porter" => snow!(porter),
        "portuguese" => snow!(portuguese),
        "romanian" => snow!(romanian),
        "russian" => snow!(russian),
        "serbian" => snow!(serbian),
        "spanish" => snow!(spanish),
        "swedish" => snow!(swedish),
        "tamil" => snow!(tamil),
        "turkish" => snow!(turkish),
        "yiddish" => snow!(yiddish),
        _ => return None,
    })
}

/// The filters named [<language>_normalization] and [scandinavian_folding].
pub fn normalizer(name: &str) -> Option<Rewrite> {
    Some(match name {
        "arabic_normalization" => even!(arabic_letters),
        "bengali_normalization" => even!(bengali_letters),
        "german_normalization" => german_letters,
        "hindi_normalization" => even!(hindi_letters),
        "indic_normalization" => |w| letters(w, indic_letters),
        "persian_normalization" => even!(persian_letters),
        "scandinavian_folding" => |w| scandinavian(w, true),
        "scandinavian_normalization" => |w| scandinavian(w, false),
        "serbian_normalization" => serbian_letters,
        "sorani_normalization" => even!(sorani_letters),
        "romanian_normalization" => even!(romanian_letters),
        _ => return None,
    })
}

pub fn possessive(w: &mut String) {
    for end in ["'s", "'S", "\u{2019}s", "\u{2019}S", "\u{FF07}s", "\u{FF07}S"] {
        if let Some(n) = w.strip_suffix(end).map(str::len) { w.truncate(n); return }
    }
}

fn german_letters(w: &mut String) {
    // Whether the letter before can take an umlaut: "ae" is "a", but "aue" stays.
    #[derive(PartialEq)]
    enum Before { Other, Vowel, Umlaut }
    let (mut out, mut before) = (String::with_capacity(w.len() + 1), Before::Other);
    for c in w.chars() {
        let (put, now) = match c {
            'a' | 'o' => (c, Before::Umlaut),
            'u' => (c, if before == Before::Other { Before::Umlaut } else { Before::Vowel }),
            'e' if before == Before::Umlaut => { before = Before::Vowel; continue }
            'e' | 'i' | 'q' | 'y' => (c, Before::Vowel),
            'ä' => ('a', Before::Vowel),
            'ö' => ('o', Before::Vowel),
            'ü' => ('u', Before::Vowel),
            'ß' => { out.push('s'); ('s', Before::Other) }
            _ => (c, Before::Other),
        };
        out.push(put);
        before = now;
    }
    *w = out;
}

/// å, ä, æ, aa, ae and ao, and ö, ø, oe and oo: each group is one letter, or when folding just an a or an o.
fn scandinavian(w: &mut String, fold: bool) {
    let mut out = String::with_capacity(w.len());
    let mut rest = w.chars().peekable();
    while let Some(c) = rest.next() {
        let next = rest.peek().map(char::to_ascii_lowercase);
        let (put, folded, two) = match (c, next) {
            ('å', _) => ('å', 'a', false),
            ('ä' | 'æ', _) => ('æ', 'a', false),
            ('Å', _) => ('Å', 'A', false),
            ('Ä' | 'Æ', _) => ('Æ', 'A', false),
            ('ø' | 'ö', _) => ('ø', 'o', false),
            ('Ø' | 'Ö', _) => ('Ø', 'O', false),
            ('a', Some('a' | 'o')) => ('å', 'a', true),
            ('A', Some('a' | 'o')) => ('Å', 'A', true),
            ('a', Some('e')) => ('æ', 'a', true),
            ('A', Some('e')) => ('Æ', 'A', true),
            ('o', Some('e' | 'o')) => ('ø', 'o', true),
            ('O', Some('e' | 'o')) => ('Ø', 'O', true),
            _ => (c, c, false),
        };
        if two { rest.next(); }
        out.push(if fold { folded } else { put });
    }
    *w = out;
}

/// Cyrillic to Latin, without the marks.
fn serbian_letters(w: &mut String) {
    let mut out = String::with_capacity(w.len());
    for c in w.chars() {
        out.push_str(match c {
            'а' => "a", 'б' => "b", 'в' => "v", 'г' => "g", 'д' => "d", 'ђ' | 'đ' => "dj", 'е' => "e", 'ж' | 'з' | 'ž' => "z", 'и' => "i", 'ј' => "j", 'к' => "k",
            'л' => "l", 'љ' => "lj", 'м' => "m", 'н' => "n", 'њ' => "nj", 'о' => "o", 'п' => "p", 'р' => "r", 'с' => "s", 'т' => "t", 'ћ' | 'ц' | 'ч' | 'č' | 'ć' => "c",
            'у' => "u", 'ф' => "f", 'х' => "h", 'џ' => "dz", 'ш' | 'š' => "s",
            other => { out.push(other); continue }
        });
    }
    *w = out;
}

/// The scripts of India are laid out alike, 128 signs each, from Devanagari on.
fn indic_letters(s: &mut Vec<char>, mut len: i32) -> i32 {
    let place = |c: char| (0x900..0xD80).contains(&(c as i32)).then(|| ((c as i32 - 0x900) / 0x80, (c as i32) % 0x80));
    let mut i = 0;
    while i + 1 < len {
        let at = i as usize;
        i += 1;
        let (Some((script, a)), Some((same, b))) = (place(s[at]), place(s[at + 1])) else { continue };
        if same != script { continue }
        let third = if i + 1 >= len { -1 } else if s[at + 2] == '\u{200D}' { 0xFF } else { place(s[at + 2]).filter(|p| p.0 == script).map_or(-1, |p| p.1) };
        if let Some((.., c, one, _)) = INDIC.iter().find(|r| r.0 == a && r.4 & 1 << script != 0 && r.1 == b && (r.2 < 0 || r.2 == third)) {
            s[at] = char::from_u32((0x900 + script * 0x80 + one) as u32).unwrap_or(s[at]);
            let n = if *c >= 0 { 2 } else { 1 };
            s.copy_within(at + 1 + n..len as usize, at + 1);
            len -= n as i32;
        }
    }
    len
}

fn brazilian(w: &mut String) {
    let mut word: String = w.chars().filter_map(|c| c.to_lowercase().next()).map(|c| match c { 'á' | 'â' | 'ã' => 'a', 'é' | 'ê' => 'e', 'í' => 'i', 'ó' | 'ô' | 'õ' => 'o', 'ú' | 'ü' => 'u', 'ç' => 'c', 'ñ' => 'n', _ => c }).collect();
    let marks = |c: char| matches!(c, '"' | '\'' | '-' | ',' | ';' | '.' | '?' | '!');
    if word.chars().count() >= 2 && word.starts_with(marks) { word.remove(0); }
    if word.chars().count() >= 2 && word.ends_with(marks) { word.pop(); }
    let n = word.chars().count();
    if n <= 2 || n >= 30 { return }
    if !word.chars().all(is_letter) { *w = word; return }
    let vowel = |c: char| matches!(c, 'a' | 'e' | 'i' | 'o' | 'u');
    // What follows the first consonant after a vowel. The last letter doesn't count.
    let after = |s: &[char]| -> Option<Vec<char>> {
        let last = s.len().checked_sub(1)?;
        let v = (0..last).find(|i| vowel(s[*i]))?;
        let c = (v..last).find(|i| !vowel(s[*i]))?;
        Some(s[c + 1..].to_vec())
    };
    let s: Vec<char> = word.chars().collect();
    let r1 = after(&s);
    let r2 = r1.as_ref().and_then(|r| after(r));
    let last = n - 1;
    let rv = if !vowel(s[1]) { (2..last).find(|i| vowel(s[*i])).map(|i| i + 1) } else { None }
        .or_else(|| if last > 1 && vowel(s[0]) && vowel(s[1]) { (2..last).find(|i| !vowel(s[*i])).map(|i| i + 1) } else { None })
        .or((last > 2).then_some(3));
    let text = |r: Option<Vec<char>>| r.map(|r| r.into_iter().collect::<String>());
    let parts = [text(r1), text(r2), text(rv.map(|i| s[i..].to_vec()))];
    let ends = |part: usize, end: &str| parts[part - 1].as_ref().is_some_and(|p| p.ends_with(end));
    let cut = |word: &mut String, end: &str| if word.ends_with(end) { word.truncate(word.len() - end.len()) };
    let mut changed = false;
    if let Some((end, _, to)) = BRAZILIAN.iter().find(|(end, part, _)| word.ends_with(end) && ends(*part, end) && (*part != 3 || word[..word.len() - end.len()].ends_with('e'))) {
        cut(&mut word, end);
        word.push_str(to);
        changed = true;
    } else if let Some(end) = BRAZILIAN_VERBS.iter().find(|end| ends(3, end)) {
        // Lucene looks for "ira" but then takes off "ava", so these stay as they are.
        if *end != "ira" { cut(&mut word, end) }
        changed = true;
    }
    if changed {
        if ends(3, "ci") { cut(&mut word, "i") }
    } else if let Some(end) = ["os", "a", "i", "o"].iter().find(|end| ends(3, end)) {
        cut(&mut word, end);
    }
    if ends(3, "e") {
        cut(&mut word, "e");
        if ends(3, "gue") { cut(&mut word, "u") } else if ends(3, "cie") { cut(&mut word, "i") }
    }
    *w = word;
}

/// The stemmers for Galician and Portuguese that are written as lists of rules (RSLP).
struct Rule { end: Vec<char>, min: usize, to: Vec<char>, not: Vec<Vec<char>> }
struct Step { min: usize, whole: bool, ends: Vec<Vec<char>>, rules: Vec<Rule> }
type Steps = std::collections::HashMap<String, Step>;
static GALICIAN: LazyLock<Steps> = LazyLock::new(|| steps(include_str!("lists/galician.rslp")));
static PORTUGUESE: LazyLock<Steps> = LazyLock::new(|| steps(include_str!("lists/portuguese.rslp")));

fn steps(text: &str) -> Steps {
    // {"name", min, whole, {"end", ...},  then rules: {"end", min, "to", {"exception", ...}}, ... ending in };
    let list = |s: &str| -> Vec<Vec<char>> { s.split('"').skip(1).step_by(2).map(|w| w.chars().collect()).collect() };
    let (mut out, mut step): (Steps, Option<(String, Step)>) = (Steps::new(), None);
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let inside = line.trim_start_matches('{');
        let (words, inner) = inside.split_once('{').unwrap_or((inside, ""));
        let numbers: Vec<usize> = words.split('"').step_by(2).flat_map(|s| s.split(|c: char| !c.is_ascii_digit())).filter_map(|n| n.parse().ok()).collect();
        let quoted = list(words);
        match &mut step {
            None => step = Some((quoted[0].iter().collect(), Step { min: numbers[0], whole: numbers[1] == 1, ends: list(inner), rules: vec![] })),
            Some((_, s)) => s.rules.push(Rule { end: quoted[0].clone(), min: numbers[0], to: quoted.get(1).cloned().unwrap_or_default(), not: list(inner) }),
        }
        if line.ends_with(';') && let Some((name, mut s)) = step.take() {
            if s.min == 0 { s.min = s.rules.iter().map(|r| r.min + r.end.len()).min().unwrap_or(0) }
            out.insert(name, s);
        }
    }
    out
}
impl Step {
    fn apply(&self, s: &mut Vec<char>, len: i32) -> i32 {
        let word = &s[..len as usize];
        if word.len() < self.min || !self.ends.is_empty() && !self.ends.iter().any(|e| word.ends_with(e)) { return len }
        let fits = |r: &&Rule| word.len() >= r.min + r.end.len() && word.ends_with(&r.end) && !r.not.iter().any(|n| if self.whole { word == n } else { word.ends_with(n) });
        let Some(r) = self.rules.iter().find(fits) else { return len };
        let at = word.len() - r.end.len();
        if s.len() < at + r.to.len() { s.resize(at + r.to.len(), '\0') }
        s[at..at + r.to.len()].copy_from_slice(&r.to);
        (at + r.to.len()) as i32
    }
}
fn galician(s: &mut Vec<char>, mut len: i32) -> i32 {
    for step in ["Plural", "Unification", "Adverb"] { len = GALICIAN[step].apply(s, len) }
    loop {
        let before = len;
        len = GALICIAN["Augmentative"].apply(s, len);
        if len == before { break }
    }
    let before = len;
    len = GALICIAN["Noun"].apply(s, len);
    if len == before { len = GALICIAN["Verb"].apply(s, len) }
    len = GALICIAN["Vowel"].apply(s, len);
    for c in &mut s[..len as usize] { *c = match *c { 'á' => 'a', 'é' | 'ê' => 'e', 'í' => 'i', 'ó' => 'o', 'ú' => 'u', c => c } }
    len
}
fn portuguese(s: &mut Vec<char>, mut len: i32) -> i32 {
    for step in ["Plural", "Adverb", "Feminine", "Augmentative"] { len = PORTUGUESE[step].apply(s, len) }
    for step in ["Noun", "Verb", "Vowel"] {
        let before = len;
        len = PORTUGUESE[step].apply(s, len);
        if len != before { break }
    }
    for c in &mut s[..len as usize] {
        *c = match *c { 'à'..='å' => 'a', 'ç' => 'c', 'è'..='ë' => 'e', 'ì'..='ï' => 'i', 'ñ' => 'n', 'ò'..='ö' => 'o', 'ù'..='ü' => 'u', 'ý' | 'ÿ' => 'y', c => c }
    }
    len
}

/// Endings, the part of the word they must be in (R1, R2 or RV), and what they become.
const BRAZILIAN: [(&str, usize, &str); 42] = [
    ("uciones", 2, "u"), ("imentos", 2, ""), ("amentos", 2, ""), ("adores", 2, ""), ("adoras", 2, ""), ("logias", 2, "logias"), ("encias", 2, "ente"), ("amente", 1, ""),
    ("idades", 2, ""), ("acoes", 2, ""), ("imento", 2, ""), ("amento", 2, ""), ("adora", 2, ""), ("ismos", 2, ""), ("istas", 2, ""), ("logia", 2, "log"),
    ("ucion", 2, "u"), ("encia", 2, "ente"), ("mente", 2, ""), ("idade", 2, ""), ("acao", 2, ""), ("ezas", 2, ""), ("icos", 2, ""), ("icas", 2, ""),
    ("ismo", 2, ""), ("avel", 2, ""), ("ivel", 2, ""), ("ista", 2, ""), ("osos", 2, ""), ("osas", 2, ""), ("ador", 2, ""), ("ivas", 2, ""),
    ("ivos", 2, ""), ("iras", 3, "ir"), ("eza", 2, ""), ("ico", 2, ""), ("ica", 2, ""), ("oso", 2, ""), ("osa", 2, ""), ("iva", 2, ""),
    ("ivo", 2, ""), ("ira", 3, "ir"),
];
const BRAZILIAN_VERBS: [&str; 114] = [
    "issemos", "essemos", "assemos", "ariamos", "eriamos", "iriamos", "iremos", "eremos", "aremos", "avamos", "iramos", "eramos", "aramos", "asseis", "esseis", "isseis", "arieis", "erieis", "irieis", "irmos", "iamos", "armos", "ermos", "areis",
    "ereis", "ireis", "asses", "esses", "isses", "astes", "assem", "essem", "issem", "ardes", "erdes", "irdes", "ariam", "eriam", "iriam", "arias", "erias", "irias", "estes", "istes", "areis", "aveis", "aria", "eria",
    "iria", "asse", "esse", "isse", "aste", "este", "iste", "arei", "erei", "irei", "aram", "eram", "iram", "avam", "arem", "erem", "irem", "ando", "endo", "indo", "arao", "erao", "irao", "adas",
    "idas", "aras", "eras", "iras", "avas", "ares", "eres", "ires", "ados", "idos", "amos", "emos", "imos", "iras", "ieis", "ada", "ida", "ara", "era", "ira", "iam", "ado", "ido", "ias",
    "ais", "eis", "ira", "ear", "ia", "ei", "am", "em", "ar", "er", "ir", "as", "es", "is", "eu", "iu", "iu", "ou",
];
/// Two or three signs that together are one: the signs, the one, and the scripts this is true for (a bit each).
const INDIC: [(i32, i32, i32, i32, i32); 72] = [
    (0x05, 0x3E, 0x45, 0x11, 9), (0x05, 0x3E, 0x46, 0x12, 1), (0x05, 0x3E, 0x47, 0x13, 9), (0x05, 0x3E, 0x48, 0x14, 9), (0x05, 0x3E, -1, 0x06, 31), (0x05, 0x45, -1, 0x72, 1), (0x05, 0x45, -1, 0x0D, 8), (0x05, 0x46, -1, 0x04, 1), (0x05, 0x47, -1, 0x0F, 8), (0x05, 0x48, -1, 0x10, 12),
    (0x05, 0x49, -1, 0x11, 9), (0x05, 0x4A, -1, 0x12, 1), (0x05, 0x4B, -1, 0x13, 9), (0x05, 0x4C, -1, 0x14, 13), (0x06, 0x45, -1, 0x11, 9), (0x06, 0x46, -1, 0x12, 1), (0x06, 0x47, -1, 0x13, 9), (0x06, 0x48, -1, 0x14, 9), (0x07, 0x57, -1, 0x08, 256), (0x09, 0x41, -1, 0x0A, 1),
    (0x09, 0x57, -1, 0x0A, 288), (0x0E, 0x46, -1, 0x10, 256), (0x0F, 0x45, -1, 0x0D, 1), (0x0F, 0x46, -1, 0x0E, 1), (0x0F, 0x47, -1, 0x10, 1), (0x0F, 0x57, -1, 0x10, 16), (0x12, 0x3E, -1, 0x13, 256), (0x12, 0x4C, -1, 0x14, 192), (0x12, 0x55, -1, 0x13, 64), (0x12, 0x57, -1, 0x14, 288),
    (0x13, 0x57, -1, 0x14, 16), (0x15, 0x3C, -1, 0x58, 1), (0x16, 0x3C, -1, 0x59, 5), (0x17, 0x3C, -1, 0x5A, 5), (0x1C, 0x3C, -1, 0x5B, 5), (0x21, 0x3C, -1, 0x5C, 19), (0x22, 0x3C, -1, 0x5D, 19), (0x23, 0x4D, 0xFF, 0x7A, 256), (0x24, 0x4D, 0xFF, 0x4E, 2), (0x28, 0x3C, -1, 0x29, 1),
    (0x28, 0x4D, 0xFF, 0x7B, 256), (0x2B, 0x3C, -1, 0x5E, 5), (0x2F, 0x3C, -1, 0x5F, 3), (0x2C, 0x41, 0x41, 0x0B, 64), (0x30, 0x3C, -1, 0x31, 1), (0x30, 0x4D, 0xFF, 0x7C, 256), (0x32, 0x4D, 0xFF, 0x7D, 256), (0x33, 0x3C, -1, 0x34, 1), (0x33, 0x4D, 0xFF, 0x7E, 256), (0x35, 0x41, -1, 0x2E, 64),
    (0x3E, 0x45, -1, 0x49, 9), (0x3E, 0x46, -1, 0x4A, 1), (0x3E, 0x47, -1, 0x4B, 9), (0x3E, 0x48, -1, 0x4C, 9), (0x3F, 0x55, -1, 0x40, 128), (0x41, 0x41, -1, 0x42, 4), (0x46, 0x3E, -1, 0x4A, 288), (0x46, 0x42, 0x55, 0x4B, 128), (0x46, 0x42, -1, 0x4A, 128), (0x46, 0x46, -1, 0x48, 256),
    (0x46, 0x55, -1, 0x47, 192), (0x46, 0x56, -1, 0x48, 192), (0x46, 0x57, -1, 0x4C, 288), (0x47, 0x3E, -1, 0x4B, 306), (0x47, 0x57, -1, 0x4C, 18), (0x4A, 0x55, -1, 0x4B, 128), (0x72, 0x3F, -1, 0x07, 4), (0x72, 0x40, -1, 0x08, 4), (0x72, 0x47, -1, 0x0F, 4), (0x73, 0x41, -1, 0x09, 4),
    (0x73, 0x42, -1, 0x0A, 4), (0x73, 0x4B, -1, 0x13, 4),
];

#[cfg(test)]
mod tests {
    use super::*;
    fn all() -> Vec<(String, Rewrite)> {
        let light = "arabic bengali brazilian bulgarian czech english porter2 minimal_english possessive_english light_finnish light_french minimal_french galician minimal_galician light_german minimal_german greek hindi light_hungarian indonesian light_italian latvian light_norwegian light_nynorsk minimal_norwegian minimal_nynorsk persian light_portuguese minimal_portuguese portuguese_rslp light_russian sorani light_spanish spanish_plural light_swedish";
        let snow = "arabic armenian basque catalan danish dutch english estonian finnish french german greek hindi hungarian indonesian irish italian lithuanian nepali norwegian porter portuguese romanian russian serbian spanish swedish tamil turkish yiddish";
        let even = "arabic_normalization bengali_normalization german_normalization hindi_normalization indic_normalization persian_normalization scandinavian_folding scandinavian_normalization serbian_normalization sorani_normalization romanian_normalization";
        light.split(' ').map(|n| (n.to_string(), stemmer(n).unwrap())).chain(snow.split(' ').map(|n| (format!("snowball {n}"), snowball(n).unwrap()))).chain(even.split(' ').map(|n| (n.to_string(), normalizer(n).unwrap()))).collect()
    }
    /// Any text at all, not only words of the language, must come through without a panic.
    #[test]
    fn odd_words_do_no_harm() {
        let texts = [include_str!("stemmers.rs"), include_str!("light.rs"), include_str!("lists/estonian.txt"), include_str!("lists/hindi.txt"), include_str!("lists/arabic.txt"), include_str!("lists/russian.txt"), include_str!("snowball/tamil.rs"), include_str!("snowball/yiddish.rs")];
        let letters: Vec<char> = texts.iter().flat_map(|t| t.chars()).filter(|c| c.is_alphabetic()).collect();
        let mut seed = 7u64;
        let mut next = |n: usize| { seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (seed >> 33) as usize % n };
        let mut words: Vec<String> = ["", "a", "e", "s", "aa", "'s", "ß", "é", "🙂", "İ", "\u{200D}", "eee", "ees", "ieie"].map(String::from).to_vec();
        for _ in 0..4000 { let (at, n) = (next(letters.len() - 12), next(12) + 1); words.push(letters[at..at + n].iter().collect()) }
        for _ in 0..4000 { let n = next(9) + 1; words.push((0..n).map(|_| letters[next(letters.len())]).collect()) }
        for (name, f) in all() {
            for w in &words {
                let mut out = w.clone();
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&mut out))).is_err() { panic!("{name} can't take {w:?}") }
            }
        }
    }
    #[test]
    fn stems() {
        let is = |f: Rewrite, w: &str| { let mut w = w.to_string(); f(&mut w); w };
        assert_eq!(is(stemmer("light_german").unwrap(), "häusern"), "haus");
        assert_eq!(is(stemmer("brazilian").unwrap(), "quilométricos"), "quilometr");
        assert_eq!(is(stemmer("portuguese_rslp").unwrap(), "quilométricas"), "quilometr");
        assert_eq!(is(snowball("french").unwrap(), "continuellement"), "continuel");
        assert_eq!(is(normalizer("german_normalization").unwrap(), "weißbier"), "weissbier");
        assert_eq!(is(normalizer("scandinavian_folding").unwrap(), "blåbærsyltetøj"), "blabarsyltetoj");
    }
}
