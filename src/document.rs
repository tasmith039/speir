//! Turning a JSON record into a Tantivy document, and working out the mapping of fields it's the first to have.
use crate::analysis::join_values;
use crate::dates;
use crate::error::{EsError, Res};
use crate::features;
use crate::mapping::*;
use crate::scripts::records::Unsaved;
use crate::vectors::{Element, Space, Wrong};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;
use tantivy::TantivyDocument;
use tantivy::schema::Schema;

impl Mapping {
    /// Parse a record. When it has fields the mapping doesn't, the second value is what to add to the mapping before
    /// parsing it again.
    pub fn document(self: &Arc<Self>, schema: &Schema, id: &str, routing: Option<&str>, source: &Value) -> Res<(TantivyDocument, Option<Value>)> { self.parsed(schema, id, routing, source, false) }
    /// The same for a record that was accepted before. Fields may since have been told to copy what it has to others that can't take it.
    pub fn accepted(self: &Arc<Self>, schema: &Schema, id: &str, routing: Option<&str>, source: &Value) -> Res<TantivyDocument> { Ok(self.parsed(schema, id, routing, source, true)?.0) }
    fn parsed(self: &Arc<Self>, schema: &Schema, id: &str, routing: Option<&str>, source: &Value, before: bool) -> Res<(TantivyDocument, Option<Value>)> {
        let Some(obj) = source.as_object() else { return Err(EsError::doc("the record must be a JSON object")) };
        if obj.contains_key("_doc_count") { return Err(EsError::unsupported("[_doc_count] in a record")) }
        if let Some(k) = obj.keys().find(|k| METADATA.contains(&k.as_str())) { return Err(EsError::doc(format!("Field [{k}] is a metadata field and cannot be added inside a document. Use the index API request parameters."))) }
        let mut p = Parser { m: self, schema, doc: TantivyDocument::new(), names: Default::default(), new: json!({}), texts: Default::default(), within: Default::default(), words: Default::default(), object: None, around: vec![], counts: Default::default(), in_lists: 0, ignored: Default::default(), id, once: Default::default(), weights: Default::default(), before: before.then_some(source) };
        p.object(obj, "", &self.json, dynamic_of(&self.json, Dynamic::True)?)?;
        for (path, values) in &p.texts {
            let def = self.own(path).expect("texts are of mapped fields");
            if let Type::Text { analyzer, .. } = &def.ty && !self.analyzers.any_words(analyzer, values)? { p.names.insert(wordless(path)); }
            p.doc.add_text(schema.get_field(def.slot()?)?, if let [one] = values.as_slice() { one.clone() } else { join_values(values) });
            if let Some(slot) = def.words_slot() { let a = self.analyzers.for_storing(def.analyzer())?; p.words.entry(slot.into()).or_default().extend(values.iter().flat_map(|v| crate::analysis::tokens(&a, v)).map(|t| t.text)) }
            if let Some(l) = &def.lengths { p.doc.add_text(schema.get_field(l)?, "") }
        }
        for (path, objects) in std::mem::take(&mut p.within) {
            let def = self.own(&path).expect("texts are of mapped fields");
            let (Type::Text { analyzer, gap, .. }, Some(slot), [side]) = (&def.ty, &def.slot, &def.sides[..]) else { continue };
            // A script in it may fail.
            if self.analyzers.get(analyzer)?.scripts() { for (_, values) in &objects { self.analyzers.any_words(analyzer, values)?; } }
            let texts: Vec<String> = objects.into_iter().map(|(_, values)| join_values(&values)).collect();
            let (text, spans) = crate::within::written(&mut self.analyzers.for_lists(analyzer, *gap, None)?, &texts);
            if !text.tokens.is_empty() { p.doc.add_pre_tokenized_text(schema.get_field(slot)?, text) }
            for s in spans { p.doc.add_i64(schema.get_field(side)?, s) }
        }
        if self.fields().any(|f| f.filled.is_some()) { p.fill(self, source)? }
        for (slot, words) in &p.words { let f = schema.get_field(slot)?; for w in words { p.doc.add_text(f, w) } }
        for (path, (_, words)) in std::mem::take(&mut p.weights) {
            let def = self.own(&path).expect("weights are of mapped fields");
            if words.is_empty() { if def.nested.is_none() { p.names.insert(wordless(&path)); } } else { p.doc.add_pre_tokenized_text(schema.get_field(def.slot()?)?, features::written(words)) }
        }
        for (nested, n) in &p.counts { if let Some(slot) = self.count_slot(nested) { p.doc.add_i64(schema.get_field(slot)?, *n) } }
        if !p.ignored.is_empty() { p.names.insert(IGNORED.into()); }
        for n in &p.ignored { p.doc.add_text(schema.get_field(IGNORED)?, n) }
        if let Some(r) = routing { p.names.insert(ROUTING.into()); p.doc.add_text(schema.get_field(ROUTING)?, r) }
        let names = schema.get_field(FIELDS)?;
        for n in &p.names { p.doc.add_text(names, n) }
        p.doc.add_text(schema.get_field(ID)?, id);
        let new = (p.new.get("properties").is_some() || p.new.get("runtime").is_some()).then_some(p.new);
        Ok((p.doc, new))
    }

    /// Whether new fields may be added to an object, which may not be mapped itself yet.
    fn dynamic_in(&self, path: &str) -> Res<Dynamic> {
        let (mut node, mut dynamic) = (&self.json, dynamic_of(&self.json, Dynamic::True)?);
        for part in path.split('.') { node = &node["properties"][part]; dynamic = dynamic_of(node, dynamic)?; }
        Ok(dynamic)
    }
}

struct Parser<'a> {
    m: &'a Mapping,
    schema: &'a Schema,
    doc: TantivyDocument,
    names: BTreeSet<String>,
    new: Value,
    /// Values of text fields, by path.
    texts: BTreeMap<String, Vec<String>>,
    /// The same for those in nested objects, with the number of the object.
    within: BTreeMap<String, Vec<(i64, Vec<String>)>>,
    /// Values of keyword fields, by slot. As in Lucene, the same one twice counts once.
    words: BTreeMap<String, BTreeSet<String>>,
    /// The nested object being read: its field and number. And how many there were of each.
    object: Option<(String, i64)>,
    /// The ones around that one, from the outside in.
    around: Vec<(String, i64)>,
    counts: BTreeMap<String, i64>,
    /// How many objects there were in lists.
    in_lists: usize,
    /// Fields with a value that was left out.
    ignored: BTreeSet<String>,
    id: &'a str,
    /// Fields that can only have one value, by path and object, once they have it.
    once: BTreeSet<(String, Option<i64>)>,
    /// How many objects have a field with weights, and each word with which of those it's in, by path.
    weights: BTreeMap<String, (u32, Vec<(String, u32, f32)>)>,
    /// The record, if it was accepted before.
    before: Option<&'a Value>,
}

fn join(path: &str, key: &str) -> String { if path.is_empty() { key.to_string() } else { format!("{path}.{key}") } }

impl Parser<'_> {
    fn object(&mut self, obj: &Map<String, Value>, path: &str, node: &Value, dynamic: Dynamic) -> Res<()> {
        for (key, value) in obj {
            // "a.b": 1 means the same as "a": {"b": 1}
            if let Some((head, rest)) = key.split_once('.') {
                if key.split('.').any(str::is_empty) { return Err(EsError::doc(format!("field name [{key}] contains only whitespace or has an empty part"))) }
                let inner = json!({ rest: value });
                self.member(head, &inner, path, node, dynamic)?;
            } else {
                if key.trim().is_empty() { return Err(EsError::doc("field name cannot be an empty string")) }
                self.member(key, value, path, node, dynamic)?;
            }
        }
        Ok(())
    }

    fn member(&mut self, key: &str, value: &Value, path: &str, node: &Value, dynamic: Dynamic) -> Res<()> {
        let full = join(path, key);
        let child = &node["properties"][key];
        if child["enabled"] == false { return Ok(()) }
        // What's in a runtime field stays in the record alone, and nothing is said about it here.
        let made = child.is_null() && self.m.makes(&full);
        if made && !value.is_object() && !value.is_array() { return Ok(()) }
        if let Some(def) = self.m.own(&full).filter(|d| d.filled.is_some()) {
            if self.before.is_some() || value.as_array().is_some_and(Vec::is_empty) && !matches!(def.ty, Type::Point { .. }) { return Ok(()) }
            return Err(self.only_filled(def))
        }
        if let Some(def) = self.m.own(&full) { match def.ty { Type::Completion { .. } => return self.leaf(def, value), Type::Point { height } => return self.points(def, value, height), Type::Vector(space) => return self.vector(def, space, value), _ => {} } }
        if let Value::Array(items) = value && child.is_null() && !made && dynamic == Dynamic::True && self.is_vector(&full, items) { let n = numbers(items).count(); return self.add(&full, json!({"type": "dense_vector", "dims": n})) }
        if let Value::Array(items) = value {
            self.in_lists += items.iter().filter(|v| v.is_object()).count();
            let most = self.m.limit("mapping.array_objects.limit");
            if self.before.is_none() && self.in_lists > most { return Err(EsError::doc(format!("The total number of objects across all arrays has exceeded the allowed limit of [{most}]. This limit can be set by changing the [index.mapping.array_objects.limit] index level setting."))) }
        }
        if child.is_null() && !made && dynamic != Dynamic::False && self.m.is_on("mapping.field_name_length.ignore_dynamic_beyond_limit") && key.encode_utf16().count() > self.m.limit("mapping.field_name_length.limit") { self.ignored.insert(full); return Ok(()) }
        if let Value::Array(items) = value { return items.iter().try_for_each(|v| self.member(key, v, path, node, dynamic)) }
        let m = self.m;
        if let Some(def) = m.own(&full) {
            return match (&def.ty, value) {
                (Type::Flattened { .. }, _) => self.flattened(def, value),
                (Type::Binary, _) if !(def.doc_values || def.stored) || value.is_null() => Ok(()),
                (Type::Binary, _) => if crate::fields::bytes_of(value).is_some() { self.present(def) } else { Err(EsError::doc(format!("failed to parse field [{full}] of type [binary]: not in base64: {value}"))) },
                (Type::Range(span), _) => self.range(def, span, value),
                (Type::Shape { .. }, _) => self.shape(def, value),
                (Type::Features { sparse, up }, _) => self.weigh(def, *sparse, *up, value),
                (_, Value::Object(_)) => Err(EsError::doc(format!("failed to parse field [{full}] of type [{}] in document: got an object", def.type_name()))),
                _ => self.leaf_and_copies(def, value),
            };
        }
        if child["type"] == "alias" { return if value.is_null() { Ok(()) } else { Err(EsError::doc(format!("Cannot write to a field alias [{full}]."))) } }
        match value {
            Value::Null => Ok(()),
            Value::Object(o) => {
                if child.is_null() {
                    match dynamic {
                        Dynamic::False => return Ok(()),
                        Dynamic::Strict => return Err(strict(&full, path)),
                        // Only what's in it becomes a field.
                        Dynamic::Runtime => {}
                        Dynamic::True => match m.template(&full, "object", "object") {
                            // What's in it depends on what it is, so that's for the next time around.
                            Some((def, _)) => { self.add(&full, def)?; return Ok(()) }
                            None => self.add(&full, json!({"type": "object"}))?,
                        },
                    }
                }
                let dynamic = dynamic_of(child, dynamic)?;
                if child["type"] == "nested" {
                    let most = self.m.limit("mapping.nested_objects.limit") as i64;
                    if self.before.is_none() && self.counts.values().sum::<i64>() >= most { return Err(EsError::doc(format!("The number of nested documents has exceeded the allowed limit of [{most}]. This limit can be set by changing the [index.mapping.nested_objects.limit] index level setting."))) }
                    let n = self.counts.entry(full.clone()).or_insert(0);
                    let around = self.object.replace((full.clone(), *n));
                    *n += 1;
                    if let Some(a) = around {
                        if let Some(slot) = self.m.around_slot(&full) { self.doc.add_i64(self.schema.get_field(slot)?, a.1) }
                        self.around.push(a);
                    }
                    self.object(o, &full, child, dynamic)?;
                    self.object = self.around.pop();
                    return Ok(());
                }
                let before = self.names.len();
                self.object(o, &full, child, dynamic)?;
                if self.names.len() > before { self.names.insert(full); }
                Ok(())
            }
            leaf => {
                if child.is_object() { return Err(EsError::doc(format!("object mapping for [{full}] tried to parse field [{key}] as object, but found a concrete value"))) }
                match dynamic {
                    Dynamic::False => Ok(()),
                    Dynamic::Strict => Err(strict(&full, path)),
                    Dynamic::True | Dynamic::Runtime => self.guess(&full, leaf, dynamic == Dynamic::Runtime),
                }
            }
        }
    }

    /// Elasticsearch's default dynamic mapping, and the index's own templates for it.
    fn guess(&mut self, full: &str, v: &Value, runtime: bool) -> Res<()> {
        let json = &self.m.json;
        let on = |k: &str, default: bool| json[k].as_bool().unwrap_or(default);
        let (kind, default) = match v {
            Value::Bool(_) => ("boolean", json!({"type": "boolean"})),
            Value::Number(n) if n.is_f64() => ("double", json!({"type": "float"})),
            Value::Number(_) => ("long", json!({"type": "long"})),
            Value::String(s) if on("numeric_detection", false) && s.parse::<i64>().is_ok() => ("long", json!({"type": "long"})),
            Value::String(s) if on("numeric_detection", false) && s.parse::<f64>().is_ok_and(f64::is_finite) => ("double", json!({"type": "float"})),
            Value::String(s) => match self.date(s).filter(|_| on("date_detection", true)) {
                Some(def) => ("date", def),
                None => ("string", json!({"type": "text", "fields": {"keyword": {"type": "keyword", "ignore_above": 256}}})),
            },
            _ => return Ok(()),
        };
        let (mut def, runtime) = self.m.template(full, kind, default["type"].as_str().unwrap_or_default()).unwrap_or_else(|| (if runtime { json!({"type": match kind { "string" => "keyword", k => k }}) } else { default.clone() }, runtime));
        // The format that recognised it is the one it has.
        if def["type"] == "date" && def.get("format").is_none() && let Some(f) = default.get("format") { def["format"] = f.clone() }
        if runtime { let all = &mut self.new["runtime"]; if all.get(full).is_none() { all[full] = def } return Ok(()) }
        self.add(full, def)
    }
    /// The mapping for text that looks like a date.
    fn date(&self, s: &str) -> Option<Value> {
        let is = |format: &str| dates::parse_formats(Some(format)).is_ok_and(|f| dates::parse(s, &f).is_some());
        if let Some(own) = self.m.json["dynamic_date_formats"].as_array() { return own.iter().filter_map(Value::as_str).find(|f| is(f)).map(|f| json!({"type": "date", "format": f})) }
        if !s.contains(['-', ':', '/']) { return None }
        if dates::parse_iso(s).is_some() { return Some(json!({"type": "date"})) }
        const SLASHES: &str = "yyyy/MM/dd HH:mm:ss||yyyy/MM/dd||epoch_millis";
        (s.contains('/') && is(SLASHES)).then(|| json!({"type": "date", "format": SLASHES, "locale": ""}))
    }
    /// Remember what to add to the mapping. The first value in the record decides the type.
    fn add(&mut self, full: &str, def: Value) -> Res<()> {
        let mut node = &mut self.new;
        let mut path = String::new();
        for part in full.split('.') {
            node = &mut node["properties"][part];
            path = join(&path, part);
            // What's added to a nested field has to say that it is one.
            if self.m.is_nested(&path) { node["type"] = json!("nested") }
        }
        if node.is_null() { *node = def }
        Ok(())
    }

    /// The points in a field, each of which can be a list itself. Those in fields of its own see it as a geohash.
    fn points(&mut self, def: &Arc<FieldDef>, v: &Value, height: bool) -> Res<()> {
        // A list that starts with a number has to be a point.
        let sure = v.as_array().is_some_and(|a| a.first().is_some_and(Value::is_number) && a.len() < 4 && (a.len() == 1 || !a.iter().all(Value::is_number)));
        let mut any = false;
        for p in crate::geo::points(v, height) {
            let p = match (p, &def.null_value) {
                (Ok(Some(p)), _) => p,
                (Ok(None), None) => continue,
                (Ok(None), Some(null)) => crate::geo::point(null, true)?,
                (Err(_), _) if def.ignore_malformed && !sure => { self.ignored.insert(def.path.clone()); continue }
                (Err(e), _) => return Err(EsError::doc(format!("failed to parse field [{}] of type [geo_point]: {}", def.path, e.reason))),
            };
            if p.lat.is_nan() || p.lon.is_nan() || !def.ignore_malformed && !p.valid() { return Err(EsError::doc(format!("failed to parse field [{}] of type [geo_point]: {}", def.path, p.off_the_map(&def.path)))) }
            let code = if p.valid() { p } else { p.around() }.code();
            any = true;
            if let Some(slot) = &def.slot { self.doc.add_i64(self.schema.get_field(slot)?, code); self.present(def)? }
            self.multi_fields(def, &json!(crate::geo::hash_text(crate::geo::hash_code(code), 12)))?;
        }
        if any && !def.copy_to.is_empty() {
            if v.is_string() { self.copies(def, v)? } else { self.no_copies(def)? }
        }
        Ok(())
    }
    fn range(&mut self, def: &Arc<FieldDef>, span: &crate::ranges::Span, v: &Value) -> Res<()> {
        let Some((low, high)) = span.read(self.m, def, v)? else { return Ok(()) };
        let (Some(slot), [side]) = (&def.slot, &def.sides[..]) else { return Ok(()) };
        for (slot, end) in [(slot, low), (side, high)] {
            let field = self.schema.get_field(slot)?;
            match span.typed(end) { Typed::Str(s) => self.doc.add_text(field, s), Typed::Int(n) => self.doc.add_i64(field, n), Typed::Float(n) => self.doc.add_f64(field, n) }
        }
        self.present(def)
    }
    fn shape(&mut self, def: &Arc<FieldDef>, v: &Value) -> Res<()> {
        if v.is_null() { return Ok(()) }
        let parts = match crate::shapes::for_field(def, v) {
            Ok(parts) => parts,
            Err(_) if def.ignore_malformed => { self.ignored.insert(def.path.clone()); return Ok(()) }
            Err(e) => return Err(e),
        };
        let (Some(slot), [low, high]) = (&def.slot, &def.sides[..]) else { return Ok(()) };
        let Some(around) = parts.square() else { return Ok(()) };
        for (i, piece) in parts.bytes().chunks(crate::places::PIECE).enumerate() {
            // Each piece has the corners beside it, so that they stay side by side.
            self.doc.add_bytes(self.schema.get_field(slot)?, &[&[u8::from(i == 0)], piece].concat());
            for (slot, (row, col)) in [(low, around.low), (high, around.high)] { self.doc.add_i64(self.schema.get_field(slot)?, row << 32 | i64::from(col as i32 as u32)); }
            self.present(def)?;
        }
        Ok(())
    }

    /// Whether a new field with these numbers is for vectors: enough of them, and the first is a decimal.
    fn is_vector(&self, full: &str, items: &[Value]) -> bool {
        if items.len() < 128 && !items.iter().any(Value::is_array) { return false }
        let first = numbers(items).next().is_some_and(|v| matches!(v, Value::Number(n) if n.is_f64()));
        first && numbers(items).all(Value::is_number) && (128..=4096).contains(&numbers(items).count()) && self.m.template(full, "double", "float").is_none() && !self.m.fields().any(|f| f.copy_to.iter().any(|to| to == full))
    }
    /// Note that a field has a value here. `false` when it had one already.
    fn first(&mut self, def: &FieldDef) -> bool { self.once.insert((def.path.clone(), self.object.as_ref().map(|o| o.1))) }
    fn vector(&mut self, def: &Arc<FieldDef>, space: Space, v: &Value) -> Res<()> {
        if v.is_null() { return Ok(()) }
        let it = |has: &str| EsError::doc(format!("failed to parse: The [dense_vector] field [{}] in doc [document with id '{}'] has {has} than defined in the mapping [{}]", def.path, self.id, space.dims));
        let read = space.read(v, false).map_err(|w| match w {
            Wrong::Parse(why) | Wrong::Value(why) => EsError::doc(format!("failed to parse: {why}")),
            Wrong::Dims(n) if space.dims == 0 => EsError::mapping(format!("The number of dimensions should be in the range [1, 4096] but was [{n}]")),
            Wrong::Dims(n) if n > space.dims => it("more dimensions"),
            Wrong::Dims(n) => it(&format!("a different number of dimensions [{n}]")),
        })?;
        if space.dims == 0 {
            // The first one says how long they all are.
            let mut known = self.m.definition(&def.path).clone();
            known["dims"] = json!(read.len() * if space.element == Element::Bit { 8 } else { 1 });
            return self.add(&def.path, known);
        }
        if !self.first(def) { return Err(EsError::doc(format!("failed to parse: Field [{}] of type [dense_vector] doesn't support indexing multiple values for the same field in the same document", def.path))) }
        if v.is_string() { self.copies(def, v)? } else { self.no_copies(def)? }
        let (small, full) = space.store(&read);
        for (slot, words) in def.slot.iter().chain(&def.sides).zip([small, full]) { let f = self.schema.get_field(slot)?; for w in words { self.doc.add_u64(f, w) } }
        self.present(def)
    }
    fn weigh(&mut self, def: &Arc<FieldDef>, sparse: bool, up: bool, v: &Value) -> Res<()> {
        let bad = |why: String| EsError::doc(format!("failed to parse: {why}"));
        let ty = def.type_name();
        let Value::Object(o) = v else { return Err(bad(format!("[{ty}] fields must be json objects, expected a START_OBJECT but got: {}", crate::error::token(v)))) };
        if self.first(def) { self.weights.entry(def.path.clone()).or_default().0 += 1; self.present(def)?; }
        let (n, words) = self.weights.get_mut(&def.path).expect("just put there");
        for (k, v) in o {
            if !sparse && k.contains('.') { return Err(bad(format!("[{ty}] fields do not support dots in feature names but found [{k}]"))) }
            if v.is_null() { continue }
            if v.is_array() || v.is_object() || v.is_boolean() { return Err(bad(format!("[{ty}] fields take hashes that map a feature to a strictly positive float, but got unexpected token {}", crate::error::token(v)))) }
            let w = features::weight(v, k, &def.path).map_err(bad)?;
            if !sparse && words.iter().any(|(word, nth, _)| word == k && *nth == *n - 1) { return Err(bad(format!("[{ty}] fields do not support indexing multiple values for the same rank feature [{}.{k}] in the same document", def.path))) }
            words.push((k.clone(), *n - 1, features::kept(w, up)));
        }
        self.no_copies(def)
    }

    fn only_filled(&self, def: &FieldDef) -> EsError { EsError::doc(format!("failed to parse field [{}] of type [{}] in document with id '{}'", def.path, def.type_name(), self.id)).with(json!({"caused_by": {"type": "illegal_argument_exception", "reason": "Cannot index data directly into a field with a [script] parameter"}})) }
    /// Run the scripts of the mapped fields that have one, which see all of the other fields, and each other.
    fn fill(&mut self, m: &Arc<Mapping>, source: &Value) -> Res<()> {
        let record = Rc::new(Unsaved::new(m, self.schema, std::mem::take(&mut self.doc), std::mem::take(&mut self.words), source));
        let done: Vec<_> = m.fields().filter(|f| f.filled.is_some()).map(|f| (f, record.fill(f))).collect();
        (self.doc, self.words) = record.back();
        for (def, filled) in done {
            for v in &filled.0 {
                // A keyword can be too long, or have a normalizer.
                match v { Typed::Str(s) if matches!(def.ty, Type::Keyword { .. }) => self.leaf(def, &json!(s))?, v => self.keep(def, v.clone())? }
                for (i, _) in def.path.match_indices('.') { self.names.insert(def.path[..i].into()); }
            }
            match &filled.1 {
                None => {}
                // (One that was accepted before didn't have this field yet, or did without.)
                Some(e) if e.forgivable && (self.before.is_some() || def.filled.as_ref().is_some_and(|f| f.forgives)) => { self.ignored.insert(def.path.clone()); }
                Some(e) => return Err(EsError::doc(format!("Error executing script on field [{}]", def.path)).with(json!({"caused_by": e.why.body()}))),
            }
        }
        Ok(())
    }

    fn leaf_and_copies(&mut self, def: &Arc<FieldDef>, v: &Value) -> Res<()> {
        self.leaf_and_multi_fields(def, v)?;
        if v.is_null() { Ok(()) } else { self.copies(def, v) }
    }
    /// Only a single value can be copied, not a list that is one, or an object.
    fn no_copies(&self, def: &FieldDef) -> Res<()> {
        if def.copy_to.is_empty() || self.before.is_some() { return Ok(()) }
        Err(EsError::doc(format!("Cannot copy field [{}] to fields [{}]. Copy-to currently only works for value-type fields, not objects.", def.path, def.copy_to.join(", "))))
    }
    fn copies(&mut self, def: &Arc<FieldDef>, v: &Value) -> Res<()> {
        for to in &def.copy_to {
            let parent = to.rsplit_once('.').map(|p| p.0);
            match self.m.own(to).cloned() {
                Some(target) if target.filled.is_some() => if self.before.is_none() { return Err(self.only_filled(&target)) },
                Some(target) => {
                    let own = |o: &&(String, i64)| target.nested.as_ref() == Some(&o.0);
                    let into = self.object.iter().chain(&self.around).find(own).cloned();
                    if target.nested.is_some() && into.is_none() { return Err(EsError::doc(format!("[copy_to] from [{}] can't copy to [{to}], in another nested field", def.path))) }
                    if let Some(space) = target.space().filter(|_| target.nested.is_none()) {
                        // The record of one that was copied has it twice.
                        if self.before.is_none_or(|s| { let mut own = vec![]; crate::fields::whole_values_at(s, to, &mut own); own.is_empty() }) { self.vector(&target, space, v)? }
                        continue
                    }
                    if target.is_special() { return Err(EsError::unsupported(format!("[copy_to] from [{}] to [{to}] of type [{}]", def.path, target.type_name()))) }
                    // It can also go to an object around this one.
                    let own = if into.is_some() { std::mem::replace(&mut self.object, into) } else { self.object.clone() };
                    let done = self.leaf_and_multi_fields(&target, v);
                    self.object = own;
                    done?;
                    // The object it's in has a value now.
                    if let Some(p) = parent.filter(|_| target.nested.is_none()) { for (i, _) in p.match_indices('.').chain([(p.len(), "")]) { self.names.insert(p[..i].into()); } }
                }
                None => match parent.map_or_else(|| dynamic_of(&self.m.json, Dynamic::True), |p| self.m.dynamic_in(p))? {
                    Dynamic::False => {}
                    Dynamic::Strict => return Err(strict(to, parent.unwrap_or_default())),
                    Dynamic::Runtime => return Err(EsError::unsupported(format!("[copy_to] from [{}] to [{to}], which would become a runtime field", def.path))),
                    Dynamic::True if self.m.makes(to) => return Err(EsError::unsupported(format!("[copy_to] from [{}] to the runtime field [{to}]", def.path))),
                    Dynamic::True => self.guess(to, v, false)?,
                },
            }
        }
        Ok(())
    }
    fn leaf_and_multi_fields(&mut self, def: &Arc<FieldDef>, v: &Value) -> Res<()> {
        self.leaf(def, v)?;
        self.multi_fields(def, v)
    }
    fn multi_fields(&mut self, def: &Arc<FieldDef>, v: &Value) -> Res<()> {
        let subs = def.path.split('.').fold(&self.m.json, |node, part| &node["properties"][part])["fields"].as_object();
        for sub in subs.into_iter().flat_map(|f| f.keys()) { if let Some(sub) = self.m.own(&format!("{}.{sub}", def.path)) { self.leaf(sub, v)? } }
        Ok(())
    }

    fn leaf(&mut self, def: &FieldDef, v: &Value) -> Res<()> {
        let Some(v) = def.or_null(v) else { return Ok(()) };
        if let (Type::Completion { .. }, Some(slot)) = (&def.ty, &def.slot) {
            let words = self.words.entry(slot.clone()).or_default();
            let (new, blank) = crate::complete::entries(&self.m.analyzers, def, v, words.len())?;
            words.extend(new);
            if blank { self.ignored.insert(def.path.clone()); }
            return self.present(def);
        }
        let value = match self.m.convert(def, v) {
            Ok(Some(value)) => value,
            Ok(None) => { if def.ty != Type::Binary { self.ignored.insert(def.path.clone()); } return Ok(()) }
            Err(_) if def.ignore_malformed => { self.ignored.insert(def.path.clone()); return Ok(()) }
            Err(e) => return Err(e),
        };
        if matches!(def.ty, Type::Feature { .. }) && !self.first(def) { return Err(EsError::doc(format!("failed to parse field [{}] of type [rank_feature] in document: [rank_feature] fields do not support indexing multiple values for the same field [{}] in the same document", def.path, def.path))) }
        self.keep(def, value)
    }
    fn keep(&mut self, def: &FieldDef, value: Typed) -> Res<()> {
        let Some(slot) = &def.slot else { return Ok(()) };
        match value {
            Typed::Str(s) if def.kind() == Kind::Text && def.nested.is_some() => {
                let Some(n) = self.object.as_ref().map(|o| o.1) else { return Ok(()) };
                let all = self.within.entry(def.path.clone()).or_default();
                match all.last_mut() { Some((last, values)) if *last == n => { values.push(s); return Ok(()) } _ => all.push((n, vec![s])) }
            }
            Typed::Str(s) if def.kind() == Kind::Text => self.texts.entry(def.path.clone()).or_default().push(s),
            Typed::Str(s) => self.keyword(def, slot, s)?,
            Typed::Int(n) => self.doc.add_i64(self.schema.get_field(slot)?, n),
            Typed::Float(n) => self.doc.add_f64(self.schema.get_field(slot)?, n),
        }
        self.present(def)
    }
    fn keyword(&mut self, def: &FieldDef, slot: &str, s: String) -> Res<()> {
        // In a nested object, each value has a number beside it that says which one.
        if def.nested.is_some() { self.doc.add_text(self.schema.get_field(slot)?, s) } else { self.words.entry(slot.into()).or_default().insert(s); }
        Ok(())
    }
    fn present(&mut self, def: &FieldDef) -> Res<()> {
        match (&self.object, self.m.objects_slot(def)) {
            (Some((_, n)), Some(objects)) => self.doc.add_i64(self.schema.get_field(objects)?, *n),
            _ => { self.names.insert(def.path.clone()); }
        }
        Ok(())
    }

    /// Everything in the object, as words.
    fn flattened(&mut self, def: &Arc<FieldDef>, v: &Value) -> Res<()> {
        let Value::Object(o) = v else {
            let Some(null) = def.null_value.as_ref().filter(|_| v.is_null()) else { return if v.is_null() { Ok(()) } else { Err(EsError::doc(format!("failed to parse field [{}] of type [flattened]: expected an object, got {v}", def.path))) } };
            return self.leaf(def, null);
        };
        if def.nested.is_some() { return Err(EsError::unsupported(format!("the flattened field [{}] inside a nested field", def.path))) }
        self.keys(def, o, "", 1)
    }
    fn keys(&mut self, def: &Arc<FieldDef>, o: &Map<String, Value>, path: &str, depth: usize) -> Res<()> {
        let Type::Flattened { depth: limit, .. } = def.ty else { unreachable!("only for flattened fields") };
        if depth > limit { return Err(EsError::doc(format!("failed to parse field [{}] of type [flattened]: The provided [flattened] field [{}] exceeds the maximum depth limit of [{limit}].", def.path, def.path))) }
        for (k, v) in o {
            if k.contains('\0') { return Err(EsError::doc(format!("failed to parse field [{}] of type [flattened]: Do not include the reserved separator in the keys", def.path))) }
            self.under_key(def, v, &join(path, k), depth)?;
        }
        Ok(())
    }
    fn under_key(&mut self, def: &Arc<FieldDef>, v: &Value, key: &str, depth: usize) -> Res<()> {
        match v {
            Value::Object(o) => self.keys(def, o, key, depth + 1),
            Value::Array(a) => a.iter().try_for_each(|v| self.under_key(def, v, key, depth)),
            v => {
                let v = if v.is_null() { let Some(n) = &def.null_value else { return Ok(()) }; n } else { v };
                let Some(Typed::Str(s)) = self.m.convert(def, v)? else { self.ignored.insert(def.path.clone()); return Ok(()) };
                let (Some(slot), Some(keys)) = (&def.slot, self.m.keys_slot(def)) else { return Ok(()) };
                self.words.entry(keys.into()).or_default().insert(keyword(def, format!("{key}\0{s}"))?);
                self.keyword(def, slot, s)?;
                self.present(def)
            }
        }
    }
}

/// What's in a list and in the lists in it, except nulls.
fn numbers(items: &[Value]) -> Box<dyn Iterator<Item = &Value> + '_> { Box::new(items.iter().filter(|v| !v.is_null()).flat_map(|v| match v { Value::Array(a) => numbers(a), v => Box::new(std::iter::once(v)) })) }

fn strict(full: &str, parent: &str) -> EsError {
    let parent = if parent.is_empty() { "_doc" } else { parent };
    EsError::new(400, "strict_dynamic_mapping_exception", format!("mapping set to strict, dynamic introduction of [{full}] within [{parent}] is not allowed"))
}
