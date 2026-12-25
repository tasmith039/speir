//! Turning a JSON record into a Tantivy document, and working out the mapping of fields it's the first to have.
use crate::analysis::join_values;
use crate::dates;
use crate::error::{EsError, Res};
use crate::mapping::*;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use tantivy::TantivyDocument;
use tantivy::schema::Schema;

impl Mapping {
    /// Parse a record. When it has fields the mapping doesn't, the second value is what to add to the mapping before
    /// parsing it again.
    pub fn document(&self, schema: &Schema, id: &str, routing: Option<&str>, source: &Value) -> Res<(TantivyDocument, Option<Value>)> {
        let Some(obj) = source.as_object() else { return Err(EsError::doc("the record must be a JSON object")) };
        if obj.contains_key("_doc_count") { return Err(EsError::unsupported("[_doc_count] in a record")) }
        if let Some(k) = obj.keys().find(|k| METADATA.contains(&k.as_str())) { return Err(EsError::doc(format!("Field [{k}] is a metadata field and cannot be added inside a document. Use the index API request parameters."))) }
        let mut p = Parser { m: self, schema, doc: TantivyDocument::new(), names: Default::default(), new: json!({}), texts: Default::default(), words: Default::default(), object: None, counts: Default::default(), ignored: Default::default() };
        p.object(obj, "", &self.json, dynamic_of(&self.json, Dynamic::True)?)?;
        for (path, values) in &p.texts {
            let def = self.own(path).expect("texts are of mapped fields");
            if let Type::Text { analyzer, .. } = &def.ty && def.nested.is_none() && !self.analyzers.any_words(analyzer, values)? { p.names.insert(wordless(path)); }
            p.doc.add_text(schema.get_field(def.slot()?)?, if let [one] = values.as_slice() { one.clone() } else { join_values(values) });
            if let Some(l) = &def.lengths { p.doc.add_text(schema.get_field(l)?, "") }
        }
        for (slot, words) in &p.words { let f = schema.get_field(slot)?; for w in words { p.doc.add_text(f, w) } }
        for (nested, n) in &p.counts { if let Some(slot) = self.count_slot(nested) { p.doc.add_i64(schema.get_field(slot)?, *n) } }
        if !p.ignored.is_empty() { p.names.insert(IGNORED.into()); }
        for n in &p.ignored { p.doc.add_text(schema.get_field(IGNORED)?, n) }
        if let Some(r) = routing { p.names.insert(ROUTING.into()); p.doc.add_text(schema.get_field(ROUTING)?, r) }
        let names = schema.get_field(FIELDS)?;
        for n in &p.names { p.doc.add_text(names, n) }
        p.doc.add_text(schema.get_field(ID)?, id);
        let new = p.new.get("properties").is_some().then_some(p.new);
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
    /// Values of keyword fields, by slot. As in Lucene, the same one twice counts once.
    words: BTreeMap<String, BTreeSet<String>>,
    /// The nested object being read: its field and number. And how many there were of each.
    object: Option<(String, i64)>,
    counts: BTreeMap<String, i64>,
    /// Fields with a value that was left out.
    ignored: BTreeSet<String>,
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
        if let Some(def) = self.m.own(&full) { match def.ty { Type::Completion { .. } => return self.leaf(def, value), Type::Point { height } => return self.points(def, value, height), _ => {} } }
        if let Value::Array(items) = value { return items.iter().try_for_each(|v| self.member(key, v, path, node, dynamic)) }
        let m = self.m;
        if let Some(def) = m.own(&full) {
            return match (&def.ty, value) {
                (Type::Flattened { .. }, _) => self.flattened(def, value),
                (Type::Binary, _) => Ok(()),
                (Type::Range(span), _) => self.range(def, span, value),
                (Type::Shape { .. }, _) => self.shape(def, value),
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
                        Dynamic::True => match m.template(&full, "object", "object") {
                            // What's in it depends on what it is, so that's for the next time around.
                            Some(def) => { self.add(&full, def)?; return Ok(()) }
                            None => self.add(&full, json!({"type": "object"}))?,
                        },
                    }
                }
                let dynamic = dynamic_of(child, dynamic)?;
                if child["type"] == "nested" {
                    let n = self.counts.entry(full.clone()).or_insert(0);
                    self.object = Some((full.clone(), *n));
                    *n += 1;
                    self.object(o, &full, child, dynamic)?;
                    self.object = None;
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
                    Dynamic::True => self.guess(&full, leaf),
                }
            }
        }
    }

    /// Elasticsearch's default dynamic mapping, and the index's own templates for it.
    fn guess(&mut self, full: &str, v: &Value) -> Res<()> {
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
        let mut def = self.m.template(full, kind, default["type"].as_str().unwrap_or_default()).unwrap_or_else(|| default.clone());
        // The format that recognised it is the one it has.
        if def["type"] == "date" && def.get("format").is_none() && let Some(f) = default.get("format") { def["format"] = f.clone() }
        self.add(full, def)
    }
    /// The mapping for text that looks like a date.
    fn date(&self, s: &str) -> Option<Value> {
        if !s.contains(['-', ':', '/']) { return None }
        let is = |format: &str| dates::parse_formats(Some(format)).is_ok_and(|f| dates::parse(s, &f).is_some());
        if let Some(own) = self.m.json["dynamic_date_formats"].as_array() { return own.iter().filter_map(Value::as_str).find(|f| is(f)).map(|f| json!({"type": "date", "format": f})) }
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
            if !v.is_string() { return Err(EsError::doc(format!("Cannot copy field [{}] to fields [{}]. Copy-to currently only works for value-type fields, not objects.", def.path, def.copy_to.join(", ")))) }
            self.copies(def, v)?;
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

    fn leaf_and_copies(&mut self, def: &Arc<FieldDef>, v: &Value) -> Res<()> {
        self.leaf_and_multi_fields(def, v)?;
        if v.is_null() { Ok(()) } else { self.copies(def, v) }
    }
    fn copies(&mut self, def: &Arc<FieldDef>, v: &Value) -> Res<()> {
        for to in &def.copy_to {
            let parent = to.rsplit_once('.').map(|p| p.0);
            match self.m.own(to).cloned() {
                Some(target) => {
                    if target.nested.is_some() && target.nested != self.object.as_ref().map(|o| o.0.clone()) { return Err(EsError::doc(format!("[copy_to] from [{}] can't copy to [{to}], in another nested field", def.path))) }
                    if target.is_special() { return Err(EsError::unsupported(format!("[copy_to] from [{}] to [{to}] of type [{}]", def.path, target.type_name()))) }
                    self.leaf_and_multi_fields(&target, v)?;
                    // The object it's in has a value now.
                    if let Some(p) = parent.filter(|_| target.nested.is_none()) { for (i, _) in p.match_indices('.').chain([(p.len(), "")]) { self.names.insert(p[..i].into()); } }
                }
                None => match parent.map_or_else(|| dynamic_of(&self.m.json, Dynamic::True), |p| self.m.dynamic_in(p))? {
                    Dynamic::False => {}
                    Dynamic::Strict => return Err(strict(to, parent.unwrap_or_default())),
                    Dynamic::True => self.guess(to, v)?,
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
        let Some(slot) = &def.slot else { return Ok(()) };
        match value {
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

fn strict(full: &str, parent: &str) -> EsError {
    let parent = if parent.is_empty() { "_doc" } else { parent };
    EsError::new(400, "strict_dynamic_mapping_exception", format!("mapping set to strict, dynamic introduction of [{full}] within [{parent}] is not allowed"))
}
