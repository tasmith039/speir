//! The built-in analyzers for each language: what they do to a text, step by step, as Lucene's do (Apache License 2.0:
//! see NOTICE).
use super::filters::{self as f, Set};
use super::stemmers::{self, Rewrite};
use super::words::{Filter, each_letter, lower, lowercase, rewrite};
use unicode_general_category::{GeneralCategory, get_general_category};

const ENGLISH_STOP: &str = "a an and are as at be but by for if in into is it no not of on or such that the their then there these they this to was will with";

/// `stop` drops the stop words and `keep` marks the words that aren't stemmed.
const CHAINS: [(&str, &str); 35] = [
    ("arabic", "lowercase digits stop arabic_normalization keep stem:arabic"),
    ("armenian", "lowercase stop keep snowball:armenian"),
    ("basque", "lowercase stop keep snowball:basque"),
    ("bengali", "lowercase digits keep indic_normalization bengali_normalization stop stem:bengali"),
    ("brazilian", "lowercase stop keep stem:brazilian"),
    ("bulgarian", "lowercase stop keep stem:bulgarian"),
    ("catalan", "elision:d,l,m,n,s,t lowercase stop keep snowball:catalan"),
    ("cjk", "width lowercase bigrams stop"),
    ("czech", "lowercase stop keep stem:czech"),
    ("danish", "lowercase stop keep snowball:danish"),
    ("dutch", "lowercase stop keep dutch snowball:dutch"),
    ("english", "possessive lowercase stop keep stem:porter"),
    ("estonian", "lowercase stop keep snowball:estonian"),
    ("finnish", "lowercase stop keep snowball:finnish"),
    ("french", "elision:l,m,t,qu,n,s,j,d,c,jusqu,quoiqu,lorsqu,puisqu lowercase stop keep stem:light_french"),
    ("galician", "lowercase stop keep stem:galician"),
    ("german", "lowercase stop keep german_normalization stem:light_german"),
    ("greek", "greek stop stem:greek"),
    ("hindi", "lowercase digits keep indic_normalization hindi_normalization stop stem:hindi"),
    ("hungarian", "lowercase stop keep snowball:hungarian"),
    ("indonesian", "lowercase stop keep stem:indonesian"),
    ("irish", "hyphens elision:d,m,b irish stop keep snowball:irish"),
    ("italian", "elision:c,l,all,dall,dell,nell,sull,coll,pell,gl,agl,dagl,degl,negl,sugl,un,m,t,s,v,d lowercase stop keep stem:light_italian"),
    ("latvian", "lowercase stop keep stem:latvian"),
    ("lithuanian", "lowercase stop keep snowball:lithuanian"),
    ("norwegian", "lowercase stop keep snowball:norwegian"),
    ("persian", "lowercase digits arabic_normalization persian_normalization stop keep stem:persian"),
    ("portuguese", "lowercase stop keep stem:light_portuguese"),
    ("romanian", "lowercase stop romanian_normalization keep snowball:romanian"),
    ("russian", "lowercase stop keep snowball:russian"),
    ("serbian", "lowercase stop keep snowball:serbian serbian_normalization"),
    ("sorani", "sorani_normalization lowercase digits stop keep stem:sorani"),
    ("spanish", "lowercase stop keep stem:light_spanish"),
    ("swedish", "lowercase stop keep snowball:swedish"),
    ("turkish", "apostrophe turkish stop keep snowball:turkish"),
];
pub const FRENCH_ARTICLES: [&str; 13] = ["l", "m", "t", "qu", "n", "s", "j", "d", "c", "jusqu", "quoiqu", "lorsqu", "puisqu"];

pub fn has(language: &str) -> bool { CHAINS.iter().any(|c| c.0 == language) }

macro_rules! lists { ($($name:literal),*) => {
    fn list(language: &str) -> Option<&'static str> { Some(match language { $($name => include_str!(concat!("lists/", $name, ".txt")),)* _ => return None }) }
} }
lists!("arabic", "armenian", "basque", "bengali", "brazilian", "bulgarian", "catalan", "cjk", "czech", "danish", "dutch", "estonian", "finnish", "french", "galician", "german", "greek", "hindi", "hungarian", "indonesian", "irish", "italian", "latvian", "lithuanian", "norwegian", "persian", "portuguese", "romanian", "russian", "serbian", "sorani", "spanish", "swedish", "thai", "turkish");

/// The words of a language too common to be worth finding.
pub fn stop_words(language: &str) -> Option<Vec<String>> {
    if language == "english" { return Some(ENGLISH_STOP.split(' ').map(String::from).collect()) }
    list(language).map(|l| l.lines().filter(|w| !w.is_empty()).map(String::from).collect())
}

/// The filters of a language's analyzer, and the ones among them that also apply to a part of a word.
pub fn chain(language: &str, stop: Set, keep: Option<Set>) -> Option<(Vec<Filter>, Vec<Filter>)> {
    let (mut all, mut part) = (vec![], vec![]);
    for step in CHAINS.iter().find(|c| c.0 == language)?.1.split(' ') {
        let (name, with) = step.split_once(':').unwrap_or((step, ""));
        let (filter, letters) = match name {
            "lowercase" => (lowercase(), true),
            "greek" => (each_letter(greek), true),
            "irish" => (rewrite(irish, false), true),
            "turkish" => (rewrite(turkish, false), true),
            "digits" => (each_letter(f::digit), true),
            "width" => (rewrite(f::width, false), true),
            "elision" => (f::elision(Set::new(with.split(',').map(String::from), true)), true),
            "stop" => (f::stop(stop.clone(), true), false),
            "hyphens" => (f::stop(Set::new(["h", "n", "t"].map(String::from), true), true), false),
            "keep" => match &keep { Some(k) => { let k = k.clone(); (f::protect(move |w| k.has(w)), false) } None => continue },
            "dutch" => (f::overrides([("fiets", "fiets"), ("bromfiets", "bromfiets"), ("ei", "eier"), ("kind", "kinder")].map(|(a, b)| (a.to_string(), b.to_string())).into()), false),
            "possessive" => (rewrite(stemmers::possessive, false), false),
            "apostrophe" => (rewrite(f::apostrophe, false), false),
            "bigrams" => (f::bigrams(f::SCRIPTS.to_vec(), false), false),
            "stem" => (rewrite(stemmers::stemmer(with)?, true), false),
            "snowball" => (rewrite(stemmers::snowball(with)?, true), false),
            other => (rewrite(stemmers::normalizer(other)?, false), language != "serbian"),
        };
        if letters { part.push(filter.clone()) }
        all.push(filter);
    }
    Some((all, part))
}

/// Lower case for a language that has its own way of it.
pub fn lower_case(language: &str) -> Option<Filter> {
    Some(match language { "greek" => each_letter(greek), "irish" => rewrite(irish as Rewrite, false), "turkish" => rewrite(turkish as Rewrite, false), _ => return None })
}
/// Without accents, and with only one sigma.
fn greek(c: char) -> char {
    match c {
        'ς' => 'σ', 'Ά' | 'ά' => 'α', 'Έ' | 'έ' => 'ε', 'Ή' | 'ή' => 'η', 'Ί' | 'Ϊ' | 'ί' | 'ϊ' | 'ΐ' => 'ι', 'Ύ' | 'Ϋ' | 'ύ' | 'ϋ' | 'ΰ' => 'υ', 'Ό' | 'ό' => 'ο', 'Ώ' | 'ώ' => 'ω',
        c => lower(c),
    }
}
/// "nAthair" is "n-athair".
fn irish(w: &mut String) {
    let mut s: Vec<char> = w.chars().collect();
    if s.len() > 1 && matches!(s[0], 'n' | 't') && matches!(s[1], 'A' | 'E' | 'I' | 'O' | 'U' | 'Á' | 'É' | 'Í' | 'Ó' | 'Ú') { s.insert(1, '-') }
    *w = s.into_iter().map(lower).collect();
}
/// "I" is "ı", unless there's a dot over it.
fn turkish(w: &mut String) {
    const DOT: char = '\u{307}';
    let mark = |c: char| get_general_category(c) == GeneralCategory::NonspacingMark;
    let s: Vec<char> = w.chars().collect();
    let (mut out, mut after) = (String::with_capacity(w.len()), false);
    for (i, c) in s.iter().enumerate() {
        after = *c == 'I' || after && mark(*c);
        match c {
            &DOT if after => {}
            'I' => { after = s[i + 1..].iter().take_while(|c| mark(**c)).any(|c| *c == DOT); out.push(if after { 'i' } else { 'ı' }) }
            c => out.push(lower(*c)),
        }
    }
    *w = out;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_chain_can_be_built() {
        for (name, _) in CHAINS { assert!(chain(name, Set::new(stop_words(name).unwrap(), true), None).is_some(), "{name}") }
        let on = |f: fn(&mut String), w: &str| { let mut w = w.to_string(); f(&mut w); w };
        assert_eq!((on(turkish, "DIŞ I\u{307}N İL"), on(irish, "tÉan"), on(irish, "Tá")), ("dış in il".into(), "t-éan".into(), "tá".into()));
    }
}
