//! Field mappings: which fields an index has, of what types, and where Tantivy keeps them.
//!
//! A Tantivy schema can't change after the index is created, but Elasticsearch adds fields as they appear. So each
//! index gets a pool of spare, numbered fields ("slots") of eight kinds, and the mapping says which slot holds which
//! field. When the slots run out, the index is rebuilt with twice as many (see `Index::grow`).
use crate::analysis::{Analyzers, Lengths};
use crate::dates::{self, Format};
use crate::error::{EsError, Res};
use crate::ranges::Span;
use crate::search::SourceFilter;
use crate::runtime::{self, Made};
use crate::vectors::{self, Space};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, LazyLock};
use tantivy::schema::*;

pub const ID: &str = "_id";
pub const SOURCE: &str = "_source";
pub const VERSION: &str = "_version";
pub const SEQ: &str = "_seq_no";
pub const ROUTING: &str = "_routing";
/// Names of the fields each record has a value for that isn't in the index, such as text in a number.
pub const IGNORED: &str = "_ignored";
/// Names of the fields each record has a value for, so `exists` works on every type.
pub const FIELDS: &str = "_field_names";
pub const INDEX: &str = "_index";
/// Names that Elasticsearch keeps for itself.
pub const METADATA: [&str; 11] = [ID, SOURCE, VERSION, SEQ, ROUTING, IGNORED, FIELDS, INDEX, "_doc_count", "_tier", "_nested_path"];
/// What `meta.json` and the schema look like. Indexes with an earlier number are rebuilt when they're opened.
pub const FORMAT: u64 = 4;
/// The same limit as Elasticsearch, against records that use data as field names.
const MAX_KEYWORD_BYTES: usize = 32_766;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Kind { Text, Keyword, Int, Float, Completion, Shape, Vector, Features }
impl Kind {
    const ALL: [Kind; 8] = [Kind::Text, Kind::Keyword, Kind::Int, Kind::Float, Kind::Completion, Kind::Shape, Kind::Vector, Kind::Features];
    fn prefix(self) -> char {
        match self { Kind::Text => 't', Kind::Keyword => 'k', Kind::Int => 'i', Kind::Float => 'f', Kind::Completion => 'c', Kind::Shape => 'g', Kind::Vector => 'v', Kind::Features => 's' }
    }
}
/// Slots with the lengths of texts that can have several words in one place. After 't' in the alphabet, as each record's
/// slots are written in that order and these need the text to have been read.
const LENGTHS: char = 'w';
/// Kinds that few indexes have, so there are no spare ones.
const RARE: [char; 4] = [LENGTHS, 'g', 'v', 's'];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Precision { Double, Single, Half, Scaled(f64) }
#[derive(Clone, Debug, PartialEq)]
pub enum Type {
    /// `plain` is a `match_only_text`: the same here, but every match scores 1.
    Text { analyzer: String, search_analyzer: String, gap: usize, plain: bool },
    /// `wildcard` is the type with that name: the same here, but matches always score 1.
    Keyword { ignore_above: usize, normalizer: Option<String>, wildcard: bool },
    Int { name: &'static str, min: i64, max: i64 },
    /// `unsigned_long`, kept as a whole number with the same order: see `unsigned`.
    Unsigned,
    Float(Precision),
    Bool,
    /// Kept as a word: see ip.rs.
    Ip,
    Date(Vec<Format>),
    /// Nanoseconds since 1970.
    DateNanos(Vec<Format>),
    /// An object whose values are all keywords. One slot has the values, another one `key\0value`.
    Flattened { ignore_above: usize, depth: usize },
    Binary,
    /// For suggestions while typing: see complete.rs. `spaces` is whether they count, and `gaps` whether a dropped word
    /// leaves one.
    Completion { analyzer: String, search_analyzer: String, spaces: bool, gaps: bool, longest: usize },
    /// A `geo_point`, as the square of the map that it's in: see geo.rs. `height` is whether a third number is allowed.
    Point { height: bool },
    /// `integer_range` and the like. One slot has the lowest value, and another one the highest.
    Range(Span),
    /// A `geo_shape`. One slot has it as bytes, and two more the corners of the box around it. `clockwise` is how the
    /// outsides of polygons are written.
    Shape { clockwise: bool, height: bool, close: bool },
    /// A `dense_vector`: see vectors.rs.
    Vector(Space),
    /// A `rank_feature`. `up` is whether more is better.
    Feature { up: bool },
    /// Words with a weight each: a `sparse_vector`, or else `rank_features`. See features.rs.
    Features { sparse: bool, up: bool },
}

/// An `unsigned_long` as a whole number, and back.
pub fn unsigned(v: u64) -> i64 { (v ^ (1 << 63)) as i64 }
pub fn signed(v: i64) -> u64 { v as u64 ^ (1 << 63) }

#[derive(Clone, Debug)]
pub struct FieldDef {
    pub path: String,
    pub ty: Type,
    /// `None` when it isn't stored in any form that can be searched: the value is only returned with the record.
    pub slot: Option<String>,
    /// For a text that can have several words in one place, the slot with its length.
    pub lengths: Option<String>,
    /// For a text with [fielddata], the slot with its different words.
    words: Option<String>,
    /// For a `token_count`, the analyzer whose words it counts, and whether those that it drops count too.
    counts: Option<(String, bool)>,
    /// For a `flattened` field, the slot with `key\0value`. For one key of it, which key.
    keyed: Option<String>,
    /// The slot with the other end of a range, or those with the corners of a shape.
    pub sides: Vec<String>,
    pub key: Option<String>,
    /// The `nested` object the field is in.
    pub nested: Option<String>,
    /// Without an index, Elasticsearch looks through the values, and every match scores 1.
    pub indexed: bool,
    pub doc_values: bool,
    pub null_value: Option<Value>,
    pub copy_to: Vec<String>,
    pub ignore_malformed: bool,
    coerce: bool,
    pub stored: bool,
    /// For a multi-field, the field that has its values in the record.
    pub parent: Option<String>,
    /// For a runtime field, how its values are made. It has no slot.
    pub made: Option<Arc<Made>>,
    /// For a mapped field with a script, how that fills it in when a record is saved.
    pub filled: Option<Arc<Made>>,
}
/// Slots that aren't fields of their own: which nested object each value came from, how many objects there are, and
/// the keys of a `flattened` field.
fn objects_of(path: &str) -> String { format!("_object:{path}") }
fn count_of(nested: &str) -> String { format!("_objects:{nested}") }
/// For a nested field inside another one: the number of the object that each of its objects is in.
fn around_of(nested: &str) -> String { format!("_around:{nested}") }
fn keys_of(path: &str) -> String { format!("_keys:{path}") }
fn lengths_of(path: &str) -> String { format!("_lengths:{path}") }
fn words_of(path: &str) -> String { format!("_words:{path}") }
fn side_of(path: &str, n: usize) -> String { format!("_side{n}:{path}") }
/// Stored with the names of a record's fields when it has this text field, but with no words in it, such as "".
pub fn wordless(path: &str) -> String { format!("_wordless:{path}") }
const OURS: [&str; 9] = ["_around:", "_words:", "_object:", "_objects:", "_keys:", "_lengths:", "_wordless:", "_side0:", "_side1:"];

impl FieldDef {
    fn new(path: &str, ty: Type) -> Self {
        FieldDef { path: path.into(), ty, slot: None, lengths: None, words: None, counts: None, keyed: None, sides: vec![], key: None, nested: None, indexed: true, doc_values: true, null_value: None, copy_to: vec![], ignore_malformed: false, coerce: true, stored: false, parent: None, made: None, filled: None }
    }
    /// A runtime field.
    pub fn made(path: &str, ty: Type, made: Made) -> Self { FieldDef { made: Some(made.into()), indexed: false, ..Self::new(path, ty) } }
    /// A field that isn't mapped, with the type that a request gives it.
    pub fn unmapped(path: &str, ty: Type) -> Self { Self::new(path, ty) }
    pub fn kind(&self) -> Kind {
        match self.ty { Type::Text { .. } => Kind::Text, Type::Keyword { .. } | Type::Flattened { .. } | Type::Binary | Type::Ip | Type::Range(Span::Ip) => Kind::Keyword, Type::Completion { .. } => Kind::Completion, Type::Shape { .. } => Kind::Shape, Type::Vector(_) => Kind::Vector, Type::Features { .. } => Kind::Features, Type::Float(_) | Type::Feature { .. } => Kind::Float, _ => Kind::Int }
    }
    pub fn type_name(&self) -> &'static str {
        if self.key.is_some() { return "flattened" }
        match &self.ty {
            Type::Text { plain: true, .. } => "match_only_text", Type::Text { .. } => "text", Type::Keyword { wildcard: true, .. } => "wildcard", Type::Keyword { .. } => "keyword", Type::Int { name, .. } => name, Type::Unsigned => "unsigned_long",
            Type::Float(Precision::Double) => "double", Type::Float(Precision::Single) => "float", Type::Float(Precision::Half) => "half_float", Type::Float(Precision::Scaled(_)) => "scaled_float",
            Type::Bool => "boolean", Type::Ip => "ip", Type::Date(_) => "date", Type::DateNanos(_) => "date_nanos", Type::Flattened { .. } => "flattened", Type::Binary => "binary", Type::Completion { .. } => "completion", Type::Point { .. } => "geo_point", Type::Range(s) => s.name(), Type::Shape { .. } => "geo_shape",
            Type::Vector(_) => "dense_vector", Type::Feature { .. } => "rank_feature", Type::Features { sparse: true, .. } => "sparse_vector", Type::Features { .. } => "rank_features",
        }
    }
    /// The formats of a date field, and whether it holds nanoseconds.
    pub fn date(&self) -> Option<(&[Format], bool)> { match &self.ty { Type::Date(f) => Some((f, false)), Type::DateNanos(f) => Some((f, true)), _ => None } }
    pub fn slot(&self) -> Res<&str> {
        self.kept()?;
        self.slot.as_deref().ok_or_else(|| EsError::new(400, "query_shard_exception", match self.ty {
            Type::Binary => "failed to create query: Binary fields do not support searching".into(),
            Type::Text { .. } | Type::Range(_) => format!("failed to create query: Cannot search on field [{}] since it is not indexed.", self.path),
            _ => format!("failed to create query: Cannot search on field [{}] since it is not indexed nor has doc values.", self.path),
        }))
    }
    /// Whether its values are in the index. Those of a runtime field aren't, and not everything can do without.
    fn kept(&self) -> Res<()> { if self.made.is_some() { Err(EsError::unsupported(format!("this for the runtime field [{}]; map it as a field of type [{}]", self.path, self.type_name())).alone()) } else { Ok(()) } }
    /// The slot, for uses that read values back: sorting and aggregations.
    pub fn column(&self) -> Res<&str> {
        if let Some(n) = &self.nested { return Err(EsError::unsupported(format!("sorting or aggregating on [{}], inside the nested field [{n}]", self.path))) }
        self.values()
    }
    pub fn values(&self) -> Res<&str> {
        self.kept()?;
        if self.kind() == Kind::Completion { return Err(EsError::bad(format!("Fielddata is not supported on field [{}] of type [completion]", self.path)).alone()) }
        if let Type::Vector(_) = self.ty { return Err(EsError::bad("String representation of doc values for vector fields is not supported").alone()) }
        if matches!(self.ty, Type::Feature { .. } | Type::Features { .. }) { return Err(EsError::bad(format!("[{}] fields do not support sorting, scripting or aggregating", self.type_name())).alone()) }
        if let Type::Text { plain: true, .. } = self.ty { return Err(EsError::bad("match_only_text fields do not support sorting and aggregations").alone()) }
        if self.ty == Type::Binary && self.doc_values { return Err(EsError::unsupported(format!("sorting, aggregating or scripts on [{}] of type [binary]", self.path)).alone()) }
        if self.kind() == Kind::Text {
            return Err(EsError::bad(format!("Fielddata is disabled on [{}] in [_all]. Text fields are not optimised for operations that require per-document field data like aggregations and sorting, so these operations are disabled by default. Please use a keyword field instead.", self.path)).alone());
        }
        self.slot.as_deref().filter(|_| self.doc_values).ok_or_else(|| EsError::bad(format!("Can't load fielddata on [{}] because fielddata is unsupported on fields of type [{}]. Use doc values instead.", self.path, self.type_name())).alone())
    }
    /// The same field without the limits on what records may hold: a query can ask for anything.
    pub fn asked(&self) -> FieldDef {
        let mut f = self.clone();
        (f.coerce, f.counts) = (true, None);
        match &mut f.ty { Type::Keyword { ignore_above, .. } | Type::Flattened { ignore_above, .. } => *ignore_above = usize::MAX, Type::Int { min, max, .. } => (*min, *max) = (i64::MIN, i64::MAX), _ => {} }
        f
    }
    /// The same field with another type.
    pub fn with(&self, ty: Type) -> FieldDef { FieldDef { ty, ignore_malformed: false, ..self.clone() } }
    /// The slot with the different words of a text.
    pub fn words_slot(&self) -> Option<&str> { self.words.as_deref() }
    pub fn analyzer(&self) -> &str { if let Type::Text { analyzer, .. } = &self.ty { analyzer } else { "keyword" } }
    /// Whether matches score 1 however rare they are.
    pub fn unranked(&self) -> bool { !self.indexed || matches!(self.ty, Type::Keyword { wildcard: true, .. } | Type::Ip | Type::Text { plain: true, .. }) }
    /// Whether it has text of which only is known which words are in it.
    pub fn is_plain(&self) -> bool { matches!(self.ty, Type::Text { plain: true, .. }) }
    /// What stands for a value in a record: itself, or the [null_value] when it's null or, for a number, empty text.
    pub fn or_null<'a>(&'a self, v: &'a Value) -> Option<&'a Value> { if v.is_null() || v == "" && self.coerce && self.counts.is_none() && matches!(self.ty, Type::Int { .. } | Type::Unsigned | Type::Float(_)) { self.null_value.as_ref() } else { Some(v) } }
    /// Whether it has places, ranges or shapes, which only a few kinds of queries and aggregations can do something with.
    pub fn is_special(&self) -> bool { matches!(self.ty, Type::Point { .. } | Type::Range(_) | Type::Shape { .. }) || self.is_weighed() }
    /// Whether it has vectors or weights.
    pub fn is_weighed(&self) -> bool { matches!(self.ty, Type::Vector(_) | Type::Feature { .. } | Type::Features { .. }) }
    pub fn space(&self) -> Option<Space> { if let Type::Vector(s) = self.ty { Some(s) } else { None } }
    /// Whether it's one of those that are left out of the record when it's shown.
    pub fn is_vector(&self) -> bool { matches!(self.ty, Type::Vector(_) | Type::Features { sparse: true, .. }) }
    /// Whether its values are text, rather than something else that's kept as text.
    pub fn has_words(&self) -> bool { matches!(self.ty, Type::Text { .. } | Type::Keyword { .. } | Type::Flattened { .. }) }
    /// How a keyword is kept: with its key when it's from a `flattened` field.
    pub fn word(&self, s: &str) -> String { match &self.key { Some(k) => format!("{k}\0{s}"), None => s.into() } }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Dynamic { True, False, Strict, Runtime }

#[derive(Clone)]
pub struct Mapping {
    /// The mapping as Elasticsearch would return it.
    pub json: Value,
    /// By their full names, such as "refresh_interval" and "mapping.coerce", but [analysis] as an object.
    pub settings: Value,
    fields: BTreeMap<String, Arc<FieldDef>>,
    /// The runtime fields. They come before others with the same name.
    made: BTreeMap<String, Arc<FieldDef>>,
    /// The index's own mapping, when this is the one of a request with runtime fields of its own.
    plain: Option<Arc<Mapping>>,
    pub aliases: BTreeMap<String, String>,
    pub templates: Arc<Vec<Template>>,
    slots: BTreeMap<String, String>,
    pool: BTreeMap<char, usize>,
    pub analyzers: Analyzers,
    /// What records keep of what was sent, if that isn't all of it.
    keeps: Option<Arc<SourceFilter>>,
}

/// A `dynamic_templates` entry: how to map new fields that look like this.
pub struct Template { types: Vec<String>, not_types: Vec<String>, names: [Option<Names>; 4], mapping: Value, /** Whether it makes runtime fields. */ pub runtime: bool }
enum Names { Globs(Vec<String>), Pattern(regex::Regex) }
impl Names { fn has(&self, s: &str) -> bool { match self { Names::Globs(g) => g.iter().any(|g| crate::search::glob(g, s)), Names::Pattern(r) => r.is_match(s) } } }

fn strings(v: &Value, what: &str) -> Res<Vec<String>> {
    match v { Value::String(s) => Ok(vec![s.clone()]), Value::Array(a) => a.iter().map(|s| s.as_str().map(str::to_string).ok_or_else(|| EsError::mapping(format!("[{what}] must be text")))).collect(), _ => Err(EsError::mapping(format!("[{what}] must be text or a list of texts"))) }
}
fn flag(v: &Value, what: &str) -> Res<bool> {
    match v { Value::Bool(b) => Ok(*b), Value::String(s) if s == "true" || s == "false" => Ok(s == "true"), _ => Err(EsError::mapping(format!("Failed to parse value [{v}] of [{what}] as only [true] or [false] are allowed."))) }
}

impl Template {
    const TYPES: [&str; 8] = ["*", "object", "string", "long", "double", "boolean", "date", "binary"];
    fn parse(v: &Value) -> Res<Self> {
        let Some((name, body)) = v.as_object().filter(|o| o.len() == 1).and_then(|o| o.iter().next()) else { return Err(EsError::mapping("A dynamic template must be defined with a name")) };
        let bad = |why: String| EsError::mapping(format!("Failed to parse mapping: dynamic template [{name}] {why}"));
        let o = body.as_object().ok_or_else(|| bad("must be an object".into()))?;
        if let Some(k) = o.keys().find(|k| !["match", "unmatch", "path_match", "path_unmatch", "match_mapping_type", "unmatch_mapping_type", "match_pattern", "mapping", "runtime"].contains(&k.as_str())) { return Err(EsError::mapping(format!("Speir doesn't support [{k}] in dynamic template [{name}]"))) }
        let list = |k: &str| o.get(k).map(|v| strings(v, k)).transpose();
        let regex = match o.get("match_pattern").map(|p| p.as_str().unwrap_or_default()) { None | Some("simple") => false, Some("regex") => true, Some(p) => return Err(bad(format!("has an unknown [match_pattern] [{p}]"))) };
        let names = |k: &str| -> Res<Option<Names>> {
            let Some(l) = list(k)? else { return Ok(None) };
            if !regex { return Ok(Some(Names::Globs(l))) }
            Ok(Some(Names::Pattern(regex::Regex::new(&format!("^(?:{})$", l.join("|"))).map_err(|e| bad(format!("has a bad pattern: {e}")))?)))
        };
        let types = |k: &str| -> Res<Vec<String>> { let l = list(k)?.unwrap_or_default(); match l.iter().find(|t| !Self::TYPES.contains(&t.as_str())) { Some(t) => Err(bad(format!("has an unknown type [{t}] in [{k}]"))), None => Ok(l) } };
        let runtime = o.contains_key("runtime");
        if runtime && o.contains_key("mapping") { return Err(bad("must define either a [mapping] or [runtime], not both".into())) }
        let mapping = o.get(if runtime { "runtime" } else { "mapping" }).filter(|m| m.is_object()).cloned().ok_or_else(|| bad("must have a [mapping]".into()))?;
        Ok(Template { types: types("match_mapping_type")?, not_types: types("unmatch_mapping_type")?, names: [names("match")?, names("unmatch")?, names("path_match")?, names("path_unmatch")?], mapping, runtime })
    }
    /// The type of a runtime field for what would have been mapped as this.
    fn made(ty: &str) -> &str { match ty { "text" => "keyword", "float" => "double", t => t } }
    fn matches(&self, path: &str, name: &str, kind: &str) -> bool {
        let [yes, no, path_yes, path_no] = &self.names;
        // One without any condition is only for templates that are asked for by name.
        if yes.is_none() && path_yes.is_none() && self.types.is_empty() || self.runtime && ["object", "binary"].contains(&kind) { return false }
        yes.as_ref().is_none_or(|n| n.has(name)) && !no.as_ref().is_some_and(|n| n.has(name)) && path_yes.as_ref().is_none_or(|n| n.has(path)) && !path_no.as_ref().is_some_and(|n| n.has(path))
            && (self.types.is_empty() || self.types.iter().any(|t| t == "*" || t == kind)) && !self.not_types.iter().any(|t| t == "*" || t == kind)
    }
    /// The mapping for a new field. `default` is the type it would have had.
    fn fill(&self, name: &str, default: &str) -> Value {
        let default = if self.runtime { Self::made(default) } else { default };
        fn walk(v: &Value, name: &str, ty: &str) -> Value {
            let text = |s: &str| s.replace("{name}", name).replace("{dynamic_type}", ty).replace("{dynamicType}", ty);
            match v { Value::String(s) => json!(text(s)), Value::Array(a) => a.iter().map(|v| walk(v, name, ty)).collect(), Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (text(k), walk(v, name, ty))).collect()), v => v.clone() }
        }
        let mut m = walk(&self.mapping, name, default);
        if m.get("type").is_none() && m.get("properties").is_none() { m["type"] = json!(default) }
        m
    }
}

const INTS: [(&str, i64, i64); 4] = [("long", i64::MIN, i64::MAX), ("integer", i32::MIN as i64, i32::MAX as i64), ("short", i16::MIN as i64, i16::MAX as i64), ("byte", i8::MIN as i64, i8::MAX as i64)];
const FLOATS: [&str; 4] = ["double", "float", "half_float", "scaled_float"];
fn is_number(ty: &str) -> bool { ty == "unsigned_long" || INTS.iter().any(|i| i.0 == ty) || FLOATS.contains(&ty) }

/// One parameter of a field, checked and in the form Elasticsearch shows it. `None` when it's what goes without saying.
fn param(path: &str, ty: &str, key: &str, v: &Value) -> Res<Option<Value>> {
    let plain = !["flattened", "alias", "completion", "geo_shape"].contains(&ty);
    let range = Span::named(ty).is_some();
    let weights = ["sparse_vector", "rank_feature", "rank_features"].contains(&ty);
    let unless = |default: bool| flag(v, key).map(|b| (b != default).then_some(json!(b)));
    let count = |default: Option<u64>| v.as_u64().or_else(|| v.as_str()?.parse().ok()).ok_or_else(|| EsError::mapping(format!("Failed to parse [{key}] on field [{path}]: it must be a whole number that isn't negative, got [{v}]"))).map(|n| (Some(n) != default).then_some(json!(n)));
    let one_of = |allowed: &[&str], default: &str| match v.as_str() { Some(s) if allowed.contains(&s) => Ok((s != default).then_some(v.clone())), _ => Err(EsError::mapping(format!("Speir doesn't support [{key}: {v}] on [{ty}] field [{path}]"))) };
    let only = |allowed: bool| if flag(v, key)? == allowed { Ok(None) } else { Err(EsError::mapping(format!("Speir doesn't support [{key}: {}] on [{ty}] field [{path}]", !allowed))) };
    match (key, ty) {
        ("type", _) => Ok(Some(v.clone())),
        ("script", _) if runtime::FILLED.contains(&ty) => runtime::script_of(path, v),
        ("on_script_error", _) if runtime::FILLED.contains(&ty) => match v.as_str() { Some("fail") => Ok(None), Some("continue") => Ok(Some(v.clone())), _ => Err(EsError::mapping(format!("Failed to parse mapping: Unknown value [{}] for field [on_script_error] - accepted values are [fail, continue]", plain_text(v).unwrap_or_else(|| v.to_string())))) },
        ("meta", _) if v.is_object() => Ok((v != &json!({})).then_some(v.clone())),
        ("fields", _) if plain && !range && ty != "binary" && v.is_object() => Ok(v.as_object().filter(|o| !o.is_empty()).map(|_| v.clone())),
        ("copy_to", _) if plain && !range => Ok(Some(json!(strings(v, key)?)).filter(|l| l != &json!([]))),
        ("path", "alias") if v.is_string() => Ok(Some(v.clone())),
        ("analyzer" | "search_analyzer", "completion") if v.is_string() => Ok(Some(v.clone())),
        ("preserve_separators" | "preserve_position_increments", "completion") => flag(v, key).map(|b| Some(json!(b))),
        ("max_input_length" | "max_input_len", "completion") => { let n = count(None)?; if n == Some(json!(0)) { return Err(EsError::mapping("[max_input_length] must be > 0 but was [0]")) } Ok(n) }
        (_, "completion") => Err(EsError::mapping(format!("Speir doesn't support parameter [{key}] on [completion] field [{path}]"))),
        ("positive_score_impact", "rank_feature" | "rank_features") => unless(true),
        ("null_value", "rank_feature") => if v.is_null() { Ok(None) } else { crate::features::weight(v, path, "_feature").map(|w| Some(crate::fields::single(w))).map_err(|why| EsError::mapping(format!("Failed to parse mapping: [null_value] must be a positive normal float for field of type [rank_feature]: {why}"))) },
        ("store", "sparse_vector") => flag(v, key).map(|_| None),
        ("index_options", "sparse_vector") => if v.is_null() { Ok(None) } else { crate::features::Pruning::shown(v).map_err(|why| EsError::mapping(format!("Failed to parse mapping: {why}"))) },
        _ if weights => Err(EsError::mapping(format!("unknown parameter [{key}] on mapper [{path}] of type [{ty}]"))),
        (_, "match_only_text") => Err(EsError::mapping(format!("Speir doesn't support parameter [{key}] on [{ty}] field [{path}]"))),
        ("analyzer", "token_count") if v.is_string() => Ok(Some(v.clone())),
        ("enable_position_increments", "token_count") => unless(true),
        ("null_value", "token_count") => Err(EsError::mapping(format!("Speir doesn't support parameter [{key}] on [{ty}] field [{path}]"))),
        ("index", _) if !["binary", "wildcard", "alias"].contains(&ty) => unless(true),
        ("doc_values", "binary") => unless(false),
        ("doc_values", _) if !["text", "wildcard", "alias"].contains(&ty) => unless(true),
        ("store", _) if !["wildcard", "alias", "flattened"].contains(&ty) => unless(false),
        ("null_value", "geo_point") => {
            if v.is_null() { return Ok(None) }
            let p = crate::geo::point(v, true).map_err(|e| EsError::mapping(format!("Failed to parse mapping: {}", e.reason)))?;
            if !p.valid() { return Err(EsError::mapping(format!("Failed to parse mapping: {}", p.off_the_map("")))) }
            Ok(Some(json!({"lat": p.lat, "lon": p.lon})))
        }
        ("orientation", "geo_shape") => crate::shapes::left(v).map(|l| Some(json!(if l { "LEFT" } else { "RIGHT" }))).map_err(|e| EsError::mapping(format!("Failed to parse mapping: {}", e.reason))),
        ("strategy" | "tree" | "precision" | "tree_levels" | "distance_error_pct" | "points_only", "geo_shape") => Err(EsError::mapping(format!("Failed to parse mapping: using deprecated parameters [{key}] in mapper [{path}] of type [geo_shape] is no longer allowed"))),
        ("ignore_z_value", "geo_point" | "geo_shape") | ("ignore_malformed" | "coerce", "geo_shape") | ("ignore_malformed", "geo_point") => flag(v, key).map(|b| Some(json!(b))),
        ("coerce", _) if range => flag(v, key).map(|b| Some(json!(b))),
        ("null_value", _) if !["text", "binary", "alias", "geo_shape"].contains(&ty) && !range => Ok((!v.is_null()).then_some(v.clone())),
        ("ignore_malformed", "boolean" | "date" | "date_nanos" | "ip") => flag(v, key).map(|b| Some(json!(b))),
        ("ignore_malformed" | "coerce", _) if is_number(ty) => flag(v, key).map(|b| Some(json!(b))),
        ("eager_global_ordinals", "text" | "keyword" | "flattened") => unless(false),
        ("similarity", "text" | "keyword" | "flattened") => one_of(&["BM25"], ""),
        ("norms", "text") => only(true),
        ("norms", "keyword") => only(false),
        ("index_options", "text") => one_of(&["positions", "offsets"], "positions"),
        ("index_options", "keyword" | "flattened") => one_of(&["docs"], "docs"),
        ("split_queries_on_whitespace", "keyword" | "flattened") => only(false),
        ("ignore_above", "keyword" | "wildcard" | "flattened") => count(Some(i32::MAX as u64)),
        ("depth_limit", "flattened") => count(Some(20)),
        ("normalizer", "keyword") if v.is_string() => Ok(Some(v.clone())),
        ("analyzer" | "search_analyzer", "text") if v.is_string() => Ok(Some(v.clone())),
        ("search_quote_analyzer", "text") if v.is_string() => Ok(Some(v.clone())),
        ("position_increment_gap", "text") => count(Some(100)),
        ("term_vector", "text") => one_of(&["no", "yes", "with_positions", "with_offsets", "with_positions_offsets", "with_positions_payloads", "with_positions_offsets_payloads"], "no"),
        ("fielddata", "text") => unless(false),
        ("format", "date" | "date_nanos" | "date_range") if v.is_string() => Ok((v != "strict_date_optional_time||epoch_millis").then_some(v.clone())),
        ("locale", "date" | "date_nanos" | "date_range") => one_of(&["", "ROOT", "en", "en_US"], "ROOT"),
        ("scaling_factor", "scaled_float") => v.as_f64().or_else(|| v.as_str()?.parse().ok()).filter(|f| *f > 0.0 && f.is_finite()).map(|f| Some(json!(f))).ok_or_else(|| EsError::mapping("[scaling_factor] must be a positive number, got [".to_string() + &v.to_string() + "]")),
        _ => Err(EsError::mapping(format!("Speir doesn't support parameter [{key}] on [{ty}] field [{path}]"))),
    }
}

/// Parameters of a field that a later mapping may change.
const CHANGEABLE: [&str; 11] = ["fielddata", "max_input_length", "ignore_above", "copy_to", "ignore_malformed", "coerce", "search_analyzer", "eager_global_ordinals", "meta", "fields", "path"];
fn can_become(key: &str, old: &Value, new: &Value) -> bool {
    CHANGEABLE.contains(&key) || match (old["type"].as_str(), key) { (Some("sparse_vector"), "index_options") => true, (Some("dense_vector"), "index_options") => vectors::may_become(&old[key], &new[key]), (Some("dense_vector"), "dims") => old.get(key).is_none(), _ => false }
}
const TYPES: &str = "text, match_only_text, token_count, keyword, wildcard, flattened, long, integer, short, byte, unsigned_long, double, float, half_float, scaled_float, boolean, date, date_nanos, ip, integer_range, long_range, float_range, double_range, date_range, ip_range, geo_point, geo_shape, dense_vector, sparse_vector, rank_feature, rank_features, binary, completion, alias, object and nested";

/// A field's definition, in the form Elasticsearch shows it.
fn canonical_field(path: &str, def: &Map<String, Value>, sub: bool) -> Res<Value> {
    let ty = def.get("type").and_then(Value::as_str).ok_or_else(|| EsError::mapping(format!("The mapper type declared on field [{path}] is missing: No type specified for field [{path}]")))?;
    if !is_number(ty) && !["text", "match_only_text", "token_count", "keyword", "wildcard", "flattened", "boolean", "date", "date_nanos", "ip", "binary", "completion", "alias", "geo_point", "geo_shape", "dense_vector", "sparse_vector", "rank_feature", "rank_features"].contains(&ty) && Span::named(ty).is_none() { return Err(EsError::mapping(format!("Speir doesn't support field type [{ty}], used by [{path}]; it has {TYPES}"))) }
    let mut out = Map::new();
    for (k, v) in def {
        if sub && k == "copy_to" { return Err(EsError::mapping(format!("[copy_to] may not be used to copy from a multi-field: [{path}]"))) }
        if sub && k == "fields" { return Err(EsError::mapping(format!("[fields] can't be nested in [{path}]"))) }
        if ty == "dense_vector" && !["meta", "copy_to", "fields"].contains(&k.as_str()) { continue }
        // How long it is makes no difference to one that can't be searched.
        if ty == "keyword" && k == "norms" && flag(v, k)? && def.get("index").is_some_and(|i| i == false) { out.insert(k.clone(), json!(true)); continue }
        if let Some(mut v) = param(path, ty, k, v)? {
            if k == "fields" { for (name, def) in v.as_object_mut().unwrap() {
                if name.is_empty() || name.contains('.') { return Err(EsError::mapping(format!("Field name [{name}] which is a multi field of [{path}] cannot contain '.'"))) }
                if ["flattened", "alias", "nested", "object", "geo_shape"].iter().any(|t| def["type"] == *t) { return Err(EsError::mapping(format!("Type [{}] cannot be used in multi field", def["type"].as_str().unwrap()))) }
                if ["dense_vector", "sparse_vector", "rank_features"].iter().any(|t| def["type"] == *t) { return Err(EsError::mapping(format!("Failed to parse mapping: Field [{name}] of type [{}] can't be used in multifields", def["type"].as_str().unwrap()))) }
                *def = canonical_field(&format!("{path}.{name}"), def.as_object().ok_or_else(|| EsError::mapping(format!("expected an object for [{path}.{name}]")))?, true)?;
            } }
            out.insert(k.clone(), v);
        }
    }
    if let Some(quote) = out.remove("search_quote_analyzer") && out.get("search_analyzer").or(out.get("analyzer")) != Some(&quote) {
        return Err(EsError::mapping(format!("Speir doesn't support a [search_quote_analyzer] that differs from the search analyzer, on [{path}]")));
    }
    if ty == "dense_vector" { return vectors::definition(path, def, out) }
    if out.contains_key("script") {
        let bad = |why: &str| Err(EsError::mapping(format!("Failed to parse mapping: {why}")));
        if sub { return Err(EsError::mapping(format!("Speir doesn't support [script] on the multi-field [{path}]"))) }
        if out.contains_key("copy_to") { return bad("Cannot define copy_to parameter on a field with a script") }
        if out.contains_key("fields") { return bad("Cannot define multifields on a field with a script") }
        if out.get("index") == Some(&json!(false)) && out.get("doc_values") == Some(&json!(false)) { return bad("Cannot define script on field with index:false and doc_values:false") }
        if let Some(k) = ["null_value", "ignore_malformed", "coerce", "ignore_z_value", "store"].iter().find(|k| out.contains_key(**k)) { return Err(EsError::mapping(format!("Speir doesn't support [{k}] on [{path}], a field with a [script]"))) }
    } else if def.contains_key("on_script_error") { return Err(EsError::mapping("Failed to parse mapping: Field [on_script_error] requires field [script] to be configured")) }
    if ty == "completion" {
        // Elasticsearch shows these even when nobody asked for them.
        let analyzer = out.get("analyzer").cloned().unwrap_or(json!("simple"));
        let search = out.get("search_analyzer").filter(|a| **a != analyzer).cloned();
        let or = |k: &str, d: Value| out.get(k).cloned().unwrap_or(d);
        let longest = or("max_input_length", or("max_input_len", json!(50)));
        let mut all = json!({"type": ty, "analyzer": analyzer, "search_analyzer": search, "preserve_separators": or("preserve_separators", json!(true)), "preserve_position_increments": or("preserve_position_increments", json!(true)), "max_input_length": longest, "meta": out.get("meta")});
        all.as_object_mut().unwrap().retain(|_, v| !v.is_null());
        return Ok(all);
    }
    if ty == "scaled_float" && !out.contains_key("scaling_factor") { return Err(EsError::mapping("Field [scaling_factor] is required")) }
    if ty == "alias" && !out.contains_key("path") { return Err(EsError::mapping(format!("The [path] property must be specified for field [{path}]."))) }
    Ok(Value::Object(out))
}

/// An object's mapping (or the root's) as Elasticsearch shows it: dots in names become objects, and what goes without
/// saying is left out.
fn canonical(path: &str, node: &Value) -> Res<Value> {
    let obj = node.as_object().ok_or_else(|| EsError::mapping(format!("Expected map for property [fields] on field [{path}] but got {node}")))?;
    let (root, nested) = (path.is_empty(), node["type"] == "nested");
    let mut out = Map::new();
    let mut properties = json!({});
    for (k, v) in obj {
        match k.as_str() {
            "type" if !root => {}
            "properties" => for (name, def) in v.as_object().ok_or_else(|| EsError::mapping("[properties] must be an object"))? {
                if name.trim().is_empty() || name.split('.').any(str::is_empty) { return Err(EsError::bad("field name cannot be an empty string")) }
                if root && METADATA.contains(&name.as_str()) || OURS.iter().any(|o| name.starts_with(o)) { return Err(EsError::mapping(format!("Speir doesn't support a field called [{name}]"))) }
                let full = if root { name.clone() } else { format!("{path}.{name}") };
                let def = def.as_object().ok_or_else(|| EsError::mapping(format!("Expected map for property [{full}] but got {def}")))?;
                let is_object = match def.get("type") { None => def.contains_key("properties") || def.contains_key("enabled") || def.contains_key("dynamic") || def.is_empty(), Some(t) => t == "object" || t == "nested" };
                let mut child = if is_object { canonical(&full, &Value::Object(def.clone()))? } else { canonical_field(&full, def, false)? };
                for part in name.split('.').skip(1).collect::<Vec<_>>().into_iter().rev() { child = json!({"properties": {part: child}}) }
                merge_json(&mut properties, &json!({name.split('.').next().unwrap(): child}), "")?;
            },
            "dynamic" => { dynamic_of(node, Dynamic::True)?; out.insert(k.clone(), json!(v.as_str().map_or_else(|| v.to_string(), str::to_string))); }
            "enabled" if nested => return Err(EsError::mapping(format!("unknown parameter [enabled] on mapper [{path}] of type [nested]"))),
            "enabled" => if !flag(v, k)? { out.insert(k.clone(), json!(false)); },
            "subobjects" if flag(v, k).is_ok_and(|v| v) => {}
            "include_in_parent" | "include_in_root" if nested && flag(v, k).is_ok_and(|v| !v) => {}
            "dynamic_templates" if root => {
                for t in v.as_array().ok_or_else(|| EsError::mapping("Dynamic template syntax error. An array of named objects is expected."))? {
                    let t = Template::parse(t)?;
                    // A mistake should come up now, not with the first record that has such a field.
                    if t.mapping.to_string().contains("{name}") { continue }
                    let kinds = if t.types.is_empty() || t.types.iter().any(|t| t == "*") { Template::TYPES[1..].iter().map(|t| t.to_string()).collect() } else { t.types.clone() };
                    let mut tried = kinds.iter().map(|k| { let def = json!({"x": t.fill("x", match k.as_str() { "string" => "text", "double" => "float", k => k })}); canonical("", &if t.runtime { json!({"runtime": def}) } else { json!({"properties": def}) }) });
                    let first = tried.next().expect("at least one");
                    if first.is_err() && !tried.any(|r| r.is_ok()) { first?; }
                }
                out.insert(k.clone(), v.clone());
            }
            "runtime" if root => {
                let all = v.as_object().ok_or_else(|| EsError::mapping("Failed to parse mapping: runtime must be a map type"))?;
                let all = runtime::definitions(all, false).map_err(|e| if e.kind == "unsupported_operation_exception" { e } else { EsError::mapping(format!("Failed to parse mapping: {}", e.reason)).with(json!({"caused_by": e.body()})) })?;
                if !all.is_empty() { out.insert(k.clone(), Value::Object(all)); }
            }
            "date_detection" | "numeric_detection" if root => { out.insert(k.clone(), json!(flag(v, k)?)); }
            "dynamic_date_formats" if root => { let l = strings(v, k)?; for f in &l { dates::parse_formats(Some(f))?; } out.insert(k.clone(), json!(l)); }
            "_meta" if root && v.is_object() => { out.insert(k.clone(), v.clone()); }
            "_routing" if root => {
                if let Some(k) = v.as_object().and_then(|o| o.keys().find(|k| *k != "required")) { return Err(EsError::mapping(format!("Speir doesn't support [{k}] in [_routing]"))) }
                if v.get("required").map_or(Ok(false), |r| flag(r, "required"))? { out.insert(k.clone(), json!({"required": true})); }
            }
            "_source" if root && v.as_object().is_some_and(|o| o.iter().all(|(k, v)| ["enabled", "includes", "excludes"].contains(&k.as_str()) || k == "mode" && v == "stored")) => {
                let mut kept = Map::new();
                if v.get("enabled").map_or(Ok(true), |e| flag(e, "enabled"))? { for k in ["includes", "excludes"] { if let Some(l) = v.get(k) { let l = strings(l, k)?; if !l.is_empty() { kept.insert(k.into(), json!(l)); } } } } else { kept.insert("enabled".into(), json!(false)); }
                if !kept.is_empty() { out.insert(k.clone(), json!(kept)); }
            }
            _ => return Err(EsError::mapping(format!("Speir doesn't support [{k}] in the mapping{}", if root { String::new() } else { format!(" of [{path}]") }))),
        }
    }
    let none = properties.as_object().unwrap().is_empty();
    if nested { out.insert("type".into(), json!("nested")); } else if !root && none { out.insert("type".into(), json!("object")); }
    if !none { out.insert("properties".into(), properties); }
    Ok(Value::Object(out))
}

/// Put a mapping on top of another one. Both are in the form Elasticsearch shows.
fn merge_json(into: &mut Value, add: &Value, path: &str) -> Res<()> {
    let is_object = |v: &Value| v.get("properties").is_some() || v.get("type").is_none_or(|t| t == "object" || t == "nested");
    for (name, def) in add.as_object().into_iter().flatten() {
        let full = if path.is_empty() { name.clone() } else { format!("{path}.{name}") };
        let Some(old) = into.get_mut(name) else { into[name] = def.clone(); continue };
        match (is_object(old), is_object(def)) {
            (true, true) => {
                let nested = |v: &Value| v["type"] == "nested";
                if nested(old) != nested(def) { return Err(EsError::bad(format!("object mapping [{full}] can't be changed from {}", if nested(old) { "nested to non-nested" } else { "non-nested to nested" }))) }
                if old.get("enabled") != def.get("enabled") && def.get("enabled").is_some() { return Err(EsError::bad(format!("the [enabled] parameter can't be updated for the object mapping [{full}]"))) }
                merge_object(old, def, &full)?;
            }
            (true, false) => return Err(EsError::bad(format!("can't merge a non object mapping [{full}] with an object mapping"))),
            (false, true) => return Err(EsError::bad(format!("can't merge a non object mapping [{full}] with an object mapping"))),
            (false, false) => {
                if old["type"] != def["type"] { return Err(EsError::bad(format!("mapper [{full}] cannot be changed from type [{}] to [{}]", old["type"].as_str().unwrap_or_default(), def["type"].as_str().unwrap_or_default()))) }
                let keys: BTreeSet<&String> = old.as_object().unwrap().keys().chain(def.as_object().unwrap().keys()).collect();
                let shown = |v: &Value, k: &str| v.get(k).map_or_else(|| match k { "analyzer" => "default".into(), "index" | "doc_values" | "norms" | "positive_score_impact" => "true".into(), "element_type" => "float".into(), "store" => "false".into(), _ => "null".into() }, |v| v.as_str().map_or_else(|| v.to_string(), str::to_string));
                let differ: Vec<String> = keys.into_iter().filter(|k| old.get(*k) != def.get(*k) && !can_become(k, old, def)).map(|k| format!("\n\tCannot update parameter [{k}] from [{}] to [{}]", shown(old, k), shown(def, k))).collect();
                if !differ.is_empty() { return Err(EsError::bad(format!("Mapper for [{full}] conflicts with existing mapper:{}", differ.concat()))) }
                let mut fields = old.get("fields").cloned().unwrap_or(json!({}));
                merge_json(&mut fields, def.get("fields").unwrap_or(&json!({})), &full)?;
                *old = def.clone();
                if fields != json!({}) { old["fields"] = fields }
            }
        }
    }
    Ok(())
}
/// Merge everything an object's mapping has, not only its fields.
fn merge_object(old: &mut Value, add: &Value, path: &str) -> Res<()> {
    for (k, v) in add.as_object().into_iter().flatten() {
        // An index that has no mapping at all yet can still get one that keeps less.
        if k == "_source" && path.is_empty() && old.as_object().is_some_and(|o| !o.is_empty()) && old.get(k) != Some(v) {
            let shown = |of: Option<&Value>, k: &str| of.and_then(|o| o.get(k)).cloned().unwrap_or(json!(k == "enabled")).as_array().map_or_else(|| of.and_then(|o| o.get(k)).map_or(if k == "enabled" { "true".into() } else { "[]".to_string() }, Value::to_string), |a| format!("[{}]", a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")));
            let differ: String = ["enabled", "includes", "excludes"].iter().filter(|k| old["_source"].get(**k) != v.get(**k)).map(|k| format!("\n\tCannot update parameter [{k}] from [{}] to [{}]", shown(old.get("_source"), k), shown(Some(v), k))).collect();
            return Err(EsError::bad(format!("Mapper for [_source] conflicts with existing mapper:{differ}")))
        }
        if k == "runtime" && path.is_empty() { put_runtime(old, v) } else if k == "properties" {
            if old.get(k).is_none() { old[k] = json!({}) }
            merge_json(&mut old[k], v, path)?;
            if old["type"] == "object" { old.as_object_mut().unwrap().shift_remove("type"); }
        } else if k != "type" || old.get("properties").is_none() { old[k] = v.clone() }
    }
    Ok(())
}

/// Add runtime fields, or put them in the place of others. `null` takes one away.
fn put_runtime(into: &mut Value, add: &Value) {
    let mut all = into["runtime"].take().as_object().cloned().unwrap_or_default();
    for (name, def) in add.as_object().into_iter().flatten() { if def.is_null() { all.shift_remove(name); } else { all.insert(name.clone(), def.clone()); } }
    if all.is_empty() { into.as_object_mut().expect("a mapping is an object").shift_remove("runtime"); } else { into["runtime"] = Value::Object(all) }
}

/// The definition of every text field, also those in `fields`.
fn each_text(node: &mut Value, change: &mut dyn FnMut(&mut Map<String, Value>)) {
    for part in ["properties", "fields"] {
        for def in node.get_mut(part).and_then(Value::as_object_mut).into_iter().flat_map(|o| o.values_mut()) {
            if def["type"] == "text" && let Some(def) = def.as_object_mut() { change(def) }
            each_text(def, change);
        }
    }
}

pub fn dynamic_of(def: &Value, inherited: Dynamic) -> Res<Dynamic> {
    Ok(match def.get("dynamic") {
        None => inherited,
        Some(Value::Bool(true)) => Dynamic::True,
        Some(Value::Bool(false)) => Dynamic::False,
        Some(Value::String(s)) if s == "true" => Dynamic::True,
        Some(Value::String(s)) if s == "false" => Dynamic::False,
        Some(Value::String(s)) if s == "strict" => Dynamic::Strict,
        Some(Value::String(s)) if s == "runtime" => Dynamic::Runtime,
        Some(o) => return Err(EsError::mapping(format!("Speir doesn't support [dynamic: {o}]"))),
    })
}

static META_FIELDS: LazyLock<[Arc<FieldDef>; 2]> = LazyLock::new(|| [IGNORED, ROUTING].map(|n| Arc::new(FieldDef { slot: Some(n.into()), ..FieldDef::new(n, Type::Keyword { ignore_above: usize::MAX, normalizer: None, wildcard: false }) })));

impl Mapping {
    pub fn create(mappings: Option<&Value>, settings: Option<&Value>) -> Res<Self> {
        let settings = normalise_settings(settings)?;
        let mut m = Mapping { json: json!({}), analyzers: Analyzers::from_settings(&settings)?, settings, fields: BTreeMap::new(), made: BTreeMap::new(), plain: None, aliases: BTreeMap::new(), templates: Default::default(), slots: BTreeMap::new(), pool: BTreeMap::new(), keeps: None };
        m.merge(mappings.filter(|v| !v.is_null()).unwrap_or(&json!({})))?;
        // Spare slots for fields that turn up later.
        for (kind, spare) in Kind::ALL.iter().zip([12, 20, 12, 8, 0, 0, 0, 0]) {
            m.pool.insert(kind.prefix(), m.used(kind.prefix()) + spare);
        }
        m.pool.insert(LENGTHS, m.used(LENGTHS));
        Ok(m)
    }

    /// The second value is whether the index has to be rebuilt.
    pub fn load(meta: &Value) -> Res<(Self, bool)> {
        let format = meta["format"].as_u64().unwrap_or(0);
        if format > FORMAT { return Err(EsError::internal(format!("this index was written by a newer version of Speir (its format is {format}, and this version knows {FORMAT})"))) }
        let map = |k: &str| meta[k].as_object().cloned().unwrap_or_default();
        let mut m = Mapping {
            json: json!({}), analyzers: Analyzers::from_settings(&meta["settings"])?, settings: meta["settings"].clone(), fields: BTreeMap::new(), made: BTreeMap::new(), plain: None, aliases: BTreeMap::new(), templates: Default::default(),
            slots: map("slots").into_iter().map(|(k, v)| (k, v.as_str().unwrap_or_default().to_string())).collect(),
            pool: map("pool").into_iter().map(|(k, v)| (k.chars().next().unwrap_or('?'), v.as_u64().unwrap_or(0) as usize)).collect(), keeps: None,
        };
        for kind in Kind::ALL.iter().map(|k| k.prefix()).chain([LENGTHS]) { m.pool.entry(kind).or_insert(0); }
        let full = m.merge(&meta["mappings"])?;
        // The fourth has the texts of nested objects apart, and counts the objects of nested fields without any fields.
        let old = format < 3 || format < 4 && (m.fields.values().any(|f| f.nested.is_some() && f.kind() == Kind::Text) || m.nested_paths().iter().any(|n| meta["slots"].get(count_of(n)).is_none()));
        Ok((m, full || old))
    }
    pub fn save(&self) -> Value {
        json!({"format": FORMAT, "settings": self.settings, "mappings": self.json, "slots": self.slots, "pool": self.pool.iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<Map<_, _>>()})
    }

    fn used(&self, kind: char) -> usize { self.slots.values().filter(|s| s.starts_with(kind)).count() }

    /// A text field without an analyzer has the one called `default`, and Elasticsearch only shows that when the field is
    /// searched with another one.
    fn hide_default(&self, def: &mut Map<String, Value>) {
        if def.get("analyzer").is_some_and(|a| a == "default") { def.shift_remove("analyzer"); }
        let usual = def.get("analyzer").and_then(Value::as_str).unwrap_or(if self.analyzers.usual_search() == "default_search" { "default_search" } else { "default" });
        if def.get("search_analyzer").is_some_and(|a| a == usual) { def.shift_remove("search_analyzer"); }
    }
    fn show_default(&self, def: &mut Map<String, Value>) {
        let same = def.get("search_analyzer").map_or(self.analyzers.usual_search() != "default_search", |a| a == "default");
        if !same && !def.contains_key("analyzer") { def.insert("analyzer".into(), json!("default")); }
    }

    /// Add fields. Changing an existing field's type is an error, as in Elasticsearch.
    /// Returns whether the slots ran out, so the index needs rebuilding with the new, larger pool.
    pub fn merge(&mut self, add: &Value) -> Res<bool> {
        let (mut merged, mut add) = (self.json.clone(), canonical("", add)?);
        for m in [&mut merged, &mut add] { each_text(m, &mut |def| self.hide_default(def)) }
        merge_object(&mut merged, &add, "")?;
        each_text(&mut merged, &mut |def| self.show_default(def));
        let mut found = Found { fields: BTreeMap::new(), aliases: BTreeMap::new() };
        self.collect(&merged, "", None, &mut found)?;
        let mut slots = self.slots.clone();
        for def in found.fields.values_mut() {
            let mut slot = |name: String, kind: char| {
                let n = slots.values().filter(|s| s.starts_with(kind)).count();
                slots.entry(name).or_insert_with(|| format!("{kind}{n}")).clone()
            };
            if def.slot.is_some() { def.slot = Some(slot(def.path.clone(), def.kind().prefix())) }
            if let (Type::Text { analyzer, .. }, Some(_)) = (&def.ty, &def.slot) && def.nested.is_none() && self.analyzers.get(analyzer)?.stacks() { def.lengths = Some(slot(lengths_of(&def.path), LENGTHS)) }
            if let (Type::Text { .. }, Some(_), Some(_)) = (&def.ty, &def.slot, &def.words) { def.words = Some(slot(words_of(&def.path), 'k')) }
            if let (Type::Flattened { .. }, Some(_)) = (&def.ty, &def.slot) { def.keyed = Some(slot(keys_of(&def.path), 'k')) }
            if def.slot.is_some() { def.sides = match &def.ty { Type::Text { .. } if def.nested.is_some() => vec!['i'], Type::Range(Span::Ip) => vec!['k'], Type::Range(_) => vec!['i'], Type::Shape { .. } => vec!['i', 'i'], Type::Vector(s) if s.has_decimals() => vec!['v'], _ => vec![] }.into_iter().enumerate().map(|(n, kind)| slot(side_of(&def.path, n), kind)).collect() }
            if def.nested.is_some() { slot(objects_of(&def.path), 'i'); }
        }
        let (nested, most) = (nested_in(&merged), self.limit("mapping.nested_fields.limit"));
        if nested.len() > most && nested.len() > self.nested_paths().len() { return Err(EsError::bad(format!("Limit of nested fields [{most}] has been exceeded"))) }
        for path in &nested {
            for name in std::iter::once(count_of(path)).chain(nested_around(&merged, path).map(|_| around_of(path))) {
                let n = slots.values().filter(|s| s.starts_with('i')).count();
                slots.entry(name).or_insert_with(|| format!("i{n}"));
            }
        }
        for (alias, to) in &found.aliases {
            let bad = |why: String| Err(EsError::mapping(format!("Invalid [path] value [{to}] for field alias [{alias}]: {why}")));
            if alias == to { return bad("an alias cannot refer to itself.".into()) }
            if METADATA.contains(&to.as_str()) { return Err(EsError::unsupported(format!("an alias of [{to}]"))) }
            if found.aliases.contains_key(to) { return bad("an alias cannot refer to another alias.".into()) }
            let Some(def) = found.fields.get(to) else { return bad("an alias must refer to an existing field in the mappings.".into()) };
            if def.nested.as_deref() != nested_around(&merged, alias) { return bad("an alias must have the same nested scope as its target.".into()) }
        }
        for def in found.fields.values() { for to in &def.copy_to { if found.aliases.contains_key(to) { return Err(EsError::mapping(format!("Cannot copy to a field alias [{to}]."))) } } }
        let made = runtime::fields(&merged["runtime"], (&self.json["runtime"], &self.made))?;
        let total = found.fields.len() + found.aliases.len() + made.len();
        let most = self.limit("mapping.total_fields.limit");
        if total > most && total > self.fields.len() + self.aliases.len() + self.made.len() {
            return Err(EsError::bad(format!("Limit of total fields [{most}] has been exceeded while adding new fields; set \"dynamic\": false on objects whose keys are data, or map them as [flattened]")));
        }
        let templates = merged["dynamic_templates"].as_array().into_iter().flatten().map(Template::parse).collect::<Res<_>>()?;
        // The words of the records that are there already have to be put there first.
        let filled = found.fields.values().all(|f| f.words.is_none() || self.fields.get(&f.path).is_none_or(|old| old.words.is_some()));
        self.keeps = match merged.get("_source") { None => None, Some(s) if s["enabled"] == false => Some(Arc::new(SourceFilter::parse(Some(&json!(false)))?)), Some(s) => Some(Arc::new(SourceFilter::parse(Some(s))?)) };
        (self.json, self.slots, self.aliases, self.templates, self.made) = (merged, slots, found.aliases, Arc::new(templates), made);
        self.fields = found.fields.into_iter().map(|(k, v)| (k, Arc::new(v))).collect();
        let full = self.pool.iter().any(|(kind, room)| self.used(*kind) > *room);
        if full {
            let counts: Vec<_> = self.pool.iter().map(|(kind, room)| (*kind, if RARE.contains(kind) { self.used(*kind) } else { (room * 2).max(self.used(*kind) + 8) })).collect();
            self.pool.extend(counts);
        }
        Ok(full || !filled)
    }

    /// Every field in a mapping, with its multi-fields.
    fn collect(&self, node: &Value, path: &str, nested: Option<&str>, found: &mut Found) -> Res<()> {
        for (name, def) in node["properties"].as_object().into_iter().flatten() {
            let full = if path.is_empty() { name.clone() } else { format!("{path}.{name}") };
            let longest = self.limit("mapping.field_name_length.limit");
            if name.encode_utf16().count() > longest { return Err(EsError::mapping(format!("Field name [{name}] is longer than the limit of [{longest}] characters"))) }
            match def["type"].as_str() {
                Some("nested") => {
                    self.collect(def, &full, Some(&full), found)?;
                }
                None | Some("object") => if def["enabled"] != false { self.collect(def, &full, nested, found)? },
                Some("alias") => { found.aliases.insert(full, def["path"].as_str().unwrap_or_default().into()); }
                _ => {
                    for (sub, sub_def) in def["fields"].as_object().into_iter().flatten() {
                        let sub = format!("{full}.{sub}");
                        found.fields.insert(sub.clone(), FieldDef { parent: Some(full.clone()), ..self.field_def(&sub, sub_def, nested)? });
                    }
                    found.fields.insert(full.clone(), self.field_def(&full, def, nested)?);
                }
            }
        }
        Ok(())
    }
    fn field_def(&self, path: &str, def: &Value, nested: Option<&str>) -> Res<FieldDef> {
        let name = def["type"].as_str().unwrap_or_default();
        let ignore_above = def["ignore_above"].as_u64().map_or_else(|| self.limit("mapping.ignore_above"), |n| n as usize);
        let ty = match name {
            "text" | "match_only_text" => {
                let given = def["analyzer"].as_str().filter(|a| *a != "default");
                let analyzer = given.unwrap_or(self.analyzers.usual()).to_string();
                let search_analyzer = def["search_analyzer"].as_str().unwrap_or(if given.is_none() { self.analyzers.usual_search() } else { &analyzer }).to_string();
                self.analyzers.get(&search_analyzer)?;
                let own = self.analyzers.for_storing(&analyzer)?.gap();
                let gap = def["position_increment_gap"].as_u64().map_or(own.unwrap_or(100), |n| n as usize);
                if gap >= 1_000_000 { return Err(EsError::mapping(format!("[position_increment_gap] on [{path}] is too large"))) }
                Type::Text { analyzer, search_analyzer, gap, plain: name == "match_only_text" }
            }
            "token_count" => { self.analyzers.for_storing(def["analyzer"].as_str().ok_or_else(|| EsError::mapping(format!("Failed to parse mapping: Analyzer must be set for field [{path}] but wasn't.")))?)?; Type::Int { name: "token_count", min: i64::from(i32::MIN), max: i64::from(i32::MAX) } }
            "keyword" | "wildcard" => {
                let normalizer = def["normalizer"].as_str().map(str::to_string);
                if let Some(n) = &normalizer && !self.analyzers.has_normalizer(n) { return Err(EsError::mapping(format!("Failed to parse mapping: normalizer [{n}] not found for field [{path}]"))) }
                Type::Keyword { ignore_above, normalizer, wildcard: name == "wildcard" }
            }
            "flattened" => Type::Flattened { ignore_above, depth: def["depth_limit"].as_u64().unwrap_or(20) as usize },
            "double" => Type::Float(Precision::Double),
            "float" => Type::Float(Precision::Single),
            "half_float" => Type::Float(Precision::Half),
            "scaled_float" => Type::Float(Precision::Scaled(def["scaling_factor"].as_f64().unwrap_or(1.0))),
            "boolean" => Type::Bool,
            "ip" => Type::Ip,
            "geo_point" => Type::Point { height: def["ignore_z_value"] != false },
            "geo_shape" => Type::Shape { clockwise: def["orientation"] == "LEFT", height: def["ignore_z_value"] != false, close: def["coerce"] == true },
            _ if Span::named(name).is_some() => Type::Range(match Span::named(name).expect("just looked") { Span::Date(_) => Span::Date(dates::parse_formats(def["format"].as_str())?), s => s }),
            "date" => Type::Date(dates::parse_formats(def["format"].as_str())?),
            "date_nanos" => Type::DateNanos(match def["format"].as_str() { None => dates::nanos_formats(), f => dates::parse_formats(f)? }),
            "unsigned_long" => Type::Unsigned,
            "dense_vector" => Type::Vector(Space::of(def)),
            "sparse_vector" => Type::Features { sparse: true, up: true },
            "rank_features" => Type::Features { sparse: false, up: def["positive_score_impact"] != false },
            "rank_feature" => Type::Feature { up: def["positive_score_impact"] != false },
            "binary" => Type::Binary,
            "completion" => {
                if nested.is_some() { return Err(EsError::unsupported(format!("a [completion] field in a nested one, as [{path}] is"))) }
                let analyzer = def["analyzer"].as_str().unwrap_or("simple").to_string();
                let search_analyzer = def["search_analyzer"].as_str().unwrap_or(&analyzer).to_string();
                self.analyzers.for_storing(&analyzer)?;
                for a in [&analyzer, &search_analyzer] { if self.analyzers.get(a)?.stacks() { return Err(EsError::unsupported(format!("the analyzer [{a}] for the completion field [{path}], because it can put several words in one place"))) } }
                Type::Completion { analyzer, search_analyzer, spaces: def["preserve_separators"] != false, gaps: def["preserve_position_increments"] != false, longest: def["max_input_length"].as_u64().unwrap_or(50) as usize }
            }
            _ => { let (name, min, max) = INTS.into_iter().find(|i| i.0 == name).expect("checked before"); Type::Int { name, min, max } }
        };
        let yes = |k: &str| def[k] != false;
        let by_default = |k: &str, default: bool| def[k].as_bool().unwrap_or_else(|| self.settings[format!("mapping.{k}")].as_str().map_or(default, |v| v == "true"));
        let mut f = FieldDef::new(path, ty);
        (f.nested, f.indexed, f.doc_values, f.stored) = (nested.map(str::to_string), yes("index"), yes("doc_values"), def["store"] == true);
        f.copy_to = def["copy_to"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect();
        if is_number(name) || ["boolean", "date", "date_nanos", "ip", "geo_point", "geo_shape"].contains(&name) || matches!(f.ty, Type::Range(_)) { (f.ignore_malformed, f.coerce) = (by_default("ignore_malformed", false), by_default("coerce", true)) }
        f.null_value = def.get("null_value").cloned();
        if name == "binary" { f.doc_values = def["doc_values"] == true }
        if def.get("script").is_some() {
            if nested.is_some() { return Err(EsError::mapping(format!("Speir doesn't support [script] on [{path}], in a nested field"))) }
            // One that stays as it was isn't read again.
            f.filled = match self.fields.get(path).and_then(|old| old.filled.clone()).filter(|_| self.definition(path)["script"] == def["script"]) { Some(old) => Some(old), None => Some(runtime::filling(name, def)?.into()) };
        }
        if name == "token_count" { f.counts = def["analyzer"].as_str().map(|a| (a.into(), yes("enable_position_increments"))) }
        if def["fielddata"] == true { if nested.is_some() { return Err(EsError::mapping(format!("Speir doesn't support [fielddata: true] on [{path}], in a nested field"))) } f.words = Some(String::new()) }
        if let Some(v) = &f.null_value { if f.ty == Type::Ip { crate::ip::parse(&plain_text(v).unwrap_or_default()).map(|_| None) } else { self.convert(&FieldDef { ignore_malformed: false, ..f.clone() }, v) }.map_err(|e| EsError::mapping(format!("Error parsing [null_value] on field [{path}]: {}", e.reason)))?; }
        f.slot = (f.indexed || f.doc_values && !matches!(f.ty, Type::Text { .. })).then(String::new).filter(|_| f.ty != Type::Binary);
        Ok(f)
    }

    pub fn needs_routing(&self) -> bool { self.json["_routing"]["required"] == true }

    pub fn schema(&self) -> Schema {
        let mut b = Schema::builder();
        let raw = TextFieldIndexing::default().set_tokenizer("raw").set_index_option(IndexRecordOption::Basic).set_fieldnorms(false);
        let keyword = TextOptions::default().set_indexing_options(raw);
        b.add_text_field(ID, keyword.clone().set_stored());
        b.add_text_field(FIELDS, keyword.clone());
        b.add_bytes_field(SOURCE, BytesOptions::default().set_stored());
        b.add_u64_field(VERSION, FAST);
        b.add_u64_field(SEQ, FAST);
        b.add_text_field(ROUTING, keyword.clone().set_fast(None));
        b.add_text_field(IGNORED, keyword.clone().set_fast(None));
        for (kind, n) in &self.pool {
            for i in 0..*n {
                let name = format!("{kind}{i}");
                match kind {
                    't' => b.add_text_field(&name, TextOptions::default().set_indexing_options(TextFieldIndexing::default().set_tokenizer(&name).set_index_option(IndexRecordOption::WithFreqsAndPositions))),
                    'k' => b.add_text_field(&name, keyword.clone().set_fast(None)),
                    'w' => b.add_text_field(&name, TextOptions::default().set_indexing_options(TextFieldIndexing::default().set_tokenizer(&name).set_index_option(IndexRecordOption::Basic))),
                    'c' => b.add_text_field(&name, keyword.clone()),
                    'g' => b.add_bytes_field(&name, FAST),
                    'v' => b.add_u64_field(&name, FAST),
                    's' => b.add_text_field(&name, TextOptions::default().set_indexing_options(TextFieldIndexing::default().set_tokenizer("raw").set_index_option(IndexRecordOption::WithFreqsAndPositions).set_fieldnorms(false))),
                    'i' => b.add_i64_field(&name, INDEXED | FAST),
                    _ => b.add_f64_field(&name, INDEXED | FAST),
                };
            }
        }
        b.build()
    }

    /// Point each text slot at its field's analyzer.
    pub fn register_analyzers(&self, manager: &tantivy::tokenizer::TokenizerManager) -> Res<()> {
        for i in 0..self.pool.get(&'t').copied().unwrap_or(0) {
            manager.register(&format!("t{i}"), self.analyzers.for_lists("standard", 100, None)?);
        }
        for f in self.fields.values() {
            if let (Type::Text { analyzer, gap, .. }, Some(slot)) = (&f.ty, &f.slot) {
                let number = |s: &str| s[1..].parse::<usize>().unwrap_or(0);
                manager.register(slot, self.analyzers.for_lists(analyzer, *gap, f.lengths.as_ref().map(|_| number(slot)))?);
                if let Some(l) = &f.lengths { manager.register(l, tantivy::tokenizer::TextAnalyzer::from(Lengths(number(slot)))); }
            }
        }
        Ok(())
    }
    pub fn uses_special_analyzers(&self) -> bool {
        self.fields.values().any(|f| matches!(&f.ty, Type::Text { analyzer, gap, .. } if analyzer != "standard" || *gap != 100))
    }

    /// A field by the name used in a request, which may be an alias or a key of a `flattened` field.
    pub fn field(&self, path: &str) -> Option<Arc<FieldDef>> {
        let named = |p: &str| self.made.get(p).or_else(|| self.fields.get(p)).or_else(|| self.fields.get(self.aliases.get(p)?));
        if let Some(f) = named(path) { return Some(f.clone()) }
        if path.starts_with('_') && let Some(f) = META_FIELDS.iter().find(|f| f.path == path) { return Some(f.clone()) }
        path.match_indices('.').find_map(|(i, _)| {
            let (f, key) = (named(&path[..i])?, &path[i + 1..]);
            let Type::Flattened { .. } = f.ty else { return None };
            Some(Arc::new(FieldDef { path: path.into(), ty: Type::Keyword { ignore_above: usize::MAX, normalizer: None, wildcard: false }, slot: f.keyed.clone(), key: Some(key.into()), parent: Some(f.path.clone()), ..(**f).clone() }))
        })
    }
    /// The same, for those who want its values. For a text with [fielddata], those are its words.
    pub fn valued(&self, path: &str) -> Option<Arc<FieldDef>> {
        let f = self.field(path)?;
        Some(if let Some(words) = &f.words { Arc::new(FieldDef { ty: Type::Keyword { ignore_above: usize::MAX, normalizer: None, wildcard: false }, slot: Some(words.clone()), words: None, ..(*f).clone() }) } else { f })
    }
    /// What a record has of what was sent. `None` when it keeps nothing.
    pub fn kept(&self, source: &Value) -> Option<Value> { match &self.keeps { None => Some(source.clone()), Some(f) => f.apply(source.clone()) } }
    /// Whether that's all of it.
    pub fn keeps_all(&self) -> bool { self.keeps.is_none() }
    pub fn keeps_none(&self) -> bool { self.keeps.as_ref().is_some_and(|k| k.off) }
    /// How a field is defined in the mapping.
    pub fn definition(&self, path: &str) -> &Value {
        let at = |p: &str| p.split('.').fold(&self.json, |node, part| &node["properties"][part]);
        match self.own(path).and_then(|f| f.parent.as_ref()) { Some(p) => &at(p)["fields"][&path[p.len() + 1..]], None => at(path) }
    }
    /// The field with this very name, as it's in the mapping.
    pub fn own(&self, path: &str) -> Option<&Arc<FieldDef>> { self.fields.get(path) }
    pub fn fields(&self) -> impl Iterator<Item = &Arc<FieldDef>> { self.fields.values() }
    pub fn runtime(&self) -> impl Iterator<Item = &Arc<FieldDef>> { self.made.values() }
    /// Whether there's a runtime field with this name.
    pub fn makes(&self, path: &str) -> bool { self.made.contains_key(path) }
    /// The same mapping with these runtime fields, for one request.
    pub fn also(self: &Arc<Self>, made: BTreeMap<String, Arc<FieldDef>>) -> Mapping { let mut m = Mapping { plain: Some(self.plain().clone()), ..(**self).clone() }; m.made.extend(made); m }
    /// The index's own mapping, whatever a request adds. What decides who may see what goes by this one.
    pub fn plain(self: &Arc<Self>) -> &Arc<Mapping> { self.plain.as_ref().unwrap_or(self) }
    /// The name of a runtime field that a request added and that a query may ask for.
    pub fn asked_in(&self, query: &Value) -> Option<&str> {
        let plain = self.plain.as_ref()?;
        let text = query.to_string();
        let any = ["*", "query_string", "multi_match", "script", "\\"].iter().any(|k| text.contains(k));
        let words: Vec<&str> = text.split('"').collect();
        let own = |n: &str| words.iter().any(|w| *w == n || n.strip_prefix(w).is_some_and(|rest| rest.starts_with('.')) || w.strip_prefix(n).is_some_and(|rest| rest.starts_with('^')));
        self.made.iter().filter(|(n, f)| !plain.made.get(*n).is_some_and(|p| Arc::ptr_eq(p, f))).map(|(n, _)| n.as_str()).find(|n| any || own(n))
    }
    /// What the vectors of a field are like, if that's what it has.
    pub fn space(&self, path: &str) -> Option<Space> { self.own(path)?.space() }
    pub fn vectors(&self) -> impl Iterator<Item = &Arc<FieldDef>> { self.fields.values().filter(|f| f.is_vector()) }
    /// Whether vectors are kept beside the records rather than in them, and only shown when they're asked for.
    pub fn hides_vectors(&self) -> bool { self.settings["mapping.exclude_source_vectors"] != "false" && self.vectors().next().is_some() }
    /// Whether there's a field with this name, or an object with fields in it.
    pub fn has(&self, name: &str) -> bool {
        let inside = format!("{name}.");
        self.field(name).is_some() || self.fields.keys().chain(self.aliases.keys()).chain(self.made.keys()).any(|k| k.starts_with(&inside))
    }
    /// Whether a path is a `nested` field.
    pub fn is_nested(&self, path: &str) -> bool { is_nested(&self.json, path) }
    /// All `nested` fields, each before the ones in it.
    pub fn nested_paths(&self) -> Vec<String> { nested_in(&self.json) }
    /// The nested field that something is in, by its full name.
    pub fn around<'p>(&self, path: &'p str) -> Option<&'p str> { nested_around(&self.json, path) }
    /// The columns that lead from the objects of a nested field to the ones they're in, in a nested field around it.
    pub fn way_up(&self, from: &str, to: &str) -> Vec<String> {
        let (mut at, mut out) = (from, vec![]);
        while at != to && let Some(next) = self.around(at) { out.extend(self.slots.get(&around_of(at)).cloned()); at = next }
        out
    }
    /// The slot with the numbers of the objects that those of a nested field are in.
    pub fn around_slot(&self, nested: &str) -> Option<&str> { self.slots.get(&around_of(nested)).map(String::as_str) }
    /// The slot that says which nested object each value of a field came from.
    pub fn objects_slot(&self, f: &FieldDef) -> Option<&str> { self.slots.get(&objects_of(f.parent.as_ref().filter(|_| f.key.is_some()).unwrap_or(&f.path))).map(String::as_str) }
    /// The slot with the number of nested objects.
    pub fn count_slot(&self, nested: &str) -> Option<&str> { self.slots.get(&count_of(nested)).map(String::as_str) }
    pub fn keys_slot<'f>(&self, f: &'f FieldDef) -> Option<&'f str> { f.keyed.as_deref() }

    /// What to map a new field as, by the templates. `kind` is what the value is, `default` the type it would get.
    /// The second value is whether that's for a runtime field.
    pub fn template(&self, path: &str, kind: &str, default: &str) -> Option<(Value, bool)> {
        let name = path.rsplit('.').next().unwrap_or(path);
        self.templates.iter().find(|t| t.matches(path, name, kind)).map(|t| (t.fill(name, default), t.runtime))
    }

    /// A JSON value as the field's type. `None` means "don't index it": an over-long keyword.
    pub fn convert(&self, def: &FieldDef, v: &Value) -> Res<Option<Typed>> { convert(&self.analyzers, def, v) }
}
struct Found { fields: BTreeMap<String, FieldDef>, aliases: BTreeMap<String, String> }
fn nested_in(json: &Value) -> Vec<String> {
    fn walk(node: &Value, path: &str, out: &mut Vec<String>) { for (k, v) in node["properties"].as_object().into_iter().flatten() { let full = if path.is_empty() { k.clone() } else { format!("{path}.{k}") }; if v["type"] == "nested" { out.push(full.clone()) } if v["enabled"] != false { walk(v, &full, out) } } }
    let mut out = vec![];
    walk(json, "", &mut out);
    out
}
fn nested_around<'p>(json: &Value, path: &'p str) -> Option<&'p str> { path.rmatch_indices('.').map(|(i, _)| &path[..i]).find(|p| is_nested(json, p)) }
fn is_nested(json: &Value, path: &str) -> bool { path.split('.').fold(json, |node, part| &node["properties"][part])["type"] == "nested" }

/// Settings that only change how fast or how safe Elasticsearch is, and what Speir does is one of the choices.
const HARMLESS_SETTINGS: [&str; 17] = ["number_of_shards", "number_of_replicas", "refresh_interval", "codec", "auto_expand_replicas", "number_of_routing_shards", "translog.*", "merge.*", "soft_deletes.*", "unassigned.*", "store.*", "priority", "routing.*", "search.idle.after", "search.slowlog.*", "indexing.slowlog.*", "max_refresh_listeners"];

/// Limits that an index can have a number of its own for: what they are otherwise, if there's one then, and the least they can be.
const LIMITS: [(&str, Option<usize>, usize); 18] = [
    ("max_result_window", Some(10_000), 1), ("max_inner_result_window", Some(100), 1), ("max_rescore_window", Some(10_000), 1), ("max_docvalue_fields_search", Some(100), 0), ("max_script_fields", Some(32), 0),
    ("max_terms_count", Some(65_536), 1), ("max_regex_length", Some(1000), 1), ("max_slices_per_scroll", Some(1024), 1), ("highlight.max_analyzed_offset", Some(1_000_000), 1), ("highlight.max_number_of_fragments", Some(10_000), 1),
    ("analyze.max_token_count", Some(10_000), 1), ("analyze.max_char_count", None, 1), ("mapping.total_fields.limit", Some(1000), 1), ("mapping.nested_objects.limit", Some(10_000), 0), ("mapping.array_objects.limit", None, 1),
    ("mapping.field_name_length.limit", None, 1), ("mapping.ignore_above", None, 0), ("mapping.nested_fields.limit", Some(100), 0),
];
impl Mapping {
    /// What one of the `LIMITS` is in this index.
    pub fn limit(&self, name: &str) -> usize {
        let own = |k: &str| self.settings[k].as_str().and_then(|s| s.parse().ok());
        // Unless it has its own, this one is as large as the other.
        own(name).or_else(|| own("max_result_window").filter(|_| name == "max_rescore_window")).or_else(|| LIMITS.iter().find(|l| l.0 == name)?.1).unwrap_or(usize::MAX)
    }
    pub fn is_on(&self, setting: &str) -> bool { self.settings[setting] == "true" }
}

/// Settings of an existing index that can be changed.
pub fn can_change(k: &str) -> bool { ["refresh_interval", "number_of_replicas", "default_pipeline", "final_pipeline", "auto_expand_replicas", "translog.*", "merge.*", "unassigned.*", "priority", "routing.*", "search.idle.after", "search.slowlog.*", "indexing.slowlog.*", "max_refresh_listeners", "hidden", "blocks.*", "mapping.field_name_length.ignore_dynamic_beyond_limit"].iter().any(|h| crate::search::glob(h, k)) || k != "mapping.ignore_above" && LIMITS.iter().any(|l| l.0 == k) }

/// Settings by their full names, but [analysis] as an object.
pub fn normalise_settings(settings: Option<&Value>) -> Res<Value> {
    fn flatten(prefix: &str, v: &Value, out: &mut Vec<(String, Value)>) {
        match v {
            Value::Object(o) if !["analysis", "index.analysis"].contains(&prefix) => for (k, v) in o { flatten(&if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") }, v, out) },
            v => out.push((prefix.into(), v.clone())),
        }
    }
    let Some(s) = settings.filter(|s| !s.is_null()) else { return Ok(json!({})) };
    if !s.is_object() { return Err(EsError::bad("[settings] must be an object")) }
    let (mut flat, mut out) = (vec![], Map::new());
    flatten("", s, &mut flat);
    for (k, v) in flat {
        let k = k.strip_prefix("index.").unwrap_or(&k);
        let text = |v: &Value| if v.is_null() { Value::Null } else { json!(v.as_str().map_or_else(|| v.to_string(), str::to_string)) };
        match k {
            "analysis" => match out.get_mut("analysis") { Some(a) => deep_merge(a, &v), None => { out.insert(k.into(), v); } },
            _ if k.starts_with("analysis.") => {
                let nested = k.split('.').skip(1).collect::<Vec<_>>().into_iter().rev().fold(v, |v, part| json!({part: v}));
                deep_merge(out.entry("analysis").or_insert(json!({})), &nested);
            }
            "max_ngram_diff" | "max_shingle_diff" => { let s = text(&v); if !v.is_null() && s.as_str().and_then(|s| s.parse::<u32>().ok()).is_none() { return Err(EsError::bad(format!("Failed to parse value [{v}] for setting [index.{k}]"))) } out.insert(k.into(), s); }
            "default_pipeline" | "final_pipeline" if v.is_string() || v.is_null() => { out.insert(k.into(), v); }
            _ if let Some((_, _, least)) = LIMITS.iter().find(|l| l.0 == k) => {
                let s = text(&v);
                let cant = |why: String| Err(EsError::bad(format!("Failed to parse value [{}] for setting [index.{k}]{why}", s.as_str().unwrap_or_default())));
                match s.as_str().map(str::parse::<i64>) { Some(Err(_)) => return cant(String::new())?, Some(Ok(n)) if n < *least as i64 => return cant(format!(" must be >= {least}"))?, Some(Ok(n)) if n > i64::from(i32::MAX) && !k.starts_with("mapping.") => return cant(format!(" must be <= {}", i32::MAX))?, _ => {} }
                out.insert(k.into(), s);
            }
            // Nothing is blocked, so those that aren't true change nothing.
            "blocks.read_only" | "blocks.read_only_allow_delete" | "blocks.read" | "blocks.write" | "blocks.metadata" if v.is_null() || !flag(&v, k)? => { out.insert(k.into(), text(&v)); }
            "mapping.ignore_malformed" | "mapping.coerce" | "mapping.exclude_source_vectors" | "hidden" | "mapping.field_name_length.ignore_dynamic_beyond_limit" => { if !v.is_null() { flag(&v, k)?; } out.insert(k.into(), text(&v)); }
            "soft_deletes.enabled" if text(&v) != "true" => return Err(EsError::bad("Creating indices with soft-deletes disabled is no longer supported. Please do not specify a value for setting [index.soft_deletes.enabled].")),
            // Accepted because every Elasticsearch app sends them; there is always one shard and no replica.
            _ if HARMLESS_SETTINGS.iter().any(|h| crate::search::glob(h, k)) => { out.insert(k.into(), v); }
            _ => return Err(EsError::bad(format!("Speir doesn't support index setting [{k}]"))),
        }
    }
    Ok(Value::Object(out))
}
/// The settings of one template on top of those of another.
pub fn settings_over(into: &mut Value, add: Option<&Value>) -> Res<()> {
    for (k, v) in normalise_settings(add)?.as_object().into_iter().flatten() { if k == "analysis" { deep_merge(&mut into[k], v) } else { into[k] = v.clone() } }
    Ok(())
}
/// The mappings of one template on top of those of another. Unlike in an index, a field can change completely.
pub fn put_over(into: &mut Value, add: &Value) -> Res<()> {
    fn object(def: &Value) -> bool { matches!(def["type"].as_str(), None | Some("object" | "nested")) }
    fn put(into: &mut Value, add: &Value) {
        for (k, v) in add.as_object().into_iter().flatten() {
            if k != "properties" { into[k] = v.clone(); continue }
            for (name, def) in v.as_object().into_iter().flatten() {
                match into[k].get_mut(name) {
                    Some(old) if object(old) && object(def) => {
                        // Only its fields stay.
                        *old = match old["properties"].take() { Value::Null => json!({}), fields => json!({"properties": fields}) };
                        put(old, def);
                    }
                    _ => into[k][name] = def.clone(),
                }
            }
        }
    }
    if add.is_null() { return Ok(()) }
    let mut add = canonical("", add)?;
    if let Some(all) = add.as_object_mut() {
        if let Some(meta) = all.shift_remove("_meta") { deep_merge(&mut into["_meta"], &meta) }
        if let Some(Value::Array(new)) = all.shift_remove("dynamic_templates") {
            let mut list = into["dynamic_templates"].take().as_array().cloned().unwrap_or_default();
            let name = |t: &Value| t.as_object().and_then(|o| o.keys().next().cloned());
            for t in new { match list.iter_mut().find(|o| name(o) == name(&t)) { Some(old) => *old = t, None => list.push(t) } }
            into["dynamic_templates"] = json!(list);
        }
    }
    if let Some(all) = add.as_object_mut().and_then(|a| a.shift_remove("runtime")) { put_runtime(into, &all) }
    put(into, &add);
    Ok(())
}
fn deep_merge(into: &mut Value, add: &Value) {
    match (into, add) {
        (Value::Object(a), Value::Object(b)) => for (k, v) in b { deep_merge(a.entry(k.clone()).or_insert(Value::Null), v) },
        (a, b) => *a = b.clone(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Typed { Str(String), Int(i64), Float(f64) }

/// The nearest number that fits in 16 bits, as Lucene rounds it.
pub fn half(v: f64) -> f64 {
    let v = v as f32 as f64;
    if v == 0.0 || !v.is_finite() { return v }
    let step = 2f64.powi((v.abs().log2().floor() as i32).max(-14) - 10);
    let r = (v / step).round_ties_even() * step;
    if r.abs() > 65_504.0 { f64::INFINITY.copysign(v) } else { r }
}
/// Rounds halves up, as Java's `Math.round` does.
fn java_round(v: f64) -> f64 { (v.floor() + if v - v.floor() >= 0.5 { 1.0 } else { 0.0 }).clamp(i64::MIN as f64, i64::MAX as f64) }

impl Precision {
    /// A number as this type keeps it.
    pub fn of(self, n: f64) -> f64 { match self { Precision::Double => n, Precision::Single => n as f32 as f64, Precision::Half => half(n), Precision::Scaled(f) => java_round(n * f) / f } }
}

/// The text of a value, as a keyword or a date has it.
pub fn plain_text(v: &Value) -> Option<String> { match v { Value::String(s) => Some(s.clone()), Value::Number(_) | Value::Bool(_) => Some(v.to_string()), _ => None } }

fn convert(analyzers: &Analyzers, def: &FieldDef, v: &Value) -> Res<Option<Typed>> {
    let bad = |why: &str| EsError::doc(format!("failed to parse field [{}] of type [{}]: {why} {v}", def.path, def.type_name()));
    let as_text = || plain_text(v).ok_or_else(|| bad("not a value:"));
    if let Some((a, dropped)) = &def.counts {
        let (analyzer, s) = (analyzers.get(a)?, as_text()?);
        let words = analyzer.words(&s);
        let mut places: Vec<i32> = words.list.iter().map(|w| w.place).collect();
        places.sort_unstable();
        places.dedup();
        return Ok(Some(Typed::Int(if *dropped { i64::from(words.next) } else { places.len() as i64 })))
    }
    if !def.coerce && v.is_string() && matches!(def.ty, Type::Int { .. } | Type::Unsigned | Type::Float(_)) { return Err(bad("text passed as a number:")) }
    let as_number = || match v { Value::Number(n) => n.as_f64(), Value::String(s) => s.trim().parse::<f64>().ok(), _ => None }.filter(|n| n.is_finite()).ok_or_else(|| bad("not a number:"));
    let date = |formats: &[Format]| plain_text(v).filter(|_| !v.is_boolean()).and_then(|s| dates::parse(&s, formats)).ok_or_else(|| bad("not a date in its format:"));
    Ok(Some(match &def.ty {
        Type::Text { .. } => Typed::Str(as_text()?),
        Type::Binary | Type::Completion { .. } | Type::Shape { .. } | Type::Range(_) | Type::Vector(_) | Type::Features { .. } => return Ok(None),
        Type::Feature { up } => Typed::Float(f64::from(crate::features::kept(crate::features::weight(v, &def.path, "_feature").map_err(|why| bad(&format!("{why};")))?, *up))),
        Type::Point { height } => {
            let p = crate::geo::point(v, *height)?;
            if !p.valid() && (!def.ignore_malformed || p.lat.is_nan() || p.lon.is_nan()) { return Err(bad(&p.off_the_map(&def.path))) }
            Typed::Int(if p.valid() { p } else { p.around() }.code())
        }
        Type::Keyword { ignore_above, normalizer, .. } => {
            let s = as_text()?;
            if s.len() > *ignore_above && s.encode_utf16().count() > *ignore_above { return Ok(None) }
            let s = match normalizer { Some(n) => analyzers.normalize(n, &s), None => s };
            Typed::Str(keyword(def, s)?)
        }
        Type::Flattened { ignore_above, .. } => { let s = as_text()?; if s.encode_utf16().count() > *ignore_above { return Ok(None) } Typed::Str(keyword(def, s)?) }
        Type::Int { min, max, .. } => {
            let exact = v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()));
            let n = match exact { Some(n) => n, None => {
                let f = as_number()?;
                if !def.coerce && f.fract() != 0.0 { return Err(bad("it has a decimal part:")) }
                let f = f.trunc();
                if f < i64::MIN as f64 || f >= i64::MAX as f64 { return Err(bad("out of range:")) }
                f as i64
            } };
            if n < *min || n > *max { return Err(bad("out of range:")) }
            Typed::Int(n)
        }
        Type::Unsigned => {
            let exact = v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()));
            Typed::Int(unsigned(match exact { Some(n) => n, None => { let f = as_number()?; if f.fract() != 0.0 { return Err(bad("it has a decimal part:")) } if !(0.0..18_446_744_073_709_551_616.0).contains(&f) { return Err(bad("out of range:")) } f as u64 } }))
        }
        Type::Float(p) => { let n = p.of(as_number()?); if !n.is_finite() { return Err(bad("out of range:")) } Typed::Float(n) }
        Type::Bool => match v { Value::Bool(b) => Typed::Int(*b as i64), Value::String(s) if s == "true" => Typed::Int(1), Value::String(s) if s == "false" || s.trim().is_empty() => Typed::Int(0), _ => return Err(bad("only [true] or [false] are allowed, not")) },
        Type::Ip => Typed::Str(crate::ip::word(crate::ip::parse(&as_text()?).map_err(|e| bad(&format!("{} Got", e.reason)))?)),
        Type::Date(formats) => Typed::Int(date(formats)?.ms),
        Type::DateNanos(formats) => Typed::Int(date(formats)?.epoch_nanos().ok_or_else(|| bad("a date with nanoseconds must be from 1970 to 2262, not"))?),
    }))
}
/// Lucene has a limit on the length of a word.
pub fn keyword(def: &FieldDef, s: String) -> Res<String> {
    if s.len() > MAX_KEYWORD_BYTES { return Err(EsError::doc(format!("Document contains at least one immense term in field [{}] (whose UTF8 encoding is longer than the max length {MAX_KEYWORD_BYTES})", def.path))) }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn number_types() {
        for (v, want) in [(0.1, 0.0999755859375), (65_504.0, 65_504.0), (1e-8, 0.0), (6e-8, 5.960464477539063e-8), (-2.5, -2.5), (2049.0, 2048.0), (2051.0, 2052.0), (70_000.0, f64::INFINITY)] { assert_eq!(half(v), want, "{v}") }
        assert_eq!([1.005, 1.015, 0.285, -1.005].map(|v| Precision::Scaled(100.0).of(v)), [1.0, 1.01, 0.28, -1.0]);
        assert!(unsigned(5) < unsigned(1 << 63) && signed(unsigned(u64::MAX)) == u64::MAX);
    }
    #[test]
    fn mappings_as_elasticsearch_shows_them() {
        let show = |v: Value| Mapping::create(Some(&v), None).map(|m| m.json).map_err(|e| e.reason);
        assert_eq!(show(json!({"properties": {"a.b": {"type": "keyword", "index": "true", "copy_to": "c"}, "a": {"type": "object", "dynamic": false}, "o": {"properties": {}}}})).unwrap(), json!({"properties": {"a": {"dynamic": "false", "properties": {"b": {"type": "keyword", "copy_to": ["c"]}}}, "o": {"type": "object"}}}));
        for bad in [json!({"properties": {"a..b": {"type": "keyword"}}}), json!({"properties": {"x": {"type": "alias", "path": "y"}}}), json!({"properties": {"t": {"type": "text", "norms": false}}}), json!({"properties": {"n": {"type": "integer", "null_value": "x"}}}), json!({"dynamic_templates": [{"t": {"match": "a", "mapping": {"type": "nope"}}}]}), json!({"properties": {"s": {"type": "scaled_float"}}})] { assert!(show(bad.clone()).is_err(), "{bad}") }
    }
    #[test]
    fn changes() {
        let mut m = Mapping::create(Some(&json!({"properties": {"t": {"type": "text", "fields": {"k": {"type": "keyword"}}}, "f": {"type": "flattened"}, "a": {"type": "alias", "path": "t.k"}}})), None).unwrap();
        assert!(m.merge(&json!({"properties": {"t": {"type": "text", "analyzer": "english"}}})).unwrap_err().reason.contains("Cannot update parameter [analyzer] from [default] to [english]"));
        assert!(m.merge(&json!({"properties": {"t": {"type": "keyword"}}})).unwrap_err().reason.contains("from type [text] to [keyword]"));
        m.merge(&json!({"properties": {"t": {"type": "text", "fields": {"k": {"type": "keyword", "ignore_above": 9}, "z": {"type": "long"}}}}})).unwrap();
        assert_eq!(m.json["properties"]["t"], json!({"type": "text", "fields": {"k": {"type": "keyword", "ignore_above": 9}, "z": {"type": "long"}}}));
        assert_eq!((m.field("a").unwrap().path.as_str(), m.field("f.x.y").unwrap().key.as_deref(), m.field("t.nope").is_none()), ("t.k", Some("x.y"), true));
    }
}
