//! The processors a pipeline is made of. Each does one thing to a record, the way Elasticsearch's of the same name does it.
use super::document::{Document, also, cast, caused, copy, failed, parse};
use super::patterns::{self, Dissect, Grok};
use super::{Env, Failure, Trace};
use crate::analysis::java::{Pattern, Replacement};
use crate::dates::{self, Format};
use crate::error::{EsError, Res};
use crate::painless::limits::{self, Turn};
use crate::painless::{self, Dict, List, Order, V};
use crate::scripts::templates::{Escape, Template};
use crate::scripts::{Context, Runner, Script};
use crate::zones::Zone;
use serde_json::{Map, Value, json};
use std::rc::Rc;

/// What's said of a record that's somewhere in itself.
pub const LOOPED: &str = "Iterable object is self-referencing itself (source document)";
/// Those that there are.
const KINDS: [&str; 29] = ["append", "bytes", "convert", "csv", "date", "dissect", "dot_expander", "drop", "fail", "foreach", "grok", "gsub", "html_strip", "join", "json", "kv", "lowercase", "pipeline", "remove", "rename", "script", "set", "sort", "split", "terminate", "trim", "uppercase", "uri_parts", "urldecode"];
/// Elasticsearch has these too.
const OTHERS: [&str; 18] = ["attachment", "cef", "circle", "community_id", "date_index_name", "enrich", "fingerprint", "geo_grid", "geoip", "ip_location", "network_direction", "normalize_for_stream", "recover_failure_document", "redact", "registered_domain", "reroute", "set_security_user", "user_agent"];

// ---- what a pipeline says -------------------------------------------------------------------------------------------

/// The settings of a processor. What's read is taken out, so that what's left is what it doesn't have.
pub struct Config { /** Nothing for what isn't about a processor. */ pub kind: String, pub tag: Option<String>, all: Map<String, Value> }
/// Java's name for a value of the request.
pub fn class(v: &Value) -> &'static str { V::of(v, Order::Hash).class() }
/// Something wrong with a pipeline: which setting, of which processor.
pub fn wrong(why: String, property: Option<&str>, kind: Option<&str>, tag: Option<&str>) -> EsError {
    let mut e = parse(why);
    for (k, v) in [("processor_type", kind), ("processor_tag", tag), ("property_name", property)] { if let Some(v) = v.filter(|v| !v.is_empty()) { e = also(e, k, v) } }
    e
}
impl Config {
    pub fn new(kind: &str, all: Map<String, Value>) -> Config { Config { kind: kind.into(), tag: None, all } }
    pub fn bad(&self, property: &str, why: impl std::fmt::Display) -> EsError { wrong(format!("[{property}] {why}"), Some(property), Some(&self.kind), self.tag.as_deref()) }
    /// An error of something else, with what it's about.
    pub fn about(&self, e: EsError) -> EsError { let e = also(e, "processor_type", self.kind.clone()); match &self.tag { Some(t) => also(e, "processor_tag", t.clone()), None => e } }
    /// Java's own errors stop Elasticsearch from making the processor, and it wraps those.
    fn wrapped(&self, e: EsError) -> EsError {
        if e.kind != "illegal_argument_exception" || e.more.is_some() { return self.about(e) }
        self.about(caused(EsError::new(500, "exception", format!("java.lang.IllegalArgumentException: {}", e.reason)), "illegal_argument_exception", &e.reason))
    }
    pub fn any(&mut self, k: &str) -> Option<Value> { self.all.shift_remove(k).filter(|v| !v.is_null()) }
    pub fn maybe(&mut self, k: &str) -> Res<Option<String>> { match self.any(k) { None => Ok(None), Some(Value::String(s)) => Ok(Some(s)), Some(v) => Err(self.bad(k, format!("property isn't a string, but of type [{}]", class(&v)))) } }
    fn text(&mut self, k: &str) -> Res<String> { self.maybe(k)?.ok_or_else(|| self.bad(k, "required property is missing")) }
    pub fn flag(&mut self, k: &str, or: bool) -> Res<bool> { match self.any(k) { None => Ok(or), Some(Value::Bool(b)) => Ok(b), Some(v) => Err(self.bad(k, format!("property isn't a boolean, but of type [{}]", class(&v)))) } }
    pub fn list(&mut self, k: &str) -> Res<Option<Vec<Value>>> { match self.any(k) { None => Ok(None), Some(Value::Array(a)) => Ok(Some(a)), Some(v) => Err(self.bad(k, format!("property isn't a list, but of type [{}]", class(&v)))) } }
    pub fn map(&mut self, k: &str) -> Res<Option<Map<String, Value>>> { match self.any(k) { None => Ok(None), Some(Value::Object(o)) => Ok(Some(o)), Some(v) => Err(self.bad(k, format!("property isn't a map, but of type [{}]", class(&v)))) } }
    fn texts(&mut self, k: &str) -> Res<Option<Vec<String>>> { Ok(self.list(k)?.map(|a| a.iter().map(said).collect())) }
    /// Text that can have parts to fill in.
    fn filled(&mut self, k: &str) -> Res<Text> { let s = self.text(k)?; Text::new(&s, Escape::Json).map_err(|e| self.about(e)) }
    fn maybe_filled(&mut self, k: &str) -> Res<Option<Text>> { self.maybe(k)?.map(|s| Text::new(&s, Escape::Json).map_err(|e| self.about(e))).transpose() }
    fn one_or_more(&mut self, k: &str) -> Res<Vec<Text>> {
        let all = match self.any(k) { None => return Ok(vec![]), Some(Value::Array(a)) => a, Some(v) => vec![v] };
        all.iter().map(|v| Text::new(&said(v), Escape::Json).map_err(|e| self.about(e))).collect()
    }
    /// What's put in fields, and what makes the parts that are filled in safe.
    fn value(&mut self) -> Res<Given> {
        let kind = self.maybe("media_type")?.unwrap_or_else(|| "application/json".into());
        let escape = Some(kind.as_str()).filter(|k| ["application/json", "text/plain", "application/x-www-form-urlencoded"].contains(k)).and_then(|k| Escape::named(k).ok()).ok_or_else(|| self.bad("media_type", format!("property does not contain a supported media type [{kind}]")))?;
        let value = self.any("value");
        match self.maybe("copy_from")? {
            Some(_) if value.is_some() => Err(self.bad("copy_from", "cannot set both `copy_from` and `value` in the same processor")),
            Some(from) => Ok(Given::From(from)),
            None => Ok(Given::This(Filled::new(&value.ok_or_else(|| self.bad("value", "required property is missing"))?, escape).map_err(|e| self.about(e))?)),
        }
    }
    fn regex(&mut self, k: &str) -> Res<Pattern> { let p = self.text(k)?; pattern(&p).map_err(|e| self.bad(k, format!("Invalid regex pattern. {}", e.reason))) }
    /// The settings that nobody asked for.
    pub fn left(&self) -> Option<String> { if self.all.is_empty() { None } else { Some(self.all.keys().map(String::as_str).collect::<Vec<_>>().join(", ")) } }
    pub fn done(self) -> Res<()> {
        match self.left() { None => Ok(()), Some(left) => Err(wrong(format!("processor [{}] doesn't support one or more provided configuration parameters [{left}]", self.kind), None, Some(&self.kind), self.tag.as_deref())) }
    }
}
pub fn said(v: &Value) -> String { V::of(v, Order::Hash).to_string() }
/// One of Java's regular expressions, with Java's error for one that ends too soon.
fn pattern(p: &str) -> Res<Pattern> {
    Pattern::new(p, "").map_err(|e| {
        if e.kind == "unsupported_operation_exception" { return e }
        let wrong = |why: &str, at: Option<usize>| EsError::new(400, "pattern_syntax_exception", at.map_or_else(|| format!("{why}\n{p}"), |i| format!("{why} near index {i}\n{p}\n{}^", " ".repeat(i))));
        // What Java says of the mistakes that are made most: a bracket too many, and something that says how often of nothing.
        let (mut open, mut set, mut skip, mut fresh) = (0, false, false, true);
        for (i, c) in p.chars().enumerate() {
            match c {
                _ if skip => skip = false, '\\' => skip = true, '[' => set = true, ']' => set = false, _ if set => {}
                '(' => { open += 1; fresh = true; continue }
                ')' if open == 0 => return wrong("Unmatched closing ')'", i.checked_sub(1)),
                ')' => open -= 1, '|' => { fresh = true; continue }
                '?' if fresh && i > 0 && p.chars().nth(i - 1) == Some('(') => continue,
                '?' | '*' | '+' if fresh => return wrong(&format!("Dangling meta character '{c}'"), Some(i)),
                _ => {}
            }
            fresh = false;
        }
        let (mut open, mut set, mut skip) = (0i32, false, false);
        for c in p.chars() { match c { _ if skip => skip = false, '\\' => skip = true, '[' => set = true, ']' => set = false, '(' if !set => open += 1, ')' if !set => open -= 1, _ => {} } }
        if e.kind == "unsupported_operation_exception" || open <= 0 || set { e } else { EsError::new(400, "pattern_syntax_exception", format!("Unclosed group near index {}\n{p}", p.encode_utf16().count())) }
    })
}

/// Text, with parts to fill in when it has any.
pub enum Text { Plain(String), Template(Template) }
impl Text {
    fn new(s: &str, escape: Escape) -> Res<Text> { if s.contains("{{") { Ok(Text::Template(Template::new(s, escape)?)) } else { Ok(Text::Plain(s.into())) } }
    pub fn of(&self, d: &Document) -> Res<String> { match self { Text::Plain(s) => Ok(s.clone()), Text::Template(t) => t.fill(d.model()) } }
}
/// A value of any kind, with text to fill in anywhere in it.
pub enum Filled { Plain(Value), Text(Template), List(Vec<Filled>), Map(Vec<(Text, Filled)>) }
impl Filled {
    fn new(v: &Value, escape: Escape) -> Res<Filled> {
        Ok(match v {
            Value::String(s) if s.contains("{{") => Filled::Text(Template::new(s, escape)?),
            Value::Array(a) => Filled::List(a.iter().map(|v| Filled::new(v, escape)).collect::<Res<_>>()?),
            Value::Object(o) => Filled::Map(o.iter().map(|(k, v)| Ok((Text::new(k, escape)?, Filled::new(v, escape)?))).collect::<Res<_>>()?),
            v => Filled::Plain(v.clone()),
        })
    }
    fn of(&self, d: &Document) -> Res<V> {
        Ok(match self {
            Filled::Plain(v) => V::of(v, Order::Hash), Filled::Text(t) => V::text(t.fill(d.model())?),
            Filled::List(a) => List::new(a.iter().map(|v| v.of(d)).collect::<Res<_>>()?),
            Filled::Map(m) => { let out = Dict::of(Order::Hash); for (k, v) in m { out.put(V::text(k.of(d)?), v.of(d)?); } V::Map(Rc::new(out)) }
        })
    }
}
pub enum Given { This(Filled), From(String) }

/// A script of a pipeline. One that's kept by a name is the one that has that name when it runs.
pub struct Code { said: Value, made: Option<Script>, context: Context }
impl Code {
    fn new(said: Value, context: Context) -> Res<Code> {
        let made = Script::parse(&said, context);
        let kept = said.get("id").is_some();
        Ok(Code { made: if kept { made.map(|_| None)? } else { Some(made?) }, said, context })
    }
    fn script(&self) -> Res<Script> { match &self.made { Some(s) => Ok(s.clone()), None => Script::parse(&self.said, self.context) } }
    /// Whether it could change something, going by how it looks. When in doubt it does.
    fn changes(text: &str) -> bool {
        let b = text.as_bytes();
        let sets = (0..b.len()).any(|i| b[i] == b'=' && !(i > 0 && b"=!<>~".contains(&b[i - 1])) && !b.get(i + 1).is_some_and(|c| b"=~".contains(c)));
        sets || ["++", "--", ">>=", "<<=", "put", "add", "remove", "clear", "set", "replaceAll", "retain", "sort", "merge", "compute", "append", "move", "copy", "iterator", "field", "$", "::"].iter().any(|w| text.contains(w))
    }
}
/// Whether a processor does something for a record.
pub struct Condition(Code);
impl Condition {
    /// Whether it could be one.
    pub fn typed(v: &Value) -> Res<()> { if v.is_string() || v.is_object() { Ok(()) } else { Err(wrong(format!("[script] property isn't a map or string, but of type [{}]", class(v)), Some("script"), Some("conditional"), None)) } }
    pub fn new(v: Value) -> Res<Condition> {
        let kept = v.get("id").is_some();
        // (Elasticsearch only looks for one that's kept when it needs it.)
        if kept { return Ok(Condition(Code { said: v, made: None, context: Context::Check })) }
        Ok(Condition(Code::new(v, Context::Check)?))
    }
    pub fn text(&self) -> String { match &self.0.made { Some(s) => s.text().into(), None => said(&self.0.said["id"]) } }
    pub fn holds(&self, d: &Document) -> Res<bool> {
        let script = self.0.script()?;
        let ctx = V::Map(d.ctx.clone());
        let ctx = if Code::changes(script.text()) { copy(&ctx, true).map_err(failed)? } else { ctx };
        Runner::new(&script, None).run(0.0, &[ctx])?.bool().map_err(|t| script.error(&t))
    }
}

/// What a processor that turns text into something else does.
pub enum Turns { Lower, Upper, Trim, Html, Bytes, Url, Replace(Pattern, String) }
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum To { Int, Long, Float, Double, Bool, Text, Ip, Auto }
pub enum When { Iso, Unix, UnixMs, Tai, Format(String, Result<Vec<Format>, String>) }

pub enum Does {
    Set { field: Text, value: Given, over: bool, no_empty: bool },
    Append { field: Text, value: Given, twice: bool, no_empty: bool },
    Remove { fields: Vec<Text>, keep: Vec<Text>, skip: bool },
    Rename { field: Text, to: Text, skip: bool, over: bool },
    Turn { field: String, to: String, skip: bool, how: Turns },
    Convert { field: String, to: String, skip: bool, kind: To },
    Split { field: String, to: String, skip: bool, by: String, all: bool },
    Join { field: String, to: String, by: String },
    Sort { field: String, to: String, down: bool },
    Json { field: String, to: Option<String>, merge: bool, twice: bool, strict: bool },
    Date { field: String, to: String, zone: Option<Text>, formats: Vec<When>, shown: Vec<Format> },
    Kv { field: Text, to: Option<Text>, prefix: String, fields: (String, Pattern), values: (String, Pattern), only: Option<Vec<String>>, not: Vec<String>, trim: [Option<Pattern>; 2], brackets: bool, skip: bool },
    Csv { field: String, to: Vec<String>, separator: char, quote: char, trim: bool, empty: Option<Value>, skip: bool },
    Dots { field: String, path: Option<String>, over: bool },
    Uri { field: String, to: String, original: bool, remove: bool, skip: bool },
    Grok { field: String, grok: Box<Grok>, skip: bool, trace: bool, /** Only see whether it matches, and whether that's with one pattern. */ only: Option<bool> },
    Dissect { field: String, dissect: Dissect, skip: bool },
    Script(Code),
    Foreach { field: String, step: Box<super::Step>, skip: bool },
    Pipeline { name: Text, skip: bool },
    Fail(Text), Drop, End,
}

impl Does {
    pub fn known(kind: &str) -> bool { KINDS.contains(&kind) }
    /// Why there's no processor of this kind.
    pub fn missing(kind: &str) -> EsError { if OTHERS.contains(&kind) { EsError::unsupported(format!("the ingest processor [{kind}]")) } else { parse(format!("No processor type exists with name [{kind}]")) } }
    /// What a processor of this kind does with these settings.
    pub fn new(c: &mut Config) -> Res<Does> {
        let kind = c.kind.clone();
        Ok(match kind.as_str() {
            "set" => { let field = c.filled("field")?; let value = c.value()?; Does::Set { field, value, over: c.flag("override", true)?, no_empty: c.flag("ignore_empty_value", false)? } }
            "append" => { let field = c.filled("field")?; let value = c.value()?; Does::Append { field, value, twice: c.flag("allow_duplicates", true)?, no_empty: c.flag("ignore_empty_values", false)? } }
            "remove" => {
                let (fields, keep) = (c.one_or_more("field")?, c.one_or_more("keep")?);
                if fields.is_empty() == keep.is_empty() { return Err(wrong(if fields.is_empty() { "[keep] or [field] must be specified" } else { "[keep] and [field] cannot both be used in the same processor" }.into(), Some("keep"), Some(&kind), c.tag.as_deref())) }
                Does::Remove { fields, keep, skip: c.flag("ignore_missing", false)? }
            }
            "rename" => Does::Rename { field: c.filled("field")?, to: c.filled("target_field")?, skip: c.flag("ignore_missing", false)?, over: c.flag("override", false)? },
            "lowercase" | "uppercase" | "trim" | "html_strip" | "bytes" | "urldecode" | "gsub" => {
                let field = c.text("field")?;
                let (skip, to) = (c.flag("ignore_missing", false)?, c.maybe("target_field")?.unwrap_or_else(|| field.clone()));
                let how = match kind.as_str() { "lowercase" => Turns::Lower, "uppercase" => Turns::Upper, "trim" => Turns::Trim, "html_strip" => Turns::Html, "bytes" => Turns::Bytes, "urldecode" => Turns::Url, _ => { let p = c.regex("pattern")?; Turns::Replace(p, c.text("replacement")?) } };
                Does::Turn { field, to, skip, how }
            }
            "convert" => {
                let (field, name) = (c.text("field")?, c.text("type")?);
                let to = c.maybe("target_field")?.unwrap_or_else(|| field.clone());
                let kind = match name.to_lowercase().as_str() { "integer" => To::Int, "long" => To::Long, "float" => To::Float, "double" => To::Double, "boolean" => To::Bool, "string" => To::Text, "ip" => To::Ip, "auto" => To::Auto, _ => return Err(c.bad("type", format!("type [{name}] not supported, cannot convert field."))) };
                Does::Convert { field, to, kind, skip: c.flag("ignore_missing", false)? }
            }
            "split" => { let field = c.text("field")?; Does::Split { skip: c.flag("ignore_missing", false)?, to: c.maybe("target_field")?.unwrap_or_else(|| field.clone()), all: c.flag("preserve_trailing", false)?, by: c.text("separator")?, field } }
            "join" => { let field = c.text("field")?; Does::Join { by: c.text("separator")?, to: c.maybe("target_field")?.unwrap_or_else(|| field.clone()), field } }
            "sort" => {
                let field = c.text("field")?;
                let to = c.maybe("target_field")?.unwrap_or_else(|| field.clone());
                let order = c.maybe("order")?.unwrap_or_else(|| "asc".into());
                Does::Sort { field, to, down: match order.as_str() { "asc" => false, "desc" => true, _ => return Err(c.bad("order", format!("Sort direction [{order}] not recognized. Valid values are: [asc, desc]"))) } }
            }
            "json" => {
                let field = c.text("field")?;
                let (to, root) = (c.maybe("target_field")?, c.flag("add_to_root", false)?);
                let (twice, strategy) = (c.flag("allow_duplicate_keys", false)?, c.maybe("add_to_root_conflict_strategy")?);
                if strategy.is_some() && !root { return Err(c.bad("add_to_root_conflict_strategy", "Cannot set `add_to_root_conflict_strategy` if `add_to_root` is false")) }
                let merge = match strategy.as_deref() { None | Some("replace" | "REPLACE") => false, Some("merge" | "MERGE") => true, Some(s) => return Err(c.bad("add_to_root_conflict_strategy", format!("conflict strategy [{s}] not supported, cannot convert field."))) };
                if root && to.is_some() { return Err(c.bad("target_field", "Cannot set a target field while also setting `add_to_root` to true")) }
                let strict = c.flag("strict_json_parsing", true)?;
                Does::Json { to: if root { None } else { Some(to.unwrap_or_else(|| field.clone())) }, field, merge, twice, strict }
            }
            "date" => {
                let field = c.text("field")?;
                let to = c.maybe("target_field")?.unwrap_or_else(|| "@timestamp".into());
                let of = |c: &mut Config, k: &str| c.maybe(k)?.map(|s| Text::new(&s, Escape::Json).map_err(|e| c.about(e))).transpose();
                let zone = of(c, "timezone")?;
                if let Some(l) = c.maybe("locale")? && !l.is_empty() && !l.to_lowercase().starts_with("en") && !l.eq_ignore_ascii_case("root") { return Err(c.about(EsError::unsupported(format!("the [locale] [{l}] of a date; it reads the names of months and days in English")))) }
                let formats = c.texts("formats")?.ok_or_else(|| c.bad("formats", "required property is missing"))?;
                let mut all = vec![];
                for f in formats {
                    all.push(match f.as_str() {
                        "ISO8601" => When::Iso, "UNIX" => When::Unix, "UNIX_MS" => When::UnixMs, "TAI64N" => When::Tai,
                        _ => { let read = match dates::parse_formats(Some(&f)) { Ok(f) => Ok(f), Err(e) if e.reason.contains("Speir") => return Err(c.about(e)), Err(e) => Err(e.reason) }; When::Format(f, read) }
                    })
                }
                let shown = match c.maybe("output_format")? { None => dates::pattern("yyyy-MM-dd'T'HH:mm:ss.SSSXXX"), Some(f) => dates::parse_formats(Some(&f)).map_err(|e| if e.reason.contains("Speir") { e } else { EsError::bad(format!("invalid output format [{f}]")) }) }.map_err(|e| c.wrapped(e))?;
                Does::Date { field, to, zone, formats: all, shown }
            }
            "kv" => {
                let field = c.filled("field").map_err(|e| also(e, "property_name", "field"))?;
                let to = c.maybe_filled("target_field").map_err(|e| also(e, "property_name", "target_field"))?;
                let mut by = |k: &str| -> Res<(String, Pattern)> { let s = c.text(k)?; let p = pattern(&s).map_err(|e| c.wrapped(e))?; Ok((s, p)) };
                let (fields, values) = (by("field_split")?, by("value_split")?);
                let (only, not) = (c.texts("include_keys")?, c.texts("exclude_keys")?.unwrap_or_default());
                let mut ends = |k: &str| c.maybe(k)?.map(|s| pattern(&format!("(^([{s}]+))|([{s}]+$)")).map_err(|e| c.wrapped(e))).transpose();
                let trim = [ends("trim_key")?, ends("trim_value")?];
                let (brackets, prefix) = (c.flag("strip_brackets", false)?, c.maybe("prefix")?.unwrap_or_default());
                Does::Kv { field, to, prefix, fields, values, only, not, trim, brackets, skip: c.flag("ignore_missing", false)? }
            }
            "csv" => {
                let field = c.text("field")?;
                let to = c.texts("target_fields")?.ok_or_else(|| c.bad("target_fields", "required property is missing"))?;
                if to.is_empty() { return Err(c.bad("target_fields", "target fields list can't be empty")) }
                let mut one = |k: &str, or: char, why: &str| match c.maybe(k)? { None => Ok(or), Some(s) => { let mut all = s.chars(); match (all.next(), all.next()) { (Some(c), None) => Ok(c), _ => Err(c.bad(k, why)) } } };
                let separator = one("separator", ',', "separator has to be single character like , or ;")?;
                let quote = one("quote", '"', "quote has to be single character like \" or '")?;
                Does::Csv { field, to, separator, quote, trim: c.flag("trim", false)?, empty: c.any("empty_value"), skip: c.flag("ignore_missing", false)? }
            }
            "dot_expander" => {
                let field = c.text("field")?;
                if !field.contains('.') && field != "*" { return Err(c.bad("field", "field does not contain a dot and is not a wildcard")) }
                if field.starts_with('.') || field.ends_with('.') { return Err(c.bad("field", "Field can't start or end with a dot")) }
                if field.contains("..") { return Err(c.bad("field", "No space between dots")) }
                Does::Dots { field, path: c.maybe("path")?, over: c.flag("override", false)? }
            }
            "uri_parts" => Does::Uri { field: c.text("field")?, to: c.maybe("target_field")?.unwrap_or_else(|| "url".into()), remove: c.flag("remove_if_successful", false)?, original: c.flag("keep_original", true)?, skip: c.flag("ignore_missing", false)? },
            "grok" => {
                let field = c.text("field")?;
                let all = c.texts("patterns")?.ok_or_else(|| c.bad("patterns", "required property is missing"))?;
                let (trace, skip, only) = (c.flag("trace_match", false)?, c.flag("ignore_missing", false)?, c.flag("validate_only", false)?);
                let ecs = c.maybe("ecs_compatibility")?.unwrap_or_else(|| "disabled".into());
                if all.is_empty() { return Err(c.bad("patterns", "List of patterns must not be empty")) }
                if !["disabled", "v1"].contains(&ecs.as_str()) { return Err(c.bad("ecs_compatibility", format!("unsupported mode '{ecs}'"))) }
                let own = c.map("pattern_definitions")?.unwrap_or_default();
                let grok = Grok::new(&all, &own, &ecs, trace).map_err(|e| c.bad("patterns", format!("Invalid regex pattern found in: [{}]. {}", all.join(", "), e.reason)))?;
                Does::Grok { field, grok: Box::new(grok), skip, trace, only: only.then_some(all.len() == 1) }
            }
            "dissect" => { let (field, p) = (c.text("field")?, c.text("pattern")?); let between = c.maybe("append_separator")?.unwrap_or_default(); let skip = c.flag("ignore_missing", false)?; Does::Dissect { field, dissect: Dissect::new(&p, &between).map_err(|e| c.about(e))?, skip } }
            "script" => {
                let said: Map<String, Value> = ["lang", "source", "id", "params", "options"].iter().filter_map(|k| Some((k.to_string(), c.any(k)?))).collect();
                Does::Script(Code::new(Value::Object(said), Context::Ingest).map_err(|e| c.wrapped(e))?)
            }
            "foreach" => {
                let field = c.text("field")?;
                let inner = c.map("processor")?.ok_or_else(|| c.bad("processor", "required property is missing"))?;
                if inner.len() != 1 { return Err(c.bad("processor", "Must specify exactly one processor type")) }
                let skip = c.flag("ignore_missing", false)?;
                let (name, v) = inner.into_iter().next().expect("there's one");
                let step = super::Step::new(&name, v).map_err(|mut e| { if let Some(Value::Object(mut o)) = e.more.as_deref().cloned() { o.insert("processor_type".into(), json!("foreach")); if let Some(t) = &c.tag { o.insert("processor_tag".into(), json!(t)); } e = e.with(Value::Object(o)) } e })?;
                Does::Foreach { field, step: Box::new(step), skip }
            }
            "pipeline" => Does::Pipeline { name: c.filled("name")?, skip: c.flag("ignore_missing_pipeline", false)? },
            "fail" => Does::Fail(c.filled("message")?),
            "drop" => Does::Drop,
            "terminate" => Does::End,
            other => return Err(c.about(Does::missing(other))),
        })
    }

    /// Do it to a record. Without one afterwards, the record is dropped.
    pub fn run(&self, d: &Document, env: &Env, trace: &mut Trace) -> Result<bool, Failure> {
        match self {
            Does::Drop => return Ok(false),
            Does::End => d.ended.set(true),
            Does::Pipeline { name, skip } => {
                let name = name.of(d)?;
                return match env.find(&name)? { Some(p) => p.run(d, env, trace), None if env.outside(&name) => { env.send(&name, d)?; Ok(true) } None if *skip => Ok(true), None => Err(super::pipelines::gone(500, &name).into()) }
            }
            Does::Foreach { field, step, skip } => each(d, field, step, *skip, env)?,
            _ => { let _turn = Turn::start(); self.simple(d)?; limits::step().map_err(|t| EsError::bad(t.why))? }
        }
        Ok(true)
    }
    fn simple(&self, d: &Document) -> Res<()> {
        match self {
            Does::Set { field, value, over, no_empty } => {
                let path = field.of(d)?;
                if !over && !d.maybe(&path)?.is_null() { return Ok(()) }
                let empty = |v: &V| v.is_null() || matches!(v, V::Str(s) if s.is_empty());
                match value {
                    Given::From(from) => { let v = d.found(from, *no_empty)?; if *no_empty && empty(&v) { Ok(()) } else { d.set(&path, copy(&v, false).map_err(failed)?) } }
                    Given::This(f) => { let v = f.of(d)?; if *no_empty && matches!(f, Filled::Text(_)) && empty(&v) { Ok(()) } else { d.set(&path, v) } }
                }
            }
            Does::Append { field, value, twice, no_empty } => {
                let path = field.of(d)?;
                let v = match value { Given::From(from) => { let v = d.found(from, *no_empty)?; if *no_empty && v.is_null() { return Ok(()) } copy(&v, false).map_err(failed)? } Given::This(f) => f.of(d)? };
                d.append(&path, &v, *twice, *no_empty)
            }
            Does::Remove { fields, keep, skip } => {
                for f in fields { let path = f.of(d)?; if !skip || d.has(&path, false)? { d.remove(&path)? } }
                if keep.is_empty() { return Ok(()) }
                let keep = keep.iter().map(|k| k.of(d)).collect::<Res<Vec<_>>>()?;
                let under = |a: &str, b: &str| a.strip_prefix(b).is_some_and(|r| r.is_empty() || r.starts_with('.'));
                let mut all = vec![];
                names(&V::Map(d.ctx.clone()), "", &mut all);
                for name in all { if !super::METADATA.contains(&name.as_str()) && !keep.iter().any(|k| under(&name, k) || under(k, &name)) && d.has(&name, false)? { d.remove(&name)? } }
                Ok(())
            }
            Does::Rename { field, to, skip, over } => {
                let path = field.of(d)?;
                if path.is_empty() || !d.has(&path, true)? { return if *skip { Ok(()) } else { Err(EsError::bad(format!("field [{path}] doesn't exist"))) } }
                let target = to.of(d)?;
                if d.has(&target, true)? && !over { return Err(EsError::bad(format!("field [{target}] already exists"))) }
                let v = d.get(&path)?;
                d.remove(&path)?;
                d.set(&target, v.clone()).or_else(|e| { d.set(&path, v)?; Err(e) })
            }
            Does::Turn { field, to, skip, how } => {
                let v = match d.found(field, *skip)? {
                    V::Null if *skip => return Ok(()),
                    V::Null => return Err(EsError::bad(format!("field [{field}] is null, cannot process it."))),
                    V::Str(s) => how.turn(&s)?,
                    V::List(l) => { let all = l.all.borrow().clone(); List::new(all.iter().map(|v| match v { V::Str(s) => how.turn(s), V::Null => Err(EsError::new(500, "null_pointer_exception", "Cannot invoke \"Object.getClass()\" because \"value\" is null")), v => Err(EsError::bad(format!("value [{v}] of type [{}] in list field [{field}] cannot be cast to [java.lang.String]", v.class()))) }).collect::<Res<_>>()?) }
                    v => return Err(cast(field, &v, "java.lang.String")),
                };
                d.set(to, v)
            }
            Does::Convert { field, to, skip, kind } => {
                let v = match d.found(field, *skip)? {
                    V::Null if *skip => return Ok(()),
                    V::Null => return Err(EsError::bad(format!("Field [{field}] is null, cannot be converted to type [{}]", kind.name()))),
                    V::List(l) => { let all = l.all.borrow().clone(); List::new(all.iter().map(|v| kind.convert(v)).collect::<Res<_>>()?) }
                    v => kind.convert(&v)?,
                };
                d.set(to, v)
            }
            Does::Split { field, to, skip, by, all } => {
                let s = match d.found(field, *skip)? { V::Null if *skip => return Ok(()), V::Null => return Err(EsError::bad(format!("field [{field}] is null, cannot split."))), V::Str(s) => s, v => return Err(cast(field, &v, "java.lang.String")) };
                d.set(to, List::new(split(&pattern(by)?, &s, if *all { -1 } else { 0 }).iter().map(V::text).collect()))
            }
            Does::Join { field, to, by } => {
                let all = list(d, field, "join")?;
                if all.iter().any(V::is_null) { return Err(also(EsError::new(500, "null_pointer_exception", ""), "reason", Value::Null)) }
                d.set(to, V::text(all.iter().map(V::to_string).collect::<Vec<_>>().join(by)))
            }
            Does::Sort { field, to, down } => {
                let mut all = list(d, field, "sort")?;
                for p in all.windows(2) { let (a, b) = if *down { (&p[0], &p[1]) } else { (&p[1], &p[0]) }; comparable(a, b)? }
                all.sort_by(|a, b| { let o = painless::compare(a, b).unwrap_or(std::cmp::Ordering::Equal); if *down { o.reverse() } else { o } });
                d.set(to, List::new(all))
            }
            Does::Json { field, to, merge, twice, strict } => {
                let v = read(&d.get(field)?, *twice, *strict)?;
                if let Some(to) = to { return d.set(to, v) }
                let V::Map(m) = &v else { return Err(EsError::bad("cannot add non-map fields to root of document")) };
                if *merge { merged(&d.ctx, m) } else { m.pairs().into_iter().try_for_each(|(k, v)| d.ctx.write(k, v).map(|_| ()).map_err(failed)) }
            }
            Does::Date { field, to, zone, formats, shown } => {
                let v = d.get(field)?;
                let (text, wrong) = (v.to_string(), |why: Option<EsError>| { let e = EsError::bad(format!("unable to parse date [{v}]")); match why { Some(w) => also(e, "caused_by", w.body()), None => e } });
                let mut first = None;
                for f in formats {
                    let done = zone.as_ref().map(|z| place(&z.of(d)?)).transpose().and_then(|z| { let (ms, nanos) = f.read(&text, z.as_deref())?; Ok(dates::show_in(ms, nanos, shown, z.as_deref())) });
                    match done { Ok(s) => return d.set(to, V::text(s)), Err(e) if e.kind == "unsupported_operation_exception" => return Err(e), Err(e) => { first.get_or_insert(e); } }
                }
                Err(wrong(first))
            }
            Does::Kv { field, to, prefix, fields, values, only, not, trim, brackets, skip } => {
                let field = &field.of(d)?;
                let to = to.as_ref().map(|t| t.of(d)).transpose()?.filter(|t| !t.is_empty()).map_or(String::new(), |t| t + ".");
                if field.is_empty() && *skip { return Ok(()) }
                if !skip && (field.is_empty() || !d.has(field, false)?) { return Err(EsError::bad(format!("field [{field}] doesn't exist"))) }
                let s = match d.found(field, *skip)? { V::Null if *skip => return Ok(()), V::Null => return Err(EsError::bad(format!("field [{field}] is null, cannot extract key-value pairs."))), V::Str(s) => s, v => return Err(cast(field, &v, "java.lang.String")) };
                let bare = |p: &Option<Pattern>, s: &str| p.as_ref().map_or(s.to_string(), |p| replaced(p, s, &Replacement::new("", p).expect("it's empty")));
                for part in split(&fields.1, &s, 0) {
                    let kv = split(&values.1, &part, 2);
                    let [k, v] = &kv[..] else { return Err(EsError::bad(format!("field [{field}] does not contain value_split [{}]", values.0))) };
                    let k = bare(&trim[0], k);
                    if only.as_ref().is_some_and(|o| !o.contains(&k)) || not.contains(&k) { continue }
                    let v = if *brackets { let v = v.strip_prefix(['(', '[', '<', '"', '\'']).unwrap_or(v); v.strip_suffix([')', ']', '>', '"', '\'']).unwrap_or(v) } else { v };
                    let (path, v) = (format!("{to}{prefix}{k}"), V::text(bare(&trim[1], v)));
                    if d.has(&path, false)? { d.append(&path, &v, true, false)? } else { d.set(&path, v)? }
                }
                Ok(())
            }
            Does::Csv { field, to, separator, quote, trim, empty, skip } => {
                let Some(line) = d.text(field, *skip)? else { return Ok(()) };
                // (What's before a mistake is there when it fails.)
                let (all, found) = patterns::csv(&line, to.len(), *separator, *quote, *trim);
                for (name, v) in to.iter().zip(all) { match v { Some(s) => d.set(name, V::text(s))?, None => if let Some(e) = empty { d.set(name, V::of(e, Order::Hash))? } } }
                found
            }
            Does::Dots { field, path, over } => {
                let full = |f: &str| path.as_ref().map_or(f.to_string(), |p| format!("{p}.{f}"));
                let map = match path { None => d.ctx.clone(), Some(p) => match d.get(p)? { V::Map(m) => m, V::Null => return Err(EsError::new(500, "null_pointer_exception", format!("Cannot invoke \"java.util.Map.{}\" because \"map\" is null", if field == "*" { "keySet()" } else { "containsKey(Object)" }))), v => return Err(cast(p, &v, "java.util.Map")) } };
                let all: Vec<String> = if field == "*" { map.keys().iter().map(V::to_string).filter(|k| k.find('.').is_some_and(|i| i > 0)).collect() } else { vec![field.clone()] };
                for f in all { expand(d, &map, &f, &full(&f), *over)? }
                Ok(())
            }
            Does::Uri { field, to, original, remove, skip } => {
                let Some(s) = d.text(field, *skip)? else { return Ok(()) };
                let u = patterns::Uri::read(&s).ok_or_else(|| EsError::bad(format!("unable to parse URI [{s}]")))?;
                let out = Dict::of(Order::Hash);
                for (k, v) in u.parts() { out.put(V::text(k), v); }
                if *original { out.put(V::text("original"), V::text(&s)); }
                if *remove && field != to { d.remove(field)? }
                d.set(to, V::Map(Rc::new(out)))
            }
            Does::Grok { field, grok, skip, trace, only } => {
                let Some(s) = d.text(field, *skip)? else { return Ok(()) };
                let found = grok.find(&s)?.ok_or_else(|| EsError::bad(format!("Provided Grok expressions do not match field value: [{s}]")))?;
                if let Some(one) = only {
                    return match (trace, one) { (true, true) => d.set(patterns::TRACE, V::text("0")), (true, _) => { d.get(patterns::TRACE)?; Err(EsError::unsupported("[trace_match] with [validate_only] and more patterns after another [grok]")) } _ => Ok(()) }
                }
                for (k, v) in found { match k.strip_prefix(patterns::TRACE) { Some(n) if *trace => d.set(patterns::TRACE, V::text(&n[1..]))?, _ => d.set(&k, v)? } }
                Ok(())
            }
            Does::Dissect { field, dissect, skip } => {
                let Some(s) = d.text(field, *skip)? else { return Ok(()) };
                for (k, v) in dissect.find(&s).ok_or_else(|| dissect.mismatch(&s))? { d.set(&k, V::text(v))? }
                Ok(())
            }
            Does::Script(c) => {
                limits::spoiled();
                let done = Runner::new(&c.script()?, None).run(0.0, &[V::Map(d.ctx.clone())]).map(|_| ())
                    .and_then(|()| limits::fine(&V::Map(d.ctx.clone())).map_err(|t| EsError::bad(t.why)))
                    .map_err(|e| if LOOPED.starts_with(&e.reason) { d.looped.set(true); EsError::bad(LOOPED) } else { e });
                // (Elasticsearch finds out when all is done, or when it shows the record.)
                if limits::spoiled() { d.looped.set(true) }
                done
            }
            Does::Fail(message) => Err(EsError::new(500, "fail_processor_exception", message.of(d)?)),
            Does::Drop | Does::End | Does::Pipeline { .. } | Does::Foreach { .. } => unreachable!("[run] does these"),
        }
    }
}

/// Every field there is, also those inside others.
fn names(v: &V, above: &str, out: &mut Vec<String>) {
    let V::Map(m) = v else { return };
    for (k, v) in m.pairs() { let name = format!("{above}{k}"); out.push(name.clone()); names(&v, &format!("{name}."), out) }
}
fn list(d: &Document, field: &str, what: &str) -> Res<Vec<V>> {
    match d.get(field)? { V::Null => Err(EsError::bad(format!("field [{field}] is null, cannot {what}."))), V::List(l) if l.of.is_none() => Ok(l.all.borrow().clone()), v => Err(cast(field, &v, "java.util.List")) }
}
fn comparable(a: &V, b: &V) -> Res<()> {
    let cant = |x: &V, to: &str| EsError::new(500, "class_cast_exception", format!("class {0} cannot be cast to class {to} ({0} and {to} are in module java.base of loader 'bootstrap')", x.class()));
    if a.is_null() || b.is_null() { return painless::compare(a, b).map(|_| ()).map_err(failed) }
    if matches!(a, V::Map(_) | V::List(_) | V::Set(_)) { return Err(cant(a, "java.lang.Comparable")) }
    if a.class() != b.class() { return Err(cant(b, a.class())) }
    painless::compare(a, b).map(|_| ()).map_err(failed)
}
/// Java's `split`: what it leaves off at the end depends on how many parts are wanted.
pub fn split(p: &Pattern, s: &str, most: i32) -> Vec<String> {
    let (mut out, mut from) = (vec![], 0);
    p.each(s, |m| {
        let g = m.get(0).expect("it matched");
        if most > 0 && out.len() as i32 == most - 1 || g.end() == 0 { return }
        out.push(s[from..g.start()].to_string());
        from = g.end();
    });
    if out.is_empty() { return vec![s.into()] }
    out.push(s[from..].into());
    if most == 0 { while out.last().is_some_and(String::is_empty) { out.pop(); } }
    out
}
fn replaced(p: &Pattern, s: &str, by: &Replacement) -> String {
    let (mut out, mut from) = (String::new(), 0);
    p.each(s, |m| { let g = m.get(0).expect("it matched"); out.push_str(&s[from..g.start()]); by.write(m, &mut out); from = g.end() });
    out.push_str(&s[from..]);
    out
}
/// A field with dots in its name as objects inside each other.
fn expand(d: &Document, map: &Rc<Dict>, field: &str, path: &str, over: bool) -> Res<()> {
    let Some(v) = map.named(field) else { return Ok(()) };
    if d.has(path, false)? {
        map.take(&V::text(field)).map_err(failed)?;
        return if over { d.set(path, v) } else { d.append(path, &v, true, false) }
    }
    for (i, _) in path.match_indices('.') {
        let part = &path[..i];
        if !d.has(part, false)? { break }
        if !matches!(d.get(part)?, V::Map(_)) { return Err(EsError::bad(format!("cannot expand [{path}], because [{part}] is not an object field, but a value field"))) }
    }
    map.take(&V::text(field)).map_err(failed)?;
    d.set(path, v)
}
fn merged(into: &Rc<Dict>, from: &Rc<Dict>) -> Res<()> {
    for (k, v) in from.pairs() {
        if let (Some(V::Map(a)), V::Map(b)) = (into.get(&k), &v) { merged(&a, b)?; continue }
        into.write(k, v).map_err(failed)?;
    }
    Ok(())
}

/// Do something with each of a list, or of the values in an object.
fn each(d: &Document, field: &str, step: &super::Step, skip: bool, env: &Env) -> Result<(), Failure> {
    let put = |k: &str, v: V| d.ingest.put(V::text(k), v).unwrap_or(V::Null);
    let run = || -> Result<(), Failure> {
        let kept = step.run(d, env, &mut None).map_err(|f| if step.alone() { Failure::from(f.error) } else { f })?;
        if kept { Ok(()) } else { Err(EsError::new(500, "null_pointer_exception", "Cannot invoke \"org.elasticsearch.ingest.IngestDocument.getIngestMetadata()\" because \"ingestDocument\" is null").into()) }
    };
    match d.found(field, skip)? {
        V::Null if skip => Ok(()),
        V::Null => Err(EsError::bad(format!("field [{field}] is null, cannot loop over its elements.")).into()),
        V::List(l) => {
            let (all, mut new) = (l.all.borrow().clone(), vec![]);
            for v in all { let before = put("_value", v); let done = run(); let v = put("_value", before); done?; new.push(v) }
            Ok(d.set(field, List::new(new))?)
        }
        V::Map(m) => {
            let new = Dict::of(Order::Hash);
            for (k, v) in m.pairs() {
                let before = (put("_key", k), put("_value", v));
                let done = run();
                let k = put("_key", before.0);
                if done.is_err() { put("_value", before.1); return done }
                match &k {
                    V::Str(name) => if !name.trim().is_empty() { new.put(k, put("_value", before.1)); },
                    V::Null => {}
                    k => { let of = k.class(); put("_key", k.clone()); return Err(EsError::new(500, "class_cast_exception", format!("class {of} cannot be cast to class java.lang.String ({of} and java.lang.String are in module java.base of loader 'bootstrap')")).into()) }
                }
            }
            Ok(d.set(field, V::Map(Rc::new(new)))?)
        }
        v => Err(cast_each(field, &v).into()),
    }
}
fn cast_each(field: &str, v: &V) -> EsError { EsError::bad(format!("field [{field}] of type [{}] cannot be cast to a list or map", v.class())) }

impl Turns {
    fn turn(&self, s: &str) -> Res<V> {
        Ok(V::text(match self {
            Turns::Lower => s.to_lowercase(), Turns::Upper => s.to_uppercase(), Turns::Trim => s.trim_matches(|c| c <= ' ').into(),
            // (Without a tag in it, it's left as it is.)
            Turns::Html => if s.contains('<') && s.contains('>') { crate::analysis::stripped(s) } else { s.into() },
            Turns::Bytes => return bytes(s).map(V::Long),
            Turns::Url => decoded(s)?,
            Turns::Replace(p, by) => {
                // (One that's wrong only matters when it's used.)
                if !p.has(s) { return Ok(V::text(s)) }
                let by = Replacement::new(by, p).map_err(|e| if e.reason.starts_with("No group ") && !e.reason.contains('{') { EsError::new(500, "index_out_of_bounds_exception", e.reason) } else if e.reason.starts_with("Illegal group") { EsError::bad(if by.ends_with('$') { "Illegal group reference: group index is missing" } else { "Illegal group reference" }) } else { e })?;
                replaced(p, s, &by)
            }
        }))
    }
}
/// `1.5kb` in bytes.
pub fn bytes(s: &str) -> Res<i64> {
    let wrong = |why: &str| parse(format!("failed to parse setting [Ingest Field] with value [{s}] as a size in bytes{why}"));
    let of = |why: &str| caused(parse(format!("failed to parse setting [Ingest Field] with value [{s}]")), "number_format_exception", why);
    let low = s.to_lowercase();
    let t = low.trim();
    if t == "0" || t == "-1" { return Ok(t.parse().unwrap_or(0)) }
    let units = [("kb", 10), ("k", 10), ("mb", 20), ("m", 20), ("gb", 30), ("g", 30), ("tb", 40), ("t", 40), ("pb", 50), ("p", 50), ("b", 0)];
    let (n, by) = units.iter().find_map(|(u, by)| Some((t.strip_suffix(u)?.trim(), *by))).ok_or_else(|| wrong(": unit is missing or unrecognized"))?;
    let much = match n.parse::<i64>() {
        Ok(n) => n.checked_mul(1 << by).ok_or_else(|| EsError::bad(format!("Values greater than {} bytes are not supported: {n}{}", i64::MAX, &t[n.to_string().len()..])))?,
        Err(_) if by == 0 => return Err(of(&format!("For input string: \"{n}\""))),
        Err(_) => { let n = painless::java_double(n).map_err(|_| of(&format!("For input string: \"{n}\"")))?; (n * (1i64 << by) as f64) as i64 }
    };
    if much < 0 { return Err(wrong("").with(json!({"caused_by": {"type": "illegal_argument_exception", "reason": format!("Values less than -1 bytes are not supported: {t}")}}))) }
    Ok(much)
}
/// What a form in a browser sent, as it was typed.
pub fn decoded(s: &str) -> Res<String> {
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        match b[i] {
            b'+' => { out.push(b' '); i += 1 }
            b'%' => {
                if s[i..].chars().nth(2).is_none() { return Err(EsError::bad("URLDecoder: Incomplete trailing escape (%) pattern")) }
                let c = s[i + 1..].chars().take(2).find(|c| !c.is_ascii_hexdigit());
                if let Some(c) = c { return Err(EsError::bad(format!("URLDecoder: Illegal hex characters in escape (%) pattern - not a hexadecimal digit: \"{c}\" = {}", c as u32))) }
                out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap_or(b'?'));
                i += 3;
            }
            c => { out.push(c); i += 1 }
        }
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// What the text in a field says as JSON.
pub fn read(v: &V, twice: bool, strict: bool) -> Res<V> { super::reader::read(&v.to_string(), twice, strict) }

impl To {
    fn name(self) -> &'static str { match self { To::Int => "integer", To::Long => "long", To::Float => "float", To::Double => "double", To::Bool => "boolean", To::Text => "string", To::Ip => "ip", To::Auto => "auto" } }
    fn convert(self, v: &V) -> Res<V> {
        if v.is_null() && !matches!(self, To::Auto) { return Err(EsError::new(500, "null_pointer_exception", if matches!(self, To::Ip) { "Cannot invoke \"String.getBytes(java.nio.charset.Charset)\" because \"ipString\" is null" } else { "Cannot invoke \"Object.toString()\" because \"value\" is null" })) }
        let s = v.to_string();
        let cant = |t: painless::Thrown| caused(EsError::bad(format!("unable to convert [{s}] to {}", self.name())), "number_format_exception", &t.why);
        let hex = s.starts_with("0x") || s.starts_with("-0x");
        Ok(match self {
            To::Int => V::Int(if hex { painless::java_hex(&s, 32).map(|n| n as i32) } else { painless::java_int(&s) }.map_err(cant)?),
            To::Long => V::Long(if hex { painless::java_hex(&s, 64) } else { painless::java_long(&s) }.map_err(cant)?),
            To::Float => V::Float(painless::java_float(&s).map_err(cant)?),
            To::Double => V::Double(painless::java_double(&s).map_err(cant)?),
            To::Bool => match s.to_lowercase().as_str() { "true" => V::Bool(true), "false" => V::Bool(false), _ => return Err(EsError::bad(format!("[{s}] is not a boolean value, cannot convert to boolean"))) },
            To::Text => V::text(&s),
            To::Ip => { let V::Str(t) = v else { return Err(EsError::new(500, "class_cast_exception", format!("class {0} cannot be cast to class java.lang.String ({0} and java.lang.String are in module java.base of loader 'bootstrap')", v.class()))) }; if crate::ip::parse(t).is_err() { return Err(EsError::bad(format!("'{t}' is not an IP string literal."))) } v.clone() }
            To::Auto => {
                if !matches!(v, V::Str(_)) { return Ok(v.clone()) }
                if ["true", "false"].contains(&s.to_lowercase().as_str()) { return To::Bool.convert(v) }
                for kind in [To::Int, To::Long, To::Float] { if let Ok(v) = kind.convert(v) { return Ok(v) } }
                v.clone()
            }
        })
    }
}

/// A time zone, by its name.
fn place(name: &str) -> Res<std::sync::Arc<Zone>> {
    Zone::named(name).ok_or_else(|| {
        if name.chars().nth(1).is_none() || name.starts_with(['+', '-']) { return EsError::new(500, "date_time_exception", painless::no_offset(name)) }
        if !painless::region(name) || name.contains(|c: char| !c.is_ascii_alphanumeric() && !"/_+-:.~".contains(c)) { return EsError::new(500, "date_time_exception", format!("Invalid ID for region-based ZoneId, invalid format: {name}")) }
        EsError::new(500, "zone_rules_exception", format!("Unknown time-zone ID: {name}"))
    })
}
impl When {
    /// The moment that's in a text, for dates in this time zone.
    fn read(&self, s: &str, zone: Option<&Zone>) -> Res<(i64, u32)> {
        let number = |t: painless::Thrown| failed(t);
        let cant = |f: &str| EsError::new(400, "stackless_date_time_exception", format!("failed to parse date field [{s}] with format [{f}]"));
        let there = |m: dates::Moment| (if m.zoned { m.ms } else { zone.map_or(m.ms, |z| z.utc(m.ms)) }, m.nanos);
        match self {
            When::Iso => dates::parse(s, &dates::default_formats()[..1]).map(there).ok_or_else(|| cant("iso8601")),
            When::Unix => Ok(((painless::java_double(s).map_err(number)? * 1000.0) as i64, 0)),
            When::UnixMs => Ok((painless::java_long(s).map_err(number)?, 0)),
            When::Tai => {
                let s = s.strip_prefix('@').unwrap_or(s);
                let part = |from: usize, to: usize| s.get(from..to).ok_or_else(|| EsError::new(500, "string_index_out_of_bounds_exception", format!("Range [{from}, {to}) out of bounds for length {}", s.len()))).and_then(|p| i64::from_str_radix(p, 16).map_err(|_| EsError::new(400, "number_format_exception", format!("For input string: \"{p}\" under radix 16"))));
                Ok((part(1, 16)? * 1000 - 10_000 + part(16, 24)? / 1_000_000, 0))
            }
            When::Format(name, formats) => {
                let formats = formats.as_ref().map_err(|e| EsError::bad(e.clone()))?;
                let year = i64::from(chrono::Datelike::year(&chrono::Utc::now()));
                // (That one is always in UTC.)
                let m = dates::parse_this_year(s, formats, year).ok_or_else(|| cant(name))?;
                Ok(if name == "basic_date" { (m.ms, m.nanos) } else { there(m) })
            }
        }
    }
}
