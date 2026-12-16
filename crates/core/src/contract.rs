//! Parse JSON with duplicate-name rejection before applying the bundled schema.
use serde::{
    Deserialize, Deserializer,
    de::{self, MapAccess, SeqAccess, Visitor},
};
use serde_json::Value;
use std::sync::LazyLock;

static SCHEMA: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
    let schema: Value = serde_json::from_str(include_str!("../../../contracts/record.schema.json"))
        .expect("embedded record schema");
    jsonschema::draft202012::options()
        .should_validate_formats(true)
        .build(&schema)
        .expect("valid static schema")
});
struct Strict(Value);
struct Reader;
impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(Reader)
    }
}
impl<'de> Visitor<'de> for Reader {
    type Value = Strict;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a record")
    }
    fn visit_bool<E>(self, v: bool) -> Result<Strict, E> {
        Ok(Strict(v.into()))
    }
    fn visit_str<E>(self, v: &str) -> Result<Strict, E> {
        Ok(Strict(v.into()))
    }
    fn visit_i64<E>(self, v: i64) -> Result<Strict, E> {
        Ok(Strict(v.into()))
    }
    fn visit_u64<E>(self, v: u64) -> Result<Strict, E> {
        Ok(Strict(v.into()))
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Strict, A::Error> {
        let mut values = Vec::new();
        while let Some(Strict(item)) = a.next_element()? {
            values.push(item)
        }
        Ok(Strict(Value::Array(values)))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Strict, A::Error> {
        let mut map = serde_json::Map::new();
        while let Some(key) = a.next_key::<String>()? {
            if map.contains_key(&key) {
                return Err(de::Error::custom("duplicate"));
            }
            map.insert(key, a.next_value::<Strict>()?.0);
        }
        Ok(Strict(Value::Object(map)))
    }
}
pub fn validate_record(raw: &[u8]) -> Result<Value, &'static str> {
    if raw.len() > 128 * 1024 {
        return Err("too_large");
    }
    let Strict(value) = serde_json::from_slice(raw).map_err(|_| "invalid")?;
    if value["schema_version"].as_str().is_some_and(|s| s != "1.0") {
        return Err("unsupported");
    }
    if !SCHEMA.is_valid(&value) {
        return Err("invalid");
    }
    if let (Some(date), Some(analysis)) = (
        value["observation"]["date"].as_str(),
        value["analyzed_at"].as_str(),
    ) && date > &analysis[..date.len()]
    {
        return Err("invalid");
    }
    Ok(value)
}
