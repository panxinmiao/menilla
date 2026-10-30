//! Same-build CPU payloads across an isolated browser Worker. Not a disk cache format.
use anyhow::{Result, ensure};
use bincode::Options;
use serde::{Serialize, de::DeserializeOwned};

pub const MAX_PAYLOAD: usize = 512 * 1024 * 1024;
pub fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    Ok(bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .with_limit(MAX_PAYLOAD as u64)
        .serialize(value)?)
}
pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    ensure!(
        bytes.len() <= MAX_PAYLOAD,
        "Worker payload exceeds CPU transfer limit"
    );
    Ok(bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .with_limit(MAX_PAYLOAD as u64)
        .reject_trailing_bytes()
        .deserialize(bytes)?)
}

/// Same-build binary JSON value, with the same bounds as every Worker payload.
pub fn encode_json(value: &serde_json::Value) -> Result<Vec<u8>> {
    #[derive(Serialize)]
    #[serde(transparent)]
    struct Borrowed<'a>(#[serde(with = "json")] &'a serde_json::Value);
    encode(&Borrowed(value))
}

pub fn decode_json(bytes: &[u8]) -> Result<serde_json::Value> {
    #[derive(serde::Deserialize)]
    #[serde(transparent)]
    struct Owned(#[serde(with = "json")] serde_json::Value);
    let Owned(value) = decode(bytes)?;
    Ok(value)
}

/// Explicit same-build tags avoid a JSON-text allocation and parse on each side.
pub mod json {
    use serde::{
        Deserialize, Deserializer, Serialize, Serializer,
        de::{self, DeserializeSeed, EnumAccess, MapAccess, SeqAccess, VariantAccess, Visitor},
        ser::{SerializeMap, SerializeSeq},
    };
    use serde_json::{Map, Number, Value};
    use std::fmt;

    const VARIANTS: &[&str] = &[
        "Null", "Bool", "U64", "I64", "F64", "String", "Array", "Object",
    ];
    const MAX_DEPTH: usize = 128;

    pub fn serialize<S: Serializer>(value: &Value, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            // Keep diagnostic JSON compatible; Worker bincode never uses text.
            serializer.serialize_str(&value.to_string())
        } else {
            ValueRef(value).serialize(serializer)
        }
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Value, D::Error> {
        if deserializer.is_human_readable() {
            let text = String::deserialize(deserializer)?;
            serde_json::from_str(&text).map_err(de::Error::custom)
        } else {
            ValueSeed { depth: 0 }.deserialize(deserializer)
        }
    }

    struct ValueRef<'a>(&'a Value);
    impl Serialize for ValueRef<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            match self.0 {
                Value::Null => serializer.serialize_unit_variant("Value", 0, "Null"),
                Value::Bool(value) => {
                    serializer.serialize_newtype_variant("Value", 1, "Bool", value)
                }
                Value::Number(value) => {
                    if let Some(value) = value.as_u64() {
                        serializer.serialize_newtype_variant("Value", 2, "U64", &value)
                    } else if let Some(value) = value.as_i64() {
                        serializer.serialize_newtype_variant("Value", 3, "I64", &value)
                    } else {
                        let value = value.as_f64().ok_or_else(|| {
                            <S::Error as serde::ser::Error>::custom(
                                "JSON number cannot be represented as f64",
                            )
                        })?;
                        serializer.serialize_newtype_variant("Value", 4, "F64", &value)
                    }
                }
                Value::String(value) => {
                    serializer.serialize_newtype_variant("Value", 5, "String", value)
                }
                Value::Array(values) => {
                    serializer.serialize_newtype_variant("Value", 6, "Array", &ArrayRef(values))
                }
                Value::Object(values) => {
                    serializer.serialize_newtype_variant("Value", 7, "Object", &ObjectRef(values))
                }
            }
        }
    }

    struct ArrayRef<'a>(&'a [Value]);
    impl Serialize for ArrayRef<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut sequence = serializer.serialize_seq(Some(self.0.len()))?;
            for value in self.0 {
                sequence.serialize_element(&ValueRef(value))?;
            }
            sequence.end()
        }
    }

    struct ObjectRef<'a>(&'a Map<String, Value>);
    impl Serialize for ObjectRef<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut map = serializer.serialize_map(Some(self.0.len()))?;
            for (key, value) in self.0 {
                map.serialize_entry(key, &ValueRef(value))?;
            }
            map.end()
        }
    }

    enum Tag {
        Null,
        Bool,
        U64,
        I64,
        F64,
        String,
        Array,
        Object,
    }

    impl<'de> Deserialize<'de> for Tag {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct TagVisitor;
            impl Visitor<'_> for TagVisitor {
                type Value = Tag;
                fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                    formatter.write_str("a same-build JSON value tag")
                }
                fn visit_u64<E: de::Error>(self, value: u64) -> Result<Tag, E> {
                    match value {
                        0 => Ok(Tag::Null),
                        1 => Ok(Tag::Bool),
                        2 => Ok(Tag::U64),
                        3 => Ok(Tag::I64),
                        4 => Ok(Tag::F64),
                        5 => Ok(Tag::String),
                        6 => Ok(Tag::Array),
                        7 => Ok(Tag::Object),
                        _ => Err(E::invalid_value(de::Unexpected::Unsigned(value), &self)),
                    }
                }
                fn visit_str<E: de::Error>(self, value: &str) -> Result<Tag, E> {
                    match value {
                        "Null" => Ok(Tag::Null),
                        "Bool" => Ok(Tag::Bool),
                        "U64" => Ok(Tag::U64),
                        "I64" => Ok(Tag::I64),
                        "F64" => Ok(Tag::F64),
                        "String" => Ok(Tag::String),
                        "Array" => Ok(Tag::Array),
                        "Object" => Ok(Tag::Object),
                        _ => Err(E::unknown_variant(value, VARIANTS)),
                    }
                }
            }
            deserializer.deserialize_identifier(TagVisitor)
        }
    }

    struct ValueSeed {
        depth: usize,
    }
    impl<'de> DeserializeSeed<'de> for ValueSeed {
        type Value = Value;
        fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
            if self.depth > MAX_DEPTH {
                return Err(de::Error::custom("JSON value recursion limit exceeded"));
            }
            deserializer.deserialize_enum("Value", VARIANTS, ValueVisitor { depth: self.depth })
        }
    }

    struct ValueVisitor {
        depth: usize,
    }
    impl<'de> Visitor<'de> for ValueVisitor {
        type Value = Value;
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a tagged JSON value")
        }
        fn visit_enum<A: EnumAccess<'de>>(self, access: A) -> Result<Value, A::Error> {
            let (tag, variant) = access.variant::<Tag>()?;
            match tag {
                Tag::Null => {
                    variant.unit_variant()?;
                    Ok(Value::Null)
                }
                Tag::Bool => variant.newtype_variant().map(Value::Bool),
                Tag::U64 => variant
                    .newtype_variant::<u64>()
                    .map(|value| Value::Number(value.into())),
                Tag::I64 => variant
                    .newtype_variant::<i64>()
                    .map(|value| Value::Number(value.into())),
                Tag::F64 => {
                    let value = variant.newtype_variant::<f64>()?;
                    Number::from_f64(value)
                        .map(Value::Number)
                        .ok_or_else(|| de::Error::custom("non-finite JSON number"))
                }
                Tag::String => variant.newtype_variant().map(Value::String),
                Tag::Array => variant.newtype_variant_seed(ArraySeed {
                    depth: self.depth + 1,
                }),
                Tag::Object => variant.newtype_variant_seed(ObjectSeed {
                    depth: self.depth + 1,
                }),
            }
        }
    }

    struct ArraySeed {
        depth: usize,
    }
    impl<'de> DeserializeSeed<'de> for ArraySeed {
        type Value = Value;
        fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
            struct ArrayVisitor {
                depth: usize,
            }
            impl<'de> Visitor<'de> for ArrayVisitor {
                type Value = Value;
                fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                    formatter.write_str("a JSON value array")
                }
                fn visit_seq<A: SeqAccess<'de>>(self, mut access: A) -> Result<Value, A::Error> {
                    let mut values = Vec::new();
                    while let Some(value) =
                        access.next_element_seed(ValueSeed { depth: self.depth })?
                    {
                        values.push(value);
                    }
                    Ok(Value::Array(values))
                }
            }
            deserializer.deserialize_seq(ArrayVisitor { depth: self.depth })
        }
    }

    struct ObjectSeed {
        depth: usize,
    }
    impl<'de> DeserializeSeed<'de> for ObjectSeed {
        type Value = Value;
        fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
            struct ObjectVisitor {
                depth: usize,
            }
            impl<'de> Visitor<'de> for ObjectVisitor {
                type Value = Value;
                fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                    formatter.write_str("a JSON value object")
                }
                fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Value, A::Error> {
                    let mut values = Map::new();
                    while let Some(key) = access.next_key::<String>()? {
                        values.insert(
                            key,
                            access.next_value_seed(ValueSeed { depth: self.depth })?,
                        );
                    }
                    Ok(Value::Object(values))
                }
            }
            deserializer.deserialize_map(ObjectVisitor { depth: self.depth })
        }
    }
}

#[cfg(test)]
mod tests {
    use serde::{Deserialize, Serialize};
    use serde_json::{Value, json};

    #[test]
    fn nested_json_transport_preserves_number_precision_and_text() {
        #[derive(Serialize, Deserialize)]
        struct Payload {
            #[serde(with = "super::json")]
            value: Value,
        }
        let source = Payload {
            value: json!({
                "numbers": [u64::MAX, i64::MIN, -0.0_f64, 1.25_f64],
                "nested": [null, true, false, {"text": "艾泽拉斯🧙\u{0}中文", "empty": []}],
                "object": {},
            }),
        };
        let bytes = super::encode(&source).unwrap();
        let received: Payload = super::decode(&bytes).unwrap();
        assert_eq!(received.value, source.value);
        assert_eq!(received.value["numbers"][0].as_u64(), Some(u64::MAX));
        assert_eq!(received.value["numbers"][1].as_i64(), Some(i64::MIN));
        assert_eq!(
            received.value["numbers"][2].as_f64().unwrap().to_bits(),
            (-0.0_f64).to_bits()
        );
        let diagnostic = serde_json::to_value(&source).unwrap();
        assert!(diagnostic["value"].is_string());
        let diagnostic_received: Payload = serde_json::from_value(diagnostic).unwrap();
        assert_eq!(diagnostic_received.value, source.value);
    }
}
