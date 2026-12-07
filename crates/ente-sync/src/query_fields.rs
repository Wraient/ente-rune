//! Lenient, typed reads of decrypted file metadata: a wrong-typed field reads as absent.
use super::{FileKind, GeoPoint};
use serde_json::Value;

pub(super) fn parse_value(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap_or(Value::Null)
}

pub(super) fn text_field(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

pub(super) fn i64_field(value: &Value, key: &str) -> Option<i64> {
    value.get(key).and_then(Value::as_i64)
}

pub(super) fn u64_field(value: &Value, key: &str) -> Option<u64> {
    value.get(key).and_then(Value::as_u64)
}

pub(super) fn dimension(value: &Value, key: &str) -> Option<u32> {
    u64_field(value, key).and_then(|value| u32::try_from(value).ok())
}

pub(super) fn file_title(public: &Value, original: &Value) -> String {
    text_field(public, "editedName")
        .or_else(|| text_field(original, "title"))
        .unwrap_or_default()
}

pub(super) fn file_kind(original: &Value) -> FileKind {
    match i64_field(original, "fileType") {
        Some(0) => FileKind::Image,
        Some(1) => FileKind::Video,
        Some(2) => FileKind::Live,
        _ => FileKind::Unknown,
    }
}

pub(super) fn file_creation(public: &Value, original: &Value) -> Option<i64> {
    i64_field(public, "editedTime").or_else(|| i64_field(original, "creationTime"))
}

pub(super) fn caption(public: &Value) -> Option<String> {
    match public.get("caption") {
        Some(Value::String(text)) => Some(text.clone()),
        Some(Value::Number(number)) => Some(number.to_string()),
        _ => None,
    }
}

pub(super) fn location(value: &Value) -> Option<GeoPoint> {
    let latitude = value.get("lat").and_then(Value::as_f64);
    let longitude = value.get("long").and_then(Value::as_f64);
    match latitude.zip(longitude) {
        Some((latitude, longitude)) if latitude != 0.0 || longitude != 0.0 => Some(GeoPoint { latitude, longitude }),
        _ => None,
    }
}

pub(super) fn file_location(public: &Value, original: &Value) -> Option<GeoPoint> {
    location(public).or_else(|| {
        let latitude = original.get("latitude").and_then(Value::as_f64);
        let longitude = original.get("longitude").and_then(Value::as_f64);
        match latitude.zip(longitude) {
            Some((latitude, longitude)) if latitude != 0.0 || longitude != 0.0 => {
                Some(GeoPoint { latitude, longitude })
            }
            _ => None,
        }
    })
}
