//! Errors in the shape Elasticsearch clients expect.
use serde_json::{Value, json};

#[derive(Debug, Clone)]
pub struct EsError {
    pub status: u16,
    pub kind: &'static str,
    pub reason: String,
    pub index: Option<String>,
    /// What else it's about: the kind of thing, and which one.
    pub about: Option<(&'static str, String)>,
    /// Elasticsearch leaves out the index this happened in, and answers with what the others have.
    pub alone: bool,
    /// What else the answer says about it, such as what caused it.
    pub more: Option<std::sync::Arc<Value>>,
}
pub type Res<T> = Result<T, EsError>;

/// What Elasticsearch's JSON reader calls the start of a value.
pub fn token(v: &Value) -> &'static str {
    match v { Value::Null => "VALUE_NULL", Value::Bool(_) => "VALUE_BOOLEAN", Value::Number(_) => "VALUE_NUMBER", Value::String(_) => "VALUE_STRING", Value::Array(_) => "START_ARRAY", Value::Object(_) => "START_OBJECT" }
}

impl EsError {
    pub fn new(status: u16, kind: &'static str, reason: impl Into<String>) -> Self {
        EsError { status, kind, reason: reason.into(), index: None, about: None, alone: false, more: None }
    }
    pub fn bad(reason: impl Into<String>) -> Self {
        Self::new(400, "illegal_argument_exception", reason)
    }
    pub fn parse(reason: impl Into<String>) -> Self {
        Self::new(400, "parsing_exception", reason)
    }
    pub fn mapping(reason: impl Into<String>) -> Self {
        Self::new(400, "mapper_parsing_exception", reason)
    }
    pub fn doc(reason: impl Into<String>) -> Self {
        Self::new(400, "document_parsing_exception", reason)
    }
    /// Something Elasticsearch has and Speir doesn't. Always an error, never ignored.
    pub fn unsupported(what: impl std::fmt::Display) -> Self {
        Self::new(400, "unsupported_operation_exception", format!("Speir doesn't support {what}"))
    }
    pub fn no_index(name: &str) -> Self {
        let mut e = Self::new(404, "index_not_found_exception", format!("no such index [{name}]"));
        e.index = Some(name.into());
        e
    }
    pub fn with(self, more: Value) -> Self { EsError { more: Some(more.into()), ..self } }
    /// It's about one index and its fields, not about the request.
    pub fn alone(self) -> Self {
        EsError { alone: true, ..self }
    }
    /// It happened in this index.
    pub fn of(self, index: &str) -> Self {
        EsError { reason: self.reason.replace("] in [_all]. Text", &format!("] in [{index}]. Text")), index: self.index.or_else(|| Some(index.into())), ..self }
    }
    pub fn is_alone(&self) -> bool {
        self.alone || self.kind == "query_shard_exception" || self.kind == "script_exception"
    }
    pub fn internal(reason: impl std::fmt::Display) -> Self {
        Self::new(500, "internal_server_error", reason.to_string())
    }
    /// The `error` object, as used in bulk items and top-level failures.
    pub fn body(&self) -> Value {
        let mut e = json!({"type": self.kind, "reason": self.reason});
        if let Some((what, which)) = &self.about {
            (e["resource.type"], e["resource.id"]) = (json!(what), json!(which));
        }
        if let Some(i) = &self.index {
            if self.kind == "index_not_found_exception" {
                e["resource.type"] = json!("index_or_alias");
                e["resource.id"] = json!(i);
            }
            e["index"] = json!(i);
        }
        if let Some(Value::Object(m)) = self.more.as_deref() { for (k, v) in m { e[k] = v.clone() } }
        e
    }
    pub fn response(&self) -> Value {
        let mut e = self.body();
        // What went wrong with a script is what's behind the error of the query that it's in.
        let mut first = e.get("caused_by").filter(|c| c["type"] == "script_exception").unwrap_or(&e).clone();
        if let Some(o) = first.as_object_mut() { o.remove("caused_by"); }
        e["root_cause"] = json!([first]);
        json!({"error": e, "status": self.status})
    }
}
impl From<tantivy::TantivyError> for EsError {
    fn from(e: tantivy::TantivyError) -> Self {
        Self::internal(e)
    }
}
impl From<std::io::Error> for EsError {
    fn from(e: std::io::Error) -> Self {
        Self::internal(e)
    }
}
