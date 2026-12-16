//! Isolated T25 proposal. No live registry, network, application queue or credentials.
use hhh_core::contract::validate_record;
use serde::{
    Deserialize, Deserializer,
    de::{self, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Value, json};
use std::sync::LazyLock;
use unicode_segmentation::UnicodeSegmentation;

#[path = "support/metric_queue.rs"]
mod queue;

const MAX: usize = 128 * 1024;
type Outcome = Result<&'static str, &'static str>;

// Validate raw tokens before Value can collapse escaped duplicate names or
// turn fractional/exponential tokens into approximate floating point values.
struct Strict(Value);
impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(Tokens)
    }
}
struct Tokens;
impl<'de> Visitor<'de> for Tokens {
    type Value = Strict;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a public envelope")
    }
    fn visit_i64<E>(self, n: i64) -> Result<Strict, E> {
        Ok(Strict(n.into()))
    }
    fn visit_u64<E>(self, n: u64) -> Result<Strict, E> {
        Ok(Strict(n.into()))
    }
    fn visit_bool<E>(self, b: bool) -> Result<Strict, E> {
        Ok(Strict(b.into()))
    }
    fn visit_str<E: de::Error>(self, s: &str) -> Result<Strict, E> {
        if s.contains('\0') {
            return Err(E::custom("nul"));
        }
        Ok(Strict(s.into()))
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Strict, A::Error> {
        let mut array = Vec::new();
        while let Some(Strict(value)) = items.next_element()? {
            array.push(value);
        }
        Ok(Strict(Value::Array(array)))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<Strict, A::Error> {
        let mut map = serde_json::Map::new();
        while let Some(name) = entries.next_key::<String>()? {
            if map.contains_key(&name) {
                return Err(de::Error::custom("duplicate"));
            }
            map.insert(name, entries.next_value::<Strict>()?.0);
        }
        Ok(Strict(Value::Object(map)))
    }
}

static PRESENTATION: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
    let schema: Value =
        serde_json::from_str(include_str!("../../../contracts/publication.schema.json")).unwrap();
    jsonschema::draft202012::options()
        .should_validate_formats(true)
        .build(&schema["properties"]["presentation"])
        .unwrap()
});

fn trial(n: u32) -> Value {
    json!({"record":{"schema_version":"2.0","analyzer":{"id":"hhh.pptx","version":"2.0.0"},
        "observation":{"source":"local_snapshot","format":"pptx","state":"changed",
        "changes":{"slides_modified":n},"limits":["local_comparison"]}}})
}

fn classify(raw: &[u8]) -> Outcome {
    if raw.len() > MAX {
        return Err("too_large");
    }
    let Strict(body) = serde_json::from_slice(raw).map_err(|_| "invalid")?;
    if body
        .as_object()
        .ok_or("invalid")?
        .keys()
        .any(|key| key != "record" && key != "presentation")
    {
        return Err("invalid");
    }
    if let Some(p) = body.get("presentation") {
        if !PRESENTATION.is_valid(p) {
            return Err("invalid");
        }
        for (name, text) in p.as_object().ok_or("invalid")? {
            let limit = if name == "work_label" { 80 } else { 4000 };
            if text
                .as_str()
                .ok_or("invalid")?
                .graphemes(true)
                .nth(limit)
                .is_some()
            {
                return Err("invalid");
            }
        }
    }
    let r = &body["record"];
    match r["schema_version"].as_str() {
        Some("1.0") => {
            validate_record(&serde_json::to_vec(r).unwrap())?;
            Ok("legacy")
        }
        Some("2.0") => {
            let n = r["observation"]["changes"]["slides_modified"]
                .as_u64()
                .filter(|&n| n <= i32::MAX as u64)
                .ok_or("invalid")?;
            if *r != trial(n as u32)["record"] {
                return Err("invalid");
            }
            Ok("trial")
        }
        Some(v)
            if v.split_once('.').is_some_and(|(x, y)| {
                [x, y]
                    .iter()
                    .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            }) =>
        {
            Err("unsupported")
        }
        _ => Err("invalid"),
    }
}

#[test]
fn exact_boundary_and_unknown_are_distinct() {
    let mut raw = trial(0).to_string().into_bytes();
    raw.resize(MAX, b' ');
    assert_eq!(classify(&raw), Ok("trial"));
    raw.push(b' ');
    assert_eq!(classify(&raw), Err("too_large"));
    let mut v = trial(0);
    v["presentation"] = json!({"work_label":"가".repeat(80)});
    assert_eq!(classify(v.to_string().as_bytes()), Ok("trial"));
    v["presentation"]["work_label"] = json!("가".repeat(81));
    assert_eq!(classify(v.to_string().as_bytes()), Err("invalid"));
    assert_eq!(
        validate_record(trial(0)["record"].to_string().as_bytes()),
        Err("unsupported")
    );
    for replacement in [
        r#"{}"#,
        r#"{"slides_modified":0,"slides_net_change":1}"#,
        r#"{"slides_modified":0,"slides_\u006dodified":0}"#,
        r#"{"slides_modified":0,"private":{"path":"hidden"}}"#,
    ] {
        let bad = trial(0)
            .to_string()
            .replace(r#"{"slides_modified":0}"#, replacement);
        assert_eq!(classify(bad.as_bytes()), Err("invalid"));
    }
}

#[derive(Deserialize)]
struct Case {
    name: String,
    raw: String,
    expected: String,
}
fn corpus() -> Vec<Case> {
    serde_json::from_str(include_str!(
        "../../../fixtures/compat/metricPublications.json"
    ))
    .unwrap()
}
#[test]
fn shared_publication_corpus() {
    let cases = corpus();
    assert!(!cases.is_empty());
    for case in cases {
        assert_eq!(
            classify(case.raw.as_bytes()).unwrap_or_else(|code| code),
            case.expected,
            "{}",
            case.name
        );
    }
}
