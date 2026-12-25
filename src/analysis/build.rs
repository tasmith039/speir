//! Makes analyzers out of settings. A setting that Elasticsearch would quietly ignore is an error here.
use super::chars::{self, CharFilter};
use super::filters::{self as f, Parts, Set, Shingles};
use super::java::{Pattern, Replacement};
use super::synonyms::{self, Map as Synonyms};
use super::words::{self, Chars, Filter, MAX_WORD, Split, each_letter, lowercase, rewrite, upper};
use super::{Analyzer, Chain, languages, scripted, stemmers};
use crate::error::{EsError, Res};
use crate::scripts::{Context, Script};
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

/// The settings of one part of an analyzer. Every one has to be asked for: the rest are unknown.
pub struct Args<'a> { what: String, def: &'a Map<String, Value>, used: RefCell<Vec<&'static str>> }
impl<'a> Args<'a> {
    fn new(what: String, def: &'a Map<String, Value>) -> Self { Args { what, def, used: RefCell::new(vec!["type", "version"]) } }
    fn get(&self, key: &'static str) -> Option<&'a Value> { self.used.borrow_mut().push(key); self.def.get(key).filter(|v| !v.is_null()) }
    fn text(&self, key: &'static str) -> Res<Option<String>> {
        Ok(match self.get(key) { None => None, Some(Value::String(s)) => Some(s.clone()), Some(v @ (Value::Number(_) | Value::Bool(_))) => Some(v.to_string()), Some(_) => return Err(self.bad(format!("[{key}] must be one value"))) })
    }
    fn int(&self, key: &'static str, usual: usize) -> Res<usize> {
        let Some(s) = self.text(key)? else { return Ok(usual) };
        s.parse().map_err(|_| self.bad(format!("Failed to parse value [{s}] for setting [{key}]")))
    }
    fn flag(&self, key: &'static str, usual: bool) -> Res<bool> {
        match self.text(key)?.as_deref() { None => Ok(usual), Some("true") => Ok(true), Some("false") => Ok(false), Some(s) => Err(self.bad(format!("Failed to parse value [{s}] as only [true] or [false] are allowed."))) }
    }
    /// A list, which may also be one text with commas.
    fn list(&self, key: &'static str) -> Res<Option<Vec<String>>> {
        Ok(match self.get(key) {
            None => None,
            Some(Value::Array(a)) => Some(a.iter().map(|v| match v { Value::String(s) => Ok(s.clone()), Value::Number(_) | Value::Bool(_) => Ok(v.to_string()), _ => Err(self.bad(format!("[{key}] must be a list of texts"))) }).collect::<Res<_>>()?),
            Some(Value::String(s)) => Some(s.split(',').map(|p| trim(p).to_string()).filter(|p| !p.is_empty()).collect()),
            Some(Value::Object(_)) => return Err(self.bad(format!("[{key}] must be a list of texts"))),
            Some(v) => Some(vec![v.to_string()]),
        })
    }
    /// Files can't be used: everything is in the settings.
    fn no_file(&self, key: &'static str) -> Res<()> { match self.get(key) { None => Ok(()), Some(_) => Err(self.cant(format!("[{key}], a file,"))) } }
    fn pattern(&self, usual: Option<&str>) -> Res<Pattern> {
        let p = self.text("pattern")?.or(usual.map(String::from)).ok_or_else(|| self.bad("pattern is missing"))?;
        Pattern::new(&p, &self.text("flags")?.unwrap_or_default())
    }
    /// Stop words, where `_french_` are those of a language.
    fn stop_words(&self, key: &'static str, usual: Option<&str>, any_case: bool) -> Res<Set> {
        self.no_file("stopwords_path")?;
        let given = self.list(key)?;
        // The usual ones are all in lower case, and stay that way.
        let any_case = any_case && (given.is_some() || usual != Some("english"));
        let words = given.unwrap_or_else(|| usual.map(|l| format!("_{l}_")).into_iter().collect());
        Ok(Set::new(words.into_iter().filter(|w| w != "_none_").flat_map(|w| w.strip_prefix('_').and_then(|w| w.strip_suffix('_')).filter(|l| *l != "cjk").and_then(languages::stop_words).unwrap_or(vec![w])), any_case))
    }
    fn grams(&self, most: Option<usize>, what: &str) -> Res<(usize, usize)> {
        let (min, max) = (self.int("min_gram", 1)?, self.int("max_gram", 2)?);
        if min == 0 { return Err(self.bad("minGram must be greater than zero")) }
        if min > max { return Err(self.bad("minGram must not be greater than maxGram")) }
        if let Some(most) = most && max - min > most { return Err(self.bad(format!("The difference between max_gram and min_gram in NGram {what} must be less than or equal to: [{most}] but was [{}]. This limit can be set by changing the [index.max_ngram_diff] index level setting.", max - min))) }
        Ok((min, max))
    }
    fn script(&self) -> Res<Script> {
        let v = self.get("script").filter(|v| v.is_object()).ok_or_else(|| EsError::bad("must specify either [source] for an inline script or [id] for a stored script"))?;
        if v.get("id").is_some() { return Err(EsError::bad(format!("Cannot use stored scripts in {}", self.what.replacen("token filter", "tokenfilter", 1)))) }
        Script::parse(v, Context::Token)
    }
    fn bad(&self, why: impl std::fmt::Display) -> EsError { EsError::bad(format!("{}: {why}", self.what)) }
    fn cant(&self, what: impl std::fmt::Display) -> EsError { EsError::unsupported(format!("{what} in {}", self.what)) }
    fn done(&self) -> Res<()> {
        let used = self.used.borrow();
        match self.def.keys().find(|k| !used.contains(&k.as_str())) { None => Ok(()), Some(k) => Err(self.cant(format!("[{k}]"))) }
    }
}

/// A filter, and what has to be known about it.
#[derive(Clone)]
struct Made {
    run: Filter,
    /// What it does to a part of a word, for wildcards and normalizers.
    part: Option<Filter>,
    /// It looks at one word at a time.
    each: bool,
    /// It can put words in the same place.
    stacks: bool,
    /// Words that take up several places aren't to be read as ways through the text.
    no_graph: bool,
    synonyms: Before,
    /// It asks a script about words.
    scripts: bool,
}
/// What a filter does to the rules of a synonym filter that comes after it.
#[derive(Clone)]
enum Before { Same, Nothing, Never, Other(Filter) }
impl Made {
    fn new(run: Filter) -> Self { Made { run, part: None, each: false, stacks: false, no_graph: false, synonyms: Before::Same, scripts: false } }
    /// Changes letters, which works for a part of a word too.
    fn letters(run: Filter) -> Self { Made { part: Some(run.clone()), each: true, ..Made::new(run) } }
    fn each(run: Filter) -> Self { Made { each: true, ..Made::new(run) } }
    fn stacks(run: Filter) -> Self { Made { stacks: true, synonyms: Before::Never, ..Made::new(run) } }
}

/// The parts that the settings of an index define, next to the ones that are always there.
pub struct Factory<'a> { pub parts: &'a Value, /** Built-in parts are as they'd be when defined without settings, which for some isn't what their names alone stand for. */ pub usual: bool, pub ngram_diff: usize, pub shingle_diff: usize, /** The filters around the one that's being made. */ pub around: RefCell<Vec<String>> }

const UNSUPPORTED_FILTERS: [&str; 16] = [
    "kstem", "classic", "word_delimiter", "german_stem", "hunspell", "dictionary_decompounder", "hyphenation_decompounder", "min_hash", "delimited_payload", "phonetic", "icu_folding", "icu_normalizer", "icu_collation", "icu_transform",
    "delimited_term_freq", "dutch_kp_stem",
];
const LANGUAGE_FILTERS: [&str; 10] = ["arabic_normalization", "bengali_normalization", "german_normalization", "hindi_normalization", "indic_normalization", "persian_normalization", "scandinavian_folding", "scandinavian_normalization", "serbian_normalization", "sorani_normalization"];

/// Takes the last name off again.
struct Within<'a>(&'a RefCell<Vec<String>>);
impl Drop for Within<'_> { fn drop(&mut self) { self.0.borrow_mut().pop(); } }
impl Factory<'_> {
    /// The settings of a part: its own object, one that the index defines by that name, or a built-in one without any.
    fn look<'v>(&'v self, section: &str, v: &'v Value) -> Res<(String, String, &'v Map<String, Value>, bool)> {
        static NONE: std::sync::LazyLock<Map<String, Value>> = std::sync::LazyLock::new(Map::new);
        let what = section.replace('_', " ");
        let (name, def) = match v {
            Value::String(s) => match self.parts[section][s].as_object() { Some(d) => (s.clone(), d), None => return Ok((format!("{what} [{s}]"), s.clone(), &NONE, !self.usual)) },
            Value::Object(o) => (format!("_anonymous_{section}"), o),
            _ => return Err(EsError::bad(format!("[{section}] must be a name or an object"))),
        };
        let kind = def.get("type").and_then(Value::as_str).ok_or_else(|| EsError::bad(format!("{what} [{name}] must specify either an analyzer type, or a tokenizer")))?;
        Ok((format!("{what} [{name}]"), kind.to_string(), def, false))
    }

    fn char_filter(&self, v: &Value) -> Res<(CharFilter, bool)> {
        let (what, kind, def, by_name) = self.look("char_filter", v)?;
        let a = Args::new(what, def);
        let made = match kind.as_str() {
            "html_strip" => (chars::html_strip(a.list("escaped_tags")?.unwrap_or_default()), false),
            "mapping" if !by_name => { a.no_file("mappings_path")?; (chars::mapping(mappings(&a)?), true) }
            "pattern_replace" if !by_name => { if a.text("pattern")?.is_some_and(|p| p.is_empty()) { return Err(a.bad("pattern is missing")) } let p = a.pattern(None)?; let to = Replacement::new(&a.text("replacement")?.unwrap_or_default(), &p)?; (chars::pattern_replace(p, to), true) }
            "icu_normalizer" | "kuromoji_iteration_mark" => return Err(EsError::unsupported(a.what)),
            _ => return Err(a.bad(format!("failed to find char_filter under [{kind}]"))),
        };
        a.done()?;
        Ok(made)
    }

    fn tokenizer(&self, v: &Value) -> Res<Split> {
        let (what, kind, def, _) = self.look("tokenizer", v)?;
        let a = Args::new(what, def);
        let longest = || -> Res<usize> { let n = a.int("max_token_length", MAX_WORD)?; if n == 0 || n > 1 << 20 { return Err(a.bad(format!("maxTokenLen must be greater than 0 and less than 1048576 passed: {n}"))) } Ok(n) };
        let made = match kind.as_str() {
            "standard" => words::standard(longest()?),
            "whitespace" => words::whitespace(longest()?),
            "letter" => words::letters(),
            "lowercase" => words::small_letters(),
            "keyword" => { a.int("buffer_size", 256)?; words::whole() }
            "ngram" | "edge_ngram" => {
                let (min, max) = a.grams((kind == "ngram").then_some(self.ngram_diff), "Tokenizer")?;
                let mut keep = Chars::default();
                let classes = a.list("token_chars")?.unwrap_or_default();
                let custom = a.text("custom_token_chars")?;
                for c in &classes {
                    match c.as_str() {
                        "letter" => keep.letter = true, "digit" => keep.digit = true, "whitespace" => keep.whitespace = true, "punctuation" => keep.punctuation = true, "symbol" => keep.symbol = true,
                        "custom" => keep.custom = custom.as_ref().ok_or_else(|| a.bad("Token type: 'custom' requires setting `custom_token_chars`"))?.chars().collect(),
                        _ => return Err(a.bad(format!("Unknown token type: '{c}', must be one of [letter, digit, whitespace, punctuation, symbol, custom]"))),
                    }
                }
                words::grams(min, max, kind == "edge_ngram", (!classes.is_empty()).then_some(keep))
            }
            "pattern" => { let p = a.pattern(Some("\\W+"))?; let group = a.text("group")?.filter(|g| g != "-1").map(|g| g.parse().ok().filter(|g| *g <= p.groups).ok_or_else(|| a.bad(format!("invalid group specified: pattern only has: {} capturing groups", p.groups)))).transpose()?; words::pattern(p, group) }
            "simple_pattern" | "simple_pattern_split" => words::longest(&a.text("pattern")?.unwrap_or_default(), kind == "simple_pattern_split")?,
            "char_group" => {
                let (mut kinds, mut max) = (Chars::default(), MAX_WORD);
                if let Some(n) = a.text("max_token_length")? { max = n.parse().ok().filter(|n| *n > 0).ok_or_else(|| a.bad("[max_token_length] must be a number above 0"))? }
                for c in a.list("tokenize_on_chars")?.unwrap_or_default() {
                    match c.as_str() {
                        "letter" => kinds.letter = true, "digit" => kinds.digit = true, "whitespace" => kinds.whitespace = true, "punctuation" => kinds.punctuation = true, "symbol" => kinds.symbol = true,
                        c => kinds.custom.push(one_char(c).ok_or_else(|| a.bad(format!("Invalid escaped char in [{c}]")))?),
                    }
                }
                words::runs(max, move |c| !kinds.has(c))
            }
            "path_hierarchy" | "PathHierarchy" => {
                a.int("buffer_size", 1024)?;
                let one = |key: &'static str, usual: char| -> Res<char> { match a.text(key)? { None => Ok(usual), Some(s) => { let mut c = s.chars(); match (c.next(), c.next()) { (Some(c), None) => Ok(c), _ => Err(a.bad(format!("{key} must be a one char value"))) } } } };
                let delimiter = one("delimiter", '/')?;
                words::paths(delimiter, one("replacement", delimiter)?, a.int("skip", 0)?, a.flag("reverse", false)?)
            }
            "uax_url_email" | "classic" | "thai" | "icu_tokenizer" | "kuromoji_tokenizer" | "nori_tokenizer" | "smartcn_tokenizer" => return Err(EsError::unsupported(a.what)),
            "nGram" | "edgeNGram" => return Err(a.bad(format!("The [{kind}] tokenizer name was deprecated in 7.6. Please use the tokenizer name to [{}] for indices created in versions 8 or higher instead.", if kind == "nGram" { "ngram" } else { "edge_ngram" }))),
            _ => return Err(a.bad(format!("failed to find tokenizer under [{kind}]"))),
        };
        a.done()?;
        Ok(made)
    }

    /// One of the filters in another one.
    fn inner(&self, a: &Args, name: &str, before: &Sofar) -> Res<Made> {
        self.filter(&name.into(), before).map_err(|e| if e.reason.ends_with(&format!("failed to find filter under name [{name}]")) { a.bad(format!("refers to undefined token filter [{name}]")) } else { e })
    }
    /// While this is kept, a filter that has others in it can't be one of those too.
    fn within(&self, v: &Value) -> Res<Within<'_>> {
        let name = v.as_str().unwrap_or("_anonymous_filter");
        let mut around = self.around.borrow_mut();
        if v.is_string() && around.iter().any(|n| n == name) { return Err(EsError::bad(format!("Token filter [{name}] refers to itself, either directly or via a cycle of filters [{}]", around.join(", ")))) }
        around.push(name.to_string());
        Ok(Within(&self.around))
    }
    fn filter(&self, v: &Value, before: &Sofar) -> Res<Made> {
        let (what, kind, def, by_name) = self.look("filter", v)?;
        let a = Args::new(what.replacen("filter", "token filter", 1), def);
        let need = |key: &'static str| -> Res<Vec<String>> { a.list(key)?.ok_or_else(|| if by_name { a.bad("Analysis settings required - can't instantiate analysis factory") } else { a.bad(format!("requires [{key}] to be configured")) }) };
        let made = match kind.as_str() {
            "lowercase" => Made::letters(match a.text("language")? { None => lowercase(), Some(l) => languages::lower_case(&l.to_lowercase()).ok_or_else(|| a.bad(format!("language [{l}] not support for lower case")))? }),
            "uppercase" => Made::letters(each_letter(upper)),
            "decimal_digit" => Made::letters(each_letter(f::digit)),
            "trim" => Made::letters(rewrite(f::trim, false)),
            "cjk_width" => Made::letters(rewrite(f::width, false)),
            "asciifolding" => { let both = a.flag("preserve_original", false)?; let plain = f::ascii(false); Made { part: Some(plain.clone()), each: true, stacks: both, synonyms: Before::Other(plain), ..Made::new(f::ascii(both)) } }
            "elision" => { a.no_file("articles_path")?; let articles = if by_name { languages::FRENCH_ARTICLES.map(String::from).to_vec() } else { need("articles")? }; Made::letters(f::elision(Set::new(articles, a.flag("articles_case", false)? || by_name))) }
            "pattern_replace" => { if by_name { need("pattern")?; } let p = a.pattern(None)?; let to = Replacement::new(&a.text("replacement")?.unwrap_or_default(), &p)?; Made::letters(f::replace(p, to, a.flag("all", true)?)) }
            n if LANGUAGE_FILTERS.contains(&n) => Made::letters(rewrite(stemmers::normalizer(n).ok_or_else(|| EsError::unsupported(&a.what))?, false)),

            "stop" => { let any_case = a.flag("ignore_case", false)?; Made::each(f::stop(a.stop_words("stopwords", Some("english"), any_case)?, a.flag("remove_trailing", true)?)) }
            "reverse" => Made::each(rewrite(f::reverse, false)),
            "apostrophe" => Made::each(rewrite(f::apostrophe, false)),
            "truncate" => { let n = if by_name { 10 } else { a.int("length", 0)? }; if n == 0 { return Err(a.bad("length parameter must be provided")) } Made::each(f::truncate(n)) }
            "length" => { let (min, max) = (a.int("min", 0)?, a.int("max", i32::MAX as usize)?); if min > max { return Err(a.bad("maximum length must not be greater than minimum length")) } Made::each(f::length(min, max)) }
            "keep" => { a.no_file("keep_words_path")?; Made::each(f::keep(Set::new(need("keep_words")?, a.flag("keep_words_case", false)?))) }
            "keep_types" => { let types = need("types")?; Made::each(f::kinds(types, match a.text("mode")?.as_deref() { None | Some("include") => true, Some("exclude") => false, Some(m) => return Err(a.bad(format!("`keep_types` tokenfilter mode can only be [include] or [exclude] but was [{m}]."))) })) }
            "keyword_marker" => {
                a.no_file("keywords_path")?;
                let any_case = a.flag("ignore_case", false)?;
                match (a.text("keywords_pattern")?, a.list("keywords")?) {
                    (Some(_), Some(_)) => return Err(a.bad("cannot specify both `keywords_pattern` and `keywords` or `keywords_path`")),
                    (Some(p), None) => { let p = Pattern::whole(&p)?; Made::each(f::protect(move |w| p.has(w))) }
                    (None, _) => { let set = Set::new(need("keywords")?, any_case); Made::each(f::protect(move |w| set.has(w))) }
                }
            }
            "stemmer_override" => {
                a.no_file("rules_path")?;
                let mut to = HashMap::new();
                for rule in need("rules")? {
                    let (from, word) = rule.split_once("=>").filter(|(_, w)| !w.contains("=>") && !w.contains(',') && !trim(w).is_empty()).ok_or_else(|| a.bad(format!("Invalid Keyword override Rule:{rule}")))?;
                    for w in from.split(',') { if trim(w).is_empty() { return Err(a.bad(format!("Invalid Keyword override Rule:{rule}"))) } to.entry(trim(w).to_string()).or_insert(trim(word).to_string()); }
                }
                Made::each(f::overrides(to))
            }
            "stemmer" | "snowball" => {
                let usual = if kind == "stemmer" { "porter" } else { "English" };
                let l = a.text("language")?.or(a.text("name")?).unwrap_or(usual.into());
                let stem = if kind == "stemmer" { stemmers::stemmer(&l.to_lowercase()) } else { stemmers::snowball(&l.to_lowercase()) };
                Made::each(rewrite(stem.ok_or_else(|| EsError::unsupported(format!("[{kind}] for the language [{l}] in {}", a.what)))?, true))
            }
            "porter_stem" => Made::each(rewrite(crate_porter, true)),
            "arabic_stem" | "brazilian_stem" | "czech_stem" | "persian_stem" => Made::each(rewrite(stemmers::stemmer(kind.trim_end_matches("_stem")).ok_or_else(|| EsError::unsupported(&a.what))?, true)),
            "dutch_stem" | "french_stem" | "russian_stem" => Made::each(rewrite(stemmers::snowball(kind.trim_end_matches("_stem")).ok_or_else(|| EsError::unsupported(&a.what))?, true)),

            "limit" => { a.flag("consume_all_tokens", false)?; Made::new(f::limit(a.int("max_token_count", 1)?)) }
            "unique" => Made::new(f::unique(a.flag("only_on_same_position", false)?)),
            "remove_duplicates" => Made::new(f::unique(true)),
            "ngram" => { let (min, max) = a.grams(Some(self.ngram_diff), "Token Filter")?; Made::stacks(f::grams(min, max, false, false, a.flag("preserve_original", false)?)) }
            "edge_ngram" => {
                let (min, max) = if by_name { (1, 1) } else { a.grams(None, "")? };
                let from_end = match a.text("side")?.as_deref() { None | Some("front") => false, Some("back") => true, Some(s) => return Err(a.bad(format!("invalid side: {s}"))) };
                Made::stacks(f::grams(min, max, true, from_end, a.flag("preserve_original", false)?))
            }
            "shingle" => {
                let (min, max, singles) = (a.int("min_shingle_size", 2)?, a.int("max_shingle_size", 2)?, a.flag("output_unigrams", true)?);
                if min < 2 || max < 2 { return Err(a.bad("Min and max shingle size must be at least 2")) }
                if min > max { return Err(a.bad("Min shingle size must be <= max shingle size")) }
                let diff = max - min + singles as usize;
                if diff > self.shingle_diff { return Err(a.bad(format!("In Shingle TokenFilter the difference between max_shingle_size and min_shingle_size (and +1 if outputting unigrams) must be less than or equal to: [{}] but was [{diff}]. This limit can be set by changing the [index.max_shingle_diff] index level setting.", self.shingle_diff))) }
                let s = Shingles { min, max, singles, singles_if_none: a.flag("output_unigrams_if_no_shingles", false)?, between: a.text("token_separator")?.unwrap_or(" ".into()), filler: a.text("filler_token")?.unwrap_or("_".into()) };
                Made { stacks: singles || min != max, no_graph: singles || min != max, ..Made::stacks(f::shingles(s)) }
            }
            "common_grams" => {
                a.no_file("common_words_path")?;
                let set = if by_name { vec![] } else { a.list("common_words")?.filter(|l| !l.is_empty()).ok_or_else(|| a.bad("missing or empty [common_words] or [common_words_path] configuration for common_grams token filter"))? };
                let searching = a.flag("query_mode", false)?;
                Made { stacks: !searching, ..Made::stacks(f::common_grams(Set::new(set, a.flag("ignore_case", false)?), searching)) }
            }
            "cjk_bigram" => {
                let ignored = a.list("ignored_scripts")?.unwrap_or_default();
                let names = ["han", "hiragana", "katakana", "hangul"];
                if let Some(s) = ignored.iter().find(|s| !names.contains(&s.as_str())) { return Err(a.bad(format!("No such script: {s}"))) }
                let singles = a.flag("output_unigrams", false)?;
                Made { stacks: singles, no_graph: singles, synonyms: if singles { Before::Never } else { Before::Same }, ..Made::new(f::bigrams(f::SCRIPTS.into_iter().zip(names).filter(|(_, n)| !ignored.iter().any(|i| i == n)).map(|s| s.0).collect(), singles)) }
            }
            "fingerprint" => Made { stacks: false, ..Made::stacks(f::fingerprint(separator(&a)?, a.int("max_output_size", MAX_WORD)?)) },
            "keyword_repeat" => Made { synonyms: Before::Never, ..Made::stacks(f::repeat()) },
            "flatten_graph" => Made::new(synonyms::flatten()),
            "pattern_capture" => { let both = a.flag("preserve_original", true)?; Made { synonyms: Before::Same, ..Made::stacks(f::capture(need("patterns")?.iter().map(|p| Pattern::new(p, "")).collect::<Res<_>>()?, both)) } }
            "word_delimiter_graph" => {
                let mut types = HashMap::new();
                a.no_file("type_table_path")?;
                a.no_file("protected_words_path")?;
                for rule in a.list("type_table")?.unwrap_or_default() {
                    let bad = || a.bad(format!("Invalid Mapping Rule : [{rule}]. Only a single character is allowed."));
                    let (from, to) = rule.rsplit_once("=>").ok_or_else(|| a.bad(format!("Invalid Mapping Rule : [{rule}]")))?;
                    let kind = match trim(to) { "LOWER" => f::LOWER, "UPPER" => f::UPPER, "ALPHA" => f::ALPHA, "DIGIT" => f::DIGIT, "ALPHANUM" => f::ALPHA | f::DIGIT, "SUBWORD_DELIM" => f::DELIMITER, _ => return Err(a.bad(format!("Invalid Mapping Rule : [{rule}]. Illegal type."))) };
                    types.insert(one_char(trim(from)).ok_or_else(bad)?, kind);
                }
                let p = Parts {
                    words: a.flag("generate_word_parts", true)?, numbers: a.flag("generate_number_parts", true)?, join_words: a.flag("catenate_words", false)?, join_numbers: a.flag("catenate_numbers", false)?, join_all: a.flag("catenate_all", false)?,
                    preserve: a.flag("preserve_original", false)?, case: a.flag("split_on_case_change", true)?, numerics: a.flag("split_on_numerics", true)?, possessive: a.flag("stem_english_possessive", true)?, skip_kept: a.flag("ignore_keywords", false)?, offsets: a.flag("adjust_offsets", true)?,
                    protected: a.list("protected_words")?.map(|l| Set::new(l, false)), types,
                };
                Made { stacks: p.join_words || p.join_numbers || p.join_all || p.preserve, ..Made::stacks(f::delimited(p)) }
            }
            "predicate_token_filter" => Made { scripts: true, ..Made::new(scripted::only(a.script()?)) },
            "condition" => {
                let _within = self.within(v)?;
                let names = a.list("filter")?.unwrap_or_default();
                if names.is_empty() { return Err(EsError::bad(format!("Empty list of filters provided to {}", a.what.replacen("token filter", "tokenfilter", 1)))) }
                let (script, mut all) = (a.script()?, Made { scripts: true, ..Made::new(Arc::new(|_| {})) });
                // The rules of synonyms in it go through all that's before them, in here too.
                let mut inside = Sofar { chars: before.chars.clone(), split: before.split.clone(), filters: before.filters.clone(), never: before.never.clone(), ..Sofar::default() };
                let mut chain = vec![];
                for name in names {
                    // For Lucene the whole text ends there when that many words have been let through.
                    if self.look("filter", &name.as_str().into())?.1 == "limit" { return Err(a.cant("the filter [limit]")) }
                    let made = self.inner(&a, &name, &inside)?;
                    inside.add(&made, &name);
                    all.stacks |= made.stacks;
                    all.no_graph |= made.no_graph;
                    chain.push(made.run);
                }
                if inside.updateable.get() { before.updateable.set(true) }
                before.sets.borrow_mut().extend(inside.sets.take());
                Made { run: scripted::when(script, chain), ..all }
            }
            "multiplexer" => {
                let _within = self.within(v)?;
                let mut chains = vec![];
                for names in a.get("filters").map(|v| match v { Value::Array(l) => l.iter().filter_map(|v| v.as_str().map(String::from)).collect(), v => vec![v.as_str().unwrap_or_default().to_string()] }).unwrap_or_default() {
                    let mut chain = vec![];
                    for name in names.split(',').map(trim).filter(|n| !n.is_empty()) {
                        let made = self.inner(&a, name, before)?;
                        if !made.each { return Err(EsError::unsupported(format!("the filter [{name}] in {}", a.what))) }
                        chain.push(made.run);
                    }
                    chains.push(chain);
                }
                Made::stacks(f::multiplex(chains, a.flag("preserve_original", true)?))
            }
            "synonym" | "synonym_graph" => {
                a.no_file("synonyms_path")?;
                let updateable = a.flag("updateable", false)?;
                let lenient = a.flag("lenient", updateable)?;
                if let Some(f) = a.text("format")?.filter(|f| f != "solr") { return Err(a.cant(format!("the format [{f}]"))) }
                let rules = match (a.list("synonyms_set")?, a.get("synonyms")) {
                    (Some(_), Some(_)) => return Err(a.bad("cannot specify both `synonyms_set` and `synonyms`")),
                    (Some(names), None) => { if !updateable { return Err(a.bad("[synonyms_set] needs [updateable: true]")) } before.sets.borrow_mut().extend(names.iter().cloned()); super::sets::rules(&names, !lenient)? }
                    (None, Some(Value::Array(l))) => l.iter().map(|v| v.as_str().map(String::from).ok_or_else(|| a.bad("[synonyms] must be a list of texts"))).collect::<Res<_>>()?,
                    (None, Some(Value::String(s))) => vec![s.clone()],
                    (None, _) => return Err(if by_name { a.bad("Analysis settings required - can't instantiate analysis factory") } else { a.bad("synonym requires either `synonyms`, `synonyms_set` or `synonyms_path` to be configured") }),
                };
                if updateable { before.updateable.set(true) }
                let expand = a.flag("expand", true)?;
                let map = if let Some(split) = &before.split {
                    if let Some(n) = &before.never { return Err(EsError::bad(format!("Token filter [{n}] cannot be used to parse synonyms"))) }
                    let chain = Chain { chars: before.chars.clone(), split: split.clone(), filters: before.filters.clone(), ..Chain::default() };
                    Synonyms::parse(&rules, expand, lenient, &|text| chain.words(text).list.into_iter().map(|w| (w.text.into_owned(), w.place)).collect()).map_err(|e| EsError::bad(format!("failed to build synonyms from [{}]: {}", a.what, e.reason)))?
                } else { Synonyms::default() };
                let map = Arc::new(map);
                Made { synonyms: Before::Nothing, ..Made::stacks(if kind == "synonym" { synonyms::synonym(map) } else { synonyms::synonym_graph(map) }) }
            }
            k if UNSUPPORTED_FILTERS.contains(&k) => return Err(EsError::unsupported(format!("{}{}", a.what, if k == "word_delimiter" { "; [word_delimiter_graph] does the same" } else { "" }))),
            "nGram" | "edgeNGram" => return Err(a.bad(format!("The [{kind}] token filter name was deprecated in 6.4 and cannot be used in new indices. Please change the filter name to [{}] instead.", if kind == "nGram" { "ngram" } else { "edge_ngram" }))),
            _ => return Err(a.bad(format!("failed to find filter under name [{kind}]"))),
        };
        a.done()?;
        Ok(made)
    }

    /// An analyzer put together from its parts, all of which may be left out.
    pub fn custom(&self, chars: &[Value], tokenizer: Option<&Value>, filters: &[Value], gap: Option<usize>) -> Res<Analyzer> {
        let mut c = Chain { gap, ..Chain::default() };
        for v in chars { let (run, part) = self.char_filter(v)?; if part { c.part_chars.push(run.clone()) } c.chars.push(run) }
        if let Some(t) = tokenizer { c.split = self.tokenizer(t)? }
        c.steady = chars.is_empty() && tokenizer.and_then(Value::as_str).is_some_and(|t| ["standard", "whitespace", "letter", "lowercase"].contains(&t));
        let mut before = Sofar { chars: c.chars.clone(), split: Some(c.split.clone()), ..Sofar::default() };
        for v in filters {
            let made = self.filter(v, &before)?;
            before.add(&made, v.as_str().unwrap_or("_anonymous_filter"));
            c.scripts |= made.scripts;
            c.stacks |= made.stacks;
            c.steady &= made.each;
            c.graph &= !made.no_graph;
            c.part.extend(made.part);
            c.filters.push(made.run);
        }
        (c.updateable, c.sets) = (before.updateable.get(), before.sets.take());
        Ok(Analyzer(Arc::new(c)))
    }
    /// One that changes a keyword and leaves it in one piece.
    pub fn unnamed_normalizer(&self, chars: &[Value], filters: &[Value]) -> Res<Analyzer> {
        for v in filters { if self.filter(v, &Sofar::default())?.part.is_none() { return Err(EsError::bad(format!("Custom normalizer may not use filter [{}]", v.as_str().map_or_else(|| format!("__anonymous__{}", v["type"].as_str().unwrap_or_default()), str::to_string)))) } }
        self.custom(chars, None, filters, None)
    }
    pub fn normalizer(&self, name: &str, chars: &[Value], filters: &[Value]) -> Res<Analyzer> {
        for v in chars { if !self.char_filter(v)?.1 { return Err(EsError::bad(format!("Custom normalizer [{name}] may not use char filter [{}]", v.as_str().unwrap_or("_anonymous_")))) } }
        for v in filters { if self.filter(v, &Sofar::default())?.part.is_none() { return Err(EsError::bad(format!("Custom normalizer [{name}] may not use filter [{}]", v.as_str().unwrap_or("_anonymous_")))) } }
        self.custom(chars, None, filters, None)
    }
    /// Checks the parts that the settings define, also those that no analyzer uses.
    pub fn check(&self) -> Res<()> {
        let names = |section: &str| self.parts[section].as_object().into_iter().flatten().map(|(k, _)| Value::from(k.as_str())).collect::<Vec<_>>();
        for n in names("char_filter") { self.char_filter(&n)?; }
        for n in names("tokenizer") { self.tokenizer(&n)?; }
        for n in names("filter") { self.filter(&n, &Sofar::default())?; }
        Ok(())
    }

    /// An analyzer from the [analyzer] section, or a built-in one.
    pub fn analyzer(&self, name: &str, def: &Map<String, Value>) -> Res<Analyzer> {
        let a = Args::new(format!("analyzer [{name}]"), def);
        let values = |key: &'static str| -> Vec<Value> { match a.get(key) { None => vec![], Some(Value::Array(l)) => l.clone(), Some(Value::String(s)) => s.split(',').map(|p| Value::from(trim(p))).filter(|v| v != "").collect(), Some(v) => vec![v.clone()] } };
        let kind = match a.text("type")? { Some(t) => t, None if def.contains_key("tokenizer") => "custom".into(), None => return Err(EsError::bad(format!("analyzer [{name}] must specify either an analyzer type, or a tokenizer"))) };
        let words = |usual: Option<&str>| a.stop_words("stopwords", usual, false);
        let made = |split: Split, filters: Vec<Filter>, part: Vec<Filter>| Chain { split, filters, part, ..Chain::default() };
        let low = lowercase;
        let chain = match kind.as_str() {
            "custom" => {
                let tokenizer = a.get("tokenizer").ok_or_else(|| EsError::bad(format!("analyzer [{name}] must have a tokenizer")))?;
                let gap = a.text("position_increment_gap")?.map(|g| g.parse().map_err(|_| a.bad(format!("invalid [position_increment_gap: {g}]")))).transpose()?;
                let made = self.custom(&values("char_filter"), Some(tokenizer), &values("filter"), gap).map_err(|e| EsError { reason: if e.reason.contains(&a.what) { e.reason } else { format!("{} in {}", e.reason, a.what) }, ..e })?;
                a.done()?;
                return Ok(made);
            }
            "standard" => made(words::standard(a.int("max_token_length", MAX_WORD)?), vec![low(), f::stop(words(None)?, true)], vec![low()]),
            "simple" => made(words::letters(), vec![low()], vec![low()]),
            "stop" => made(words::letters(), vec![low(), f::stop(words(Some("english"))?, true)], vec![low()]),
            "whitespace" => made(words::whitespace(MAX_WORD), vec![], vec![]),
            "keyword" => made(words::whole(), vec![], vec![]),
            "pattern" => {
                let split = words::pattern(a.pattern(Some("\\W+"))?, None);
                let case: Vec<Filter> = if a.flag("lowercase", true)? { vec![low()] } else { vec![] };
                made(split, [case.clone(), vec![f::stop(words(None)?, true)]].concat(), case)
            }
            "fingerprint" => made(words::standard(MAX_WORD), vec![low(), f::ascii(false), f::stop(words(None)?, true), f::fingerprint(separator(&a)?, a.int("max_output_size", MAX_WORD)?)], vec![]),
            "snowball" => {
                let l = a.text("language")?.or(a.text("name")?).unwrap_or("English".into()).to_lowercase();
                let stem = stemmers::snowball(&l).ok_or_else(|| a.cant(format!("[language: {l}]")))?;
                let usual = match l.as_str() { "english" | "dutch" | "german" | "french" => Some(l.as_str()), "german2" => Some("german"), _ => None };
                let mut all = if ["english", "porter"].contains(&l.as_str()) { vec![rewrite(stemmers::possessive, false)] } else { vec![] };
                all.extend([low(), f::stop(words(usual)?, true), rewrite(stem, true)]);
                made(words::standard(MAX_WORD), all, vec![])
            }
            l if languages::has(l) => {
                let keep = a.list("stem_exclusion")?;
                if keep.is_some() && ["cjk", "greek"].contains(&l) { return Err(a.cant("[stem_exclusion]")) }
                let words = a.stop_words("stopwords", Some(l), true)?;
                let words = if l == "cjk" && a.def.get("stopwords").is_none() { Set::new(languages::stop_words(l).unwrap_or_default(), true) } else { words };
                let (filters, part) = languages::chain(l, words, keep.map(|k| Set::new(k, false))).ok_or_else(|| a.cant(format!("[{l}]")))?;
                let mut c = made(words::standard(MAX_WORD), filters, part);
                // Persian has a character that joins the parts of a word.
                if l == "persian" { c.chars = vec![chars::mapping(vec![(vec!['\u{200C}'], vec![' '])])]; c.part_chars = c.chars.clone() }
                c
            }
            "thai" => return Err(EsError::unsupported(a.what)),
            _ if name == kind => return Err(EsError::bad(format!("failed to find global analyzer [{name}]"))),
            _ => return Err(EsError::unsupported(format!("analyzer type [{kind}] in [{name}]"))),
        };
        a.done()?;
        let steady = !["keyword", "pattern", "fingerprint", "persian"].contains(&kind.as_str());
        Ok(Analyzer(Arc::new(Chain { steady, ..chain })))
    }
}

/// The parts of an analyzer that come before a filter: synonym rules go through them too.
#[derive(Default)]
struct Sofar { chars: Vec<CharFilter>, split: Option<Split>, filters: Vec<Filter>, never: Option<String>, updateable: std::cell::Cell<bool>, sets: RefCell<Vec<String>> }
impl Sofar {
    fn add(&mut self, made: &Made, name: &str) {
        match &made.synonyms { Before::Same => self.filters.push(made.run.clone()), Before::Other(f) => self.filters.push(f.clone()), Before::Nothing => {} Before::Never => self.never = self.never.take().or(Some(name.to_string())) }
    }
}

/// As Java does it: only the plain space and what comes before it.
fn trim(s: &str) -> &str { s.trim_matches(|c| c <= ' ') }
fn crate_porter(w: &mut String) { *w = crate::porter::stem(w) }
fn separator(a: &Args) -> Res<char> {
    let s = a.text("separator")?.unwrap_or(" ".into());
    let mut c = s.chars();
    match (c.next(), c.next()) { (None, _) => Ok(' '), (Some(c), None) => Ok(c), _ => Err(a.bad(format!("Setting [separator] must be a single, non-null character. [{s}] was provided."))) }
}
/// Reads "\\n" and "\\u002C" as the characters they stand for.
fn unescape(s: &str) -> Option<String> {
    let (mut out, mut rest) = (String::new(), s.chars());
    while let Some(c) = rest.next() {
        out.push(if c != '\\' { c } else {
            match rest.next()? { '\\' => '\\', 'n' => '\n', 't' => '\t', 'r' => '\r', 'b' => '\u{8}', 'f' => '\u{C}', 'u' => { let hex: String = rest.by_ref().take(4).collect(); char::from_u32(u32::from_str_radix(&hex, 16).ok().filter(|_| hex.len() == 4)?)? } _ => return None }
        });
    }
    Some(out)
}
fn one_char(s: &str) -> Option<char> { let s = unescape(s)?; let mut c = s.chars(); c.next().filter(|_| c.next().is_none()) }
/// Rules such as ":) => happy". The last arrow counts.
fn mappings(a: &Args) -> Res<Vec<(Vec<char>, Vec<char>)>> {
    let mut out: Vec<(Vec<char>, Vec<char>)> = vec![];
    let rules = match a.get("mappings") { Some(Value::Array(l)) => l.iter().map(|v| v.as_str().unwrap_or_default().to_string()).collect(), Some(Value::String(s)) => vec![s.clone()], _ => return Err(a.bad("mapping requires either `mappings` or `mappings_path` to be configured")) };
    for rule in rules {
        let bad = || a.bad(format!("Invalid Mapping Rule : [{rule}]"));
        let (from, to) = rule.rsplit_once("=>").ok_or_else(bad)?;
        let (from, to) = (unescape(trim(from)).ok_or_else(bad)?, unescape(trim(to)).ok_or_else(bad)?);
        if from.is_empty() { return Err(a.bad("cannot match the empty string")) }
        let from: Vec<char> = from.chars().collect();
        if out.iter().any(|o| o.0 == from) { return Err(a.bad(format!("match \"{}\" was already added", from.iter().collect::<String>()))) }
        out.push((from, to.chars().collect()));
    }
    Ok(out)
}
