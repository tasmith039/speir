//! Field mappings, and turning JSON records into Tantivy documents.
//!
//! A Tantivy schema can't change after the index is created, but Elasticsearch adds fields as they appear. So each
//! index gets a pool of spare, numbered fields ("slots") of four kinds, and the mapping says which slot holds which
//! field. When the slots run out, the index is rebuilt with twice as many (see `Index::grow`).
use crate::analysis::{Analyzers, join_values};
use crate::dates::{self, Format};
use crate::error::{EsError, Res};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use tantivy::schema::*;
use tantivy::TantivyDocument;

pub const ID: &str = "_id";
pub const SOURCE: &str = "_source";
pub const VERSION: &str = "_version";
pub const SEQ: &str = "_seq_no";
/// Names of the fields each record has a value for, so `exists` works on every type.
pub const FIELDS: &str = "_field_names";
/// The same limit as Elasticsearch, against records that use data as field names.
const MAX_FIELDS: usize = 1000;
const MAX_KEYWORD_BYTES: usize = 32_766;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Kind { Text, Keyword, Int, Float }
impl Kind {
    const ALL: [Kind; 4] = [Kind::Text, Kind::Keyword, Kind::Int, Kind::Float];
    fn prefix(self) -> char {
        match self { Kind::Text => 't', Kind::Keyword => 'k', Kind::Int => 'i', Kind::Float => 'f' }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Type { Text { analyzer: String, search_analyzer: String, gap: usize }, Keyword { ignore_above: Option<usize> }, Int { name: &'static str, min: i64, max: i64 }, Float { single: bool }, Bool, Date(Vec<Format>) }

#[derive(Clone, Debug)]
pub struct FieldDef {
    pub path: String,
    pub ty: Type,
    /// `None` for `index: false`: the value is returned with the record but can't be searched, sorted or counted.
    pub slot: Option<String>,
    /// The `nested` object the field is in.
    pub nested: Option<String>,
}
/// Slots that aren't fields of their own: which nested object each value came from, and how many objects there are.
/// Field names can't start with an underscore.
fn objects_of(path: &str) -> String { format!("_object:{path}") }
fn count_of(nested: &str) -> String { format!("_objects:{nested}") }
/// Stored with the names of a record's fields when it has this text field, but with no words in it, such as "".
pub fn wordless(path: &str) -> String { format!("_wordless:{path}") }
impl FieldDef {
    pub fn kind(&self) -> Kind {
        match self.ty { Type::Text { .. } => Kind::Text, Type::Keyword { .. } => Kind::Keyword, Type::Float { .. } => Kind::Float, _ => Kind::Int }
    }
    pub fn type_name(&self) -> &'static str {
        match &self.ty { Type::Text { .. } => "text", Type::Keyword { .. } => "keyword", Type::Int { name, .. } => name, Type::Float { single: true } => "float", Type::Float { .. } => "double", Type::Bool => "boolean", Type::Date(_) => "date" }
    }
    pub fn slot(&self) -> Res<&str> {
        self.slot.as_deref().ok_or_else(|| EsError::bad(format!("Cannot search on field [{}] since it is not indexed.", self.path)))
    }
    /// The slot, for uses that read values back: sorting and aggregations.
    pub fn column(&self) -> Res<&str> {
        if let Some(n) = &self.nested { return Err(EsError::unsupported(format!("sorting or aggregating on [{}], inside the nested field [{n}]", self.path))) }
        if self.kind() == Kind::Text {
            return Err(EsError::bad(format!("Text fields are not optimised for operations that require per-document field data like aggregations and sorting. Please use a keyword field instead of [{}].", self.path)));
        }
        self.slot()
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Dynamic { True, False, Strict }

#[derive(Clone)]
pub struct Mapping {
    /// The mapping as Elasticsearch would return it.
    pub json: Value,
    pub settings: Value,
    pub fields: BTreeMap<String, FieldDef>,
    slots: BTreeMap<String, String>,
    pool: BTreeMap<char, usize>,
    pub analyzers: Analyzers,
}

fn supported_params(ty: &str) -> &'static [&'static str] {
    match ty {
        "text" => &["type", "analyzer", "search_analyzer", "position_increment_gap", "fields", "index"],
        "keyword" => &["type", "ignore_above", "index", "fields"],
        "date" => &["type", "format", "index", "fields"],
        _ => &["type", "index", "fields"],
    }
}

fn parse_type(path: &str, def: &Value, analyzers: &Analyzers) -> Res<Type> {
    let ty = def["type"].as_str().ok_or_else(|| EsError::mapping(format!("No type specified for field [{path}]")))?;
    let int = |name, min, max| Type::Int { name, min, max };
    let out = match ty {
        "text" => {
            let analyzer = def["analyzer"].as_str().unwrap_or("standard").to_string();
            let search_analyzer = def["search_analyzer"].as_str().unwrap_or(&analyzer).to_string();
            analyzers.get(&analyzer)?;
            analyzers.get(&search_analyzer)?;
            let gap = def.get("position_increment_gap").map_or(Ok(100), |g| g.as_u64().filter(|g| *g < 1_000_000).ok_or_else(|| EsError::mapping(format!("bad [position_increment_gap] on [{path}]"))))? as usize;
            Type::Text { analyzer, search_analyzer, gap }
        }
        "keyword" => Type::Keyword { ignore_above: def.get("ignore_above").map(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()).ok_or_else(|| EsError::mapping(format!("[ignore_above] must be a positive number on [{path}], got [{v}]")))).transpose()?.map(|n| n as usize) },
        "long" => int("long", i64::MIN, i64::MAX),
        "integer" => int("integer", i32::MIN as i64, i32::MAX as i64),
        "short" => int("short", i16::MIN as i64, i16::MAX as i64),
        "byte" => int("byte", i8::MIN as i64, i8::MAX as i64),
        "float" => Type::Float { single: true },
        "double" => Type::Float { single: false },
        "boolean" => Type::Bool,
        "date" => Type::Date(dates::parse_formats(def["format"].as_str())?),
        _ => return Err(EsError::mapping(format!("Speir doesn't support field type [{ty}], used by [{path}]; it has text, keyword, long, integer, short, byte, double, float, boolean, date, object and nested"))),
    };
    for key in def.as_object().unwrap().keys() {
        if !supported_params(ty).contains(&key.as_str()) {
            return Err(EsError::mapping(format!("Speir doesn't support parameter [{key}] on [{ty}] field [{path}]")));
        }
    }
    Ok(out)
}

fn dynamic_of(def: &Value, inherited: Dynamic) -> Res<Dynamic> {
    Ok(match def.get("dynamic") {
        None => inherited,
        Some(Value::Bool(true)) => Dynamic::True,
        Some(Value::Bool(false)) => Dynamic::False,
        Some(Value::String(s)) if s == "true" => Dynamic::True,
        Some(Value::String(s)) if s == "false" => Dynamic::False,
        Some(Value::String(s)) if s == "strict" => Dynamic::Strict,
        Some(o) => return Err(EsError::mapping(format!("Speir doesn't support [dynamic: {o}]"))),
    })
}

impl Mapping {
    pub fn create(mappings: Option<&Value>, settings: Option<&Value>) -> Res<Self> {
        let settings = normalise_settings(settings)?;
        let mut m = Mapping { json: json!({}), analyzers: Analyzers::from_settings(settings.get("analysis"))?, settings, fields: BTreeMap::new(), slots: BTreeMap::new(), pool: BTreeMap::new() };
        let given = mappings.filter(|v| !v.is_null()).cloned().unwrap_or(json!({}));
        m.merge(&given)?;
        // Spare slots for fields that turn up later.
        for (kind, spare) in Kind::ALL.iter().zip([12, 20, 12, 8]) {
            m.pool.insert(kind.prefix(), m.used(kind.prefix()) + spare);
        }
        Ok(m)
    }

    pub fn load(meta: &Value) -> Res<Self> {
        let map = |k: &str| meta[k].as_object().cloned().unwrap_or_default();
        let mut m = Mapping {
            json: json!({}), analyzers: Analyzers::from_settings(meta["settings"].get("analysis"))?, settings: meta["settings"].clone(), fields: BTreeMap::new(),
            slots: map("slots").into_iter().map(|(k, v)| (k, v.as_str().unwrap_or_default().to_string())).collect(),
            pool: map("pool").into_iter().map(|(k, v)| (k.chars().next().unwrap_or('?'), v.as_u64().unwrap_or(0) as usize)).collect(),
        };
        m.merge(&meta["mappings"])?;
        Ok(m)
    }
    pub fn save(&self) -> Value {
        json!({"format": 1, "settings": self.settings, "mappings": self.json, "slots": self.slots, "pool": self.pool.iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<Map<_, _>>()})
    }

    fn used(&self, kind: char) -> usize { self.slots.values().filter(|s| s.starts_with(kind)).count() }

    /// Add fields. Changing an existing field's type is an error, as in Elasticsearch.
    /// Returns whether the slots ran out, so the index needs rebuilding with the new, larger pool.
    pub fn merge(&mut self, add: &Value) -> Res<bool> {
        let mut merged = self.json.clone();
        merge_json(&mut merged, add);
        let mut found = vec![];
        collect(&merged, "", None, &self.analyzers, &mut |def| { found.push(def); Ok(()) })?;
        let (mut fields, mut slots) = (BTreeMap::new(), self.slots.clone());
        for mut def in found {
            if let Some(old) = self.fields.get(&def.path) && (old.ty != def.ty || old.slot.is_some() != def.slot.is_some() || old.nested != def.nested) {
                return Err(EsError::bad(format!("mapper [{}] cannot be changed from type [{}] to [{}]", def.path, old.type_name(), def.type_name())));
            }
            let mut slot = |name: String, kind: char| {
                let n = slots.values().filter(|s| s.starts_with(kind)).count();
                slots.entry(name).or_insert_with(|| format!("{kind}{n}")).clone()
            };
            if def.slot.is_some() { def.slot = Some(slot(def.path.clone(), def.kind().prefix())) }
            if let Some(nested) = &def.nested { slot(objects_of(&def.path), 'i'); slot(count_of(nested), 'i'); }
            fields.insert(def.path.clone(), def);
        }
        if fields.len() > MAX_FIELDS && fields.len() > self.fields.len() {
            return Err(EsError::bad(format!("Limit of total fields [{MAX_FIELDS}] has been exceeded while adding new fields; set \"dynamic\": false on objects whose keys are data")));
        }
        (self.json, self.fields, self.slots) = (merged, fields, slots);
        let full = self.pool.iter().any(|(kind, room)| self.used(*kind) > *room);
        if full {
            let counts: Vec<_> = self.pool.iter().map(|(kind, room)| (*kind, (room * 2).max(self.used(*kind) + 8))).collect();
            self.pool.extend(counts);
        }
        Ok(full)
    }

    /// The processor that every record saved to this index goes through, unless the request names another.
    pub fn default_pipeline(&self) -> Option<&str> { self.settings["default_pipeline"].as_str().filter(|p| *p != "_none") }

    pub fn schema(&self) -> Schema {
        let mut b = Schema::builder();
        let raw = TextFieldIndexing::default().set_tokenizer("raw").set_index_option(IndexRecordOption::Basic).set_fieldnorms(false);
        let keyword = TextOptions::default().set_indexing_options(raw);
        b.add_text_field(ID, keyword.clone().set_stored());
        b.add_text_field(FIELDS, keyword.clone());
        b.add_bytes_field(SOURCE, BytesOptions::default().set_stored());
        b.add_u64_field(VERSION, FAST);
        b.add_u64_field(SEQ, FAST);
        for (kind, n) in &self.pool {
            for i in 0..*n {
                let name = format!("{kind}{i}");
                match kind {
                    't' => b.add_text_field(&name, TextOptions::default().set_indexing_options(TextFieldIndexing::default().set_tokenizer(&name).set_index_option(IndexRecordOption::WithFreqsAndPositions))),
                    'k' => b.add_text_field(&name, keyword.clone().set_fast(None)),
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
            manager.register(&format!("t{i}"), self.analyzers.for_lists("standard", 100)?);
        }
        for f in self.fields.values() {
            if let (Type::Text { analyzer, gap, .. }, Some(slot)) = (&f.ty, &f.slot) {
                manager.register(slot, self.analyzers.for_lists(analyzer, *gap)?);
            }
        }
        Ok(())
    }
    pub fn uses_special_analyzers(&self) -> bool {
        self.fields.values().any(|f| matches!(&f.ty, Type::Text { analyzer, gap, .. } if analyzer != "standard" || *gap != 100))
    }

    pub fn field(&self, path: &str) -> Option<&FieldDef> {
        self.fields.get(path)
    }
    pub fn fields(&self) -> impl Iterator<Item = &FieldDef> { self.fields.values() }
    /// Whether a path is a `nested` field.
    pub fn is_nested(&self, path: &str) -> bool { path.split('.').fold(&self.json, |node, part| &node["properties"][part])["type"] == "nested" }
    /// The slot that says which nested object each value of a field came from.
    pub fn objects_slot(&self, f: &FieldDef) -> Option<&str> { self.slots.get(&objects_of(&f.path)).map(String::as_str) }
    /// The slot with the number of nested objects. `None` when the nested field has no fields yet.
    pub fn count_slot(&self, nested: &str) -> Option<&str> { self.slots.get(&count_of(nested)).map(String::as_str) }

    /// Parse a record. When it has fields the mapping doesn't, the second value is the mapping to add first.
    pub fn document(&self, schema: &Schema, id: &str, source: &Value) -> Res<(TantivyDocument, Option<Value>)> {
        let Some(obj) = source.as_object() else { return Err(EsError::doc("the record must be a JSON object")) };
        let mut p = DocParser { m: self, schema, doc: TantivyDocument::new(), names: Default::default(), new: json!({}), texts: Default::default(), object: None, counts: Default::default() };
        p.object(obj, "", &self.json, dynamic_of(&self.json, Dynamic::True)?)?;
        for (path, values) in &p.texts {
            let def = &self.fields[*path];
            if let Type::Text { analyzer, .. } = &def.ty && def.nested.is_none() && !self.analyzers.any_words(analyzer, values)? { p.names.insert(wordless(path)); }
            p.doc.add_text(schema.get_field(def.slot()?)?, if let [one] = values.as_slice() { one.clone() } else { join_values(values) });
        }
        for (nested, n) in &p.counts { if let Some(slot) = self.count_slot(nested) { p.doc.add_i64(schema.get_field(slot)?, *n) } }
        let names = schema.get_field(FIELDS)?;
        for n in &p.names { p.doc.add_text(names, n) }
        p.doc.add_text(schema.get_field(ID)?, id);
        let new = p.new.get("properties").is_some().then_some(p.new);
        Ok((p.doc, new))
    }
}

pub fn normalise_settings(settings: Option<&Value>) -> Res<Value> {
    let mut out = Map::new();
    let Some(s) = settings.filter(|s| !s.is_null()) else { return Ok(json!({})) };
    let s = s.as_object().ok_or_else(|| EsError::bad("[settings] must be an object"))?;
    let nested = s.get("index").and_then(Value::as_object).into_iter().flatten();
    for (k, v) in s.iter().filter(|(k, _)| *k != "index").chain(nested) {
        let k = k.strip_prefix("index.").unwrap_or(k);
        match k {
            // Accepted because every Elasticsearch app sends them; there is always one shard and no replica.
            "number_of_shards" | "number_of_replicas" | "refresh_interval" | "analysis" => { out.insert(k.into(), v.clone()); }
            "default_pipeline" if v.is_string() || v.is_null() => { out.insert(k.into(), v.clone()); }
            _ => return Err(EsError::bad(format!("Speir doesn't support index setting [{k}]"))),
        }
    }
    Ok(Value::Object(out))
}

fn merge_json(into: &mut Value, add: &Value) {
    match (into, add) {
        (Value::Object(a), Value::Object(b)) => for (k, v) in b { merge_json(a.entry(k.clone()).or_insert(Value::Null), v) },
        (a, b) => *a = b.clone(),
    }
}

/// Visit every leaf field (and multi-field) in a mapping, checking it as we go.
fn collect(node: &Value, path: &str, nested: Option<&str>, analyzers: &Analyzers, visit: &mut dyn FnMut(FieldDef) -> Res<()>) -> Res<()> {
    let obj = node.as_object().ok_or_else(|| EsError::mapping(format!("expected an object for [{path}]")))?;
    for key in obj.keys() {
        if !["properties", "dynamic", "type", "enabled"].contains(&key.as_str()) {
            return Err(EsError::mapping(format!("Speir doesn't support [{key}] in the mapping{}", if path.is_empty() { String::new() } else { format!(" of [{path}]") })));
        }
    }
    dynamic_of(node, Dynamic::True)?;
    let Some(props) = node.get("properties") else { return Ok(()) };
    for (name, def) in props.as_object().ok_or_else(|| EsError::mapping("[properties] must be an object"))? {
        if name.is_empty() || name.contains('.') || name.starts_with('_') {
            return Err(if name.starts_with('_') { EsError::unsupported(format!("field names that start with _ ([{name}])")) } else if name.split('.').all(|part| !part.is_empty()) { EsError::unsupported(format!("dots in the name of a field in the mapping ([{name}]); use [properties]")) } else { EsError::mapping(format!("invalid field name [{name}]")) });
        }
        let full = if path.is_empty() { name.clone() } else { format!("{path}.{name}") };
        let def_obj = def.as_object().ok_or_else(|| EsError::mapping(format!("expected an object for [{full}]")))?;
        if def["type"] == "nested" {
            if nested.is_some() { return Err(EsError::mapping(format!("Speir doesn't support a nested field inside another, as [{full}] is"))) }
            if def_obj.contains_key("enabled") { return Err(EsError::mapping(format!("unknown parameter [enabled] on mapper [{full}] of type [nested]"))) }
            collect(def, &full, Some(&full), analyzers, visit)?;
            continue;
        }
        if def.get("properties").is_some() || def["type"] == "object" || (def_obj.contains_key("enabled") && !def_obj.contains_key("type")) {
            if def.get("type").is_some_and(|t| t != "object") {
                return Err(EsError::mapping(format!("Speir doesn't support field type {} (with sub-fields), used by [{full}]", def["type"])));
            }
            if def["enabled"] != false { collect(def, &full, nested, analyzers, visit)? }
            continue;
        }
        let add = |path: &str, def: &Value, visit: &mut dyn FnMut(FieldDef) -> Res<()>| {
            let ty = parse_type(path, def, analyzers)?;
            visit(FieldDef { path: path.into(), ty, slot: (def["index"] != false).then(String::new), nested: nested.map(str::to_string) })
        };
        add(&full, def, visit)?;
        for (sub, sub_def) in def["fields"].as_object().into_iter().flatten() {
            if sub_def.get("fields").is_some() { return Err(EsError::mapping(format!("[fields] can't be nested in [{full}.{sub}]"))) }
            add(&format!("{full}.{sub}"), sub_def, visit)?;
        }
    }
    Ok(())
}

struct DocParser<'a> {
    m: &'a Mapping,
    schema: &'a Schema,
    doc: TantivyDocument,
    names: std::collections::BTreeSet<String>,
    new: Value,
    /// Values of text fields, by path.
    texts: BTreeMap<&'a str, Vec<String>>,
    /// The nested object being read, and how many there were of each.
    object: Option<i64>,
    counts: BTreeMap<String, i64>,
}

impl<'a> DocParser<'a> {
    fn object(&mut self, obj: &Map<String, Value>, path: &str, node: &Value, dynamic: Dynamic) -> Res<()> {
        for (key, value) in obj {
            // "a.b": 1 means the same as "a": {"b": 1}
            if let Some((head, rest)) = key.split_once('.') {
                if head.is_empty() || rest.is_empty() { return Err(EsError::doc(format!("field name [{key}] has an empty part"))) }
                let inner = json!({ rest: value });
                self.member(head, &inner, path, node, dynamic)?;
            } else {
                if key.is_empty() { return Err(EsError::doc("field name cannot be an empty string")) }
                self.member(key, value, path, node, dynamic)?;
            }
        }
        Ok(())
    }

    fn member(&mut self, key: &str, value: &Value, path: &str, node: &Value, dynamic: Dynamic) -> Res<()> {
        let full = if path.is_empty() { key.to_string() } else { format!("{path}.{key}") };
        let child = &node["properties"][key];
        match value {
            Value::Null => Ok(()),
            Value::Array(items) => items.iter().try_for_each(|v| self.member(key, v, path, node, dynamic)),
            Value::Object(o) => {
                if self.m.fields.contains_key(&full) { return Err(EsError::doc(format!("failed to parse field [{full}] of type [{}]: got an object", self.m.fields[&full].type_name()))) }
                if child["enabled"] == false { return Ok(()) }
                if child.is_null() {
                    match dynamic {
                        Dynamic::False => return Ok(()),
                        Dynamic::Strict => return Err(strict(&full, path)),
                        Dynamic::True if key.starts_with('_') => return Err(EsError::doc(format!("invalid field name [{full}]"))),
                        Dynamic::True => {}
                    }
                }
                if child["type"] == "nested" {
                    let n = self.counts.entry(full.clone()).or_insert(0);
                    self.object = Some(*n);
                    *n += 1;
                    self.object(o, &full, child, dynamic_of(child, dynamic)?)?;
                    self.object = None;
                    return Ok(());
                }
                let before = self.names.len();
                self.object(o, &full, child, dynamic_of(child, dynamic)?)?;
                if self.names.len() > before { self.names.insert(full); }
                Ok(())
            }
            leaf => {
                if child["enabled"] == false { return Ok(()) }
                if self.m.fields.contains_key(&full) { return self.leaf_and_multi_fields(&full, child, leaf) }
                if child.is_object() { return Err(EsError::doc(format!("object mapping for [{full}] tried to parse field as object, but found a concrete value"))) }
                match dynamic {
                    Dynamic::False => Ok(()),
                    Dynamic::Strict => Err(strict(&full, path)),
                    Dynamic::True => self.guess(&full, leaf),
                }
            }
        }
    }

    /// Elasticsearch's default dynamic mapping. The caller adds it and parses the record again.
    fn guess(&mut self, full: &str, v: &Value) -> Res<()> {
        let def = match v {
            Value::Bool(_) => json!({"type": "boolean"}),
            Value::Number(n) if n.is_f64() => json!({"type": "float"}),
            Value::Number(_) => json!({"type": "long"}),
            Value::String(s) if s.contains(['-', ':', '/']) && dates::parse_iso(s).is_some() => json!({"type": "date"}),
            _ => json!({"type": "text", "fields": {"keyword": {"type": "keyword", "ignore_above": 256}}}),
        };
        let mut node = &mut self.new;
        for part in full.split('.') {
            if part.is_empty() || part.starts_with('_') { return Err(EsError::doc(format!("invalid field name [{full}]"))) }
            node = &mut node["properties"][part];
        }
        // The first value in the record decides the type.
        if node.is_null() { *node = def }
        Ok(())
    }

    fn leaf_and_multi_fields(&mut self, path: &str, node: &Value, v: &Value) -> Res<()> {
        self.leaf(path, v)?;
        for sub in node["fields"].as_object().into_iter().flat_map(|f| f.keys()) { self.leaf(&format!("{path}.{sub}"), v)? }
        Ok(())
    }

    fn leaf(&mut self, path: &str, v: &Value) -> Res<()> {
        let m: &'a Mapping = self.m;
        let def = &m.fields[path];
        let Some(value) = convert(def, v)? else { return Ok(()) };
        let Some(slot) = &def.slot else { return Ok(()) };
        let f = self.schema.get_field(slot)?;
        match value {
            Typed::Str(s) if def.kind() == Kind::Text => self.texts.entry(&def.path).or_default().push(s),
            Typed::Str(s) => self.doc.add_text(f, s),
            Typed::Int(n) => self.doc.add_i64(f, n),
            Typed::Float(n) => self.doc.add_f64(f, n),
        }
        match (self.object, m.objects_slot(def)) {
            (Some(n), Some(objects)) => self.doc.add_i64(self.schema.get_field(objects)?, n),
            _ => { self.names.insert(path.into()); }
        }
        Ok(())
    }
}

fn strict(full: &str, parent: &str) -> EsError {
    let parent = if parent.is_empty() { "_doc" } else { parent };
    EsError::new(400, "strict_dynamic_mapping_exception", format!("mapping set to strict, dynamic introduction of [{full}] within [{parent}] is not allowed"))
}

#[derive(Debug, Clone, PartialEq)]
pub enum Typed { Str(String), Int(i64), Float(f64) }

/// A JSON value as the field's type. `None` means "don't index it" (an over-long keyword).
pub fn convert(def: &FieldDef, v: &Value) -> Res<Option<Typed>> {
    let bad = |why: &str| EsError::doc(format!("failed to parse field [{}] of type [{}]: {why} {v}", def.path, def.type_name()));
    let as_text = || match v { Value::String(s) => Ok(s.clone()), Value::Number(_) | Value::Bool(_) => Ok(v.to_string()), _ => Err(bad("not a value:")) };
    let as_number = || match v { Value::Number(n) => n.as_f64(), Value::String(s) => s.trim().parse::<f64>().ok(), _ => None }.filter(|n| n.is_finite()).ok_or_else(|| bad("not a number:"));
    Ok(Some(match &def.ty {
        Type::Text { .. } => Typed::Str(as_text()?),
        Type::Keyword { ignore_above } => {
            let s = as_text()?;
            if ignore_above.is_some_and(|n| s.chars().count() > n) { return Ok(None) }
            if s.len() > MAX_KEYWORD_BYTES { return Err(EsError::doc(format!("Document contains at least one immense term in field [{}] (whose UTF8 encoding is longer than the max length {MAX_KEYWORD_BYTES})", def.path))) }
            Typed::Str(s)
        }
        Type::Int { min, max, .. } => {
            let exact = v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()));
            let n = match exact { Some(n) => n, None => {
                let f = as_number()?.trunc();
                if f < i64::MIN as f64 || f >= i64::MAX as f64 { return Err(bad("out of range:")) }
                f as i64
            } };
            if n < *min || n > *max { return Err(bad("out of range:")) }
            Typed::Int(n)
        }
        Type::Float { single } => { let n = as_number()?; Typed::Float(if *single { n as f32 as f64 } else { n }) }
        Type::Bool => match v { Value::Bool(b) => Typed::Int(*b as i64), Value::String(s) if s == "true" => Typed::Int(1), Value::String(s) if s == "false" || s.is_empty() => Typed::Int(0), _ => return Err(bad("only [true] or [false] are allowed, not")) },
        Type::Date(formats) => match v {
            Value::Number(n) if n.is_i64() && formats.contains(&Format::EpochMillis) => Typed::Int(n.as_i64().unwrap()),
            Value::Number(n) if n.is_i64() && formats.contains(&Format::EpochSecond) => Typed::Int(n.as_i64().unwrap().checked_mul(1000).ok_or_else(|| bad("out of range:"))?),
            Value::String(s) => Typed::Int(dates::parse(s, formats).ok_or_else(|| bad("not a date:"))?.0),
            _ => return Err(bad("not a date:")),
        },
    }))
}
