//! JSON as Elasticsearch reads it: the same name twice in an object is an error, not a value that's quietly dropped.
use serde::de::{Deserialize, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};

struct Read(Value);
impl<'a> Deserialize<'a> for Read { fn deserialize<D: Deserializer<'a>>(d: D) -> Result<Read, D::Error> { d.deserialize_any(Any).map(Read) } }
struct Any;
impl<'a> Visitor<'a> for Any {
    type Value = Value;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("any JSON value") }
    fn visit_bool<E>(self, v: bool) -> Result<Value, E> { Ok(Value::Bool(v)) }
    fn visit_i64<E>(self, v: i64) -> Result<Value, E> { Ok(v.into()) }
    fn visit_u64<E>(self, v: u64) -> Result<Value, E> { Ok(v.into()) }
    fn visit_f64<E>(self, v: f64) -> Result<Value, E> { Ok(v.into()) }
    fn visit_str<E>(self, v: &str) -> Result<Value, E> { Ok(v.into()) }
    fn visit_string<E>(self, v: String) -> Result<Value, E> { Ok(Value::String(v)) }
    fn visit_unit<E>(self) -> Result<Value, E> { Ok(Value::Null) }
    fn visit_seq<A: SeqAccess<'a>>(self, mut s: A) -> Result<Value, A::Error> { let mut all = vec![]; while let Some(Read(v)) = s.next_element()? { all.push(v) } Ok(Value::Array(all)) }
    fn visit_map<A: MapAccess<'a>>(self, mut m: A) -> Result<Value, A::Error> {
        let mut all = Map::new();
        while let Some(k) = m.next_key::<String>()? {
            let Read(v) = m.next_value()?;
            if all.contains_key(&k) { return Err(A::Error::custom(format!("Duplicate field '{k}'"))) }
            all.insert(k, v);
        }
        Ok(Value::Object(all))
    }
}
pub fn read(b: &[u8]) -> serde_json::Result<Value> { serde_json::from_slice(b).map(|Read(v)| v) }
/// JSON that Speir wrote itself. What's in there came with requests, which can't be deeper than what `read` takes, but it can
/// be in a few more objects here, and that's no reason not to start again.
pub fn own(b: &[u8]) -> serde_json::Result<Value> {
    let mut from = serde_json::Deserializer::from_slice(b);
    from.disable_recursion_limit();
    let v = Value::deserialize(&mut from)?;
    from.end()?;
    Ok(v)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_name_is_there_once() {
        let same = r#"{"a":[1,-2,2.5,1e400,"x",null,true,{"b":{"a":18446744073709551615}}],"c":"é\n"}"#.replace("1e400", "1e40");
        assert_eq!(super::read(same.as_bytes()).unwrap(), serde_json::from_str::<serde_json::Value>(&same).unwrap());
        assert!(super::read(br#"{"a":{"b":1,"b":2}}"#).unwrap_err().to_string().starts_with("Duplicate field 'b'"));
        assert!(super::read(br#"{"a":1} x"#).is_err());
    }
    #[test]
    fn what_was_taken_can_be_read_again() {
        let deep = |n: usize| format!("{}1{}", "[".repeat(n), "]".repeat(n));
        assert!(super::read(deep(127).as_bytes()).is_ok() && super::read(deep(128).as_bytes()).is_err());
        assert_eq!(super::own(deep(200).as_bytes()).unwrap().to_string(), deep(200));
        assert!(super::own(b"[1] x").is_err() && super::own(b"[1").is_err());
    }
}
