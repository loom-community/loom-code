use serde_json::Value;
use sha2::{Digest, Sha256};
pub fn canonical_json(value: &Value) -> String {
    fn normalize(value: &mut Value) {
        match value {
            Value::Number(n) if n.is_f64() && n.as_f64() == Some(0.0) => *value = Value::from(0),
            Value::Object(map) => {
                map.sort_keys();
                map.values_mut().for_each(normalize);
            }
            Value::Array(items) => items.iter_mut().for_each(normalize),
            _ => {}
        }
    }
    let mut sorted = value.clone();
    normalize(&mut sorted);
    sorted.to_string()
}

pub fn canonical_hash(value: &Value) -> String {
    format!("{:x}", Sha256::digest(canonical_json(value).as_bytes()))
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn nested_keys_unicode_and_negative_zero() {
        assert_eq!(
            canonical_json(&json!({"z":-0.0,"a":[1,{"中":true,"b":"🧵"}]})),
            r#"{"a":[1,{"b":"🧵","中":true}],"z":0}"#
        );
    }
    #[test]
    fn known_digest() {
        assert_eq!(
            canonical_hash(&json!({})),
            "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a"
        );
    }
}
