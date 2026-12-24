//! Errors in the shape Elasticsearch clients expect.
use serde_json::{Value, json};

#[derive(Debug, Clone)]
pub struct EsError {
    pub status: u16,
    pub kind: &'static str,
    pub reason: String,
    pub index: Option<String>,
}
pub type Res<T> = Result<T, EsError>;

impl EsError {
    pub fn new(status: u16, kind: &'static str, reason: impl Into<String>) -> Self {
        EsError { status, kind, reason: reason.into(), index: None }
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
    pub fn internal(reason: impl std::fmt::Display) -> Self {
        Self::new(500, "internal_server_error", reason.to_string())
    }
    /// The `error` object, as used in bulk items and top-level failures.
    pub fn body(&self) -> Value {
        let mut e = json!({"type": self.kind, "reason": self.reason});
        if let Some(i) = &self.index {
            if self.kind == "index_not_found_exception" {
                e["resource.type"] = json!("index_or_alias");
                e["resource.id"] = json!(i);
            }
            e["index"] = json!(i);
        }
        e
    }
    pub fn response(&self) -> Value {
        let mut e = self.body();
        e["root_cause"] = json!([self.body()]);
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
