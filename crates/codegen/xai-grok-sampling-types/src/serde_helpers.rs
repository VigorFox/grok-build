use serde::{Deserialize, Deserializer};
use serde_json::Value;

pub fn empty_string_as_none<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<String>::deserialize(deserializer)?;
    Ok(opt.filter(|s| !s.is_empty()))
}

/// Deserialize `Option<Option<T>>`: absent (`None`) leaves, `null` (`Some(None)`) clears, a value sets.
/// Requires `#[serde(default, deserialize_with = "…")]`.
pub fn double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Ok(Some(Option::deserialize(deserializer)?))
}

/// Tool-call `arguments` as a JSON string.
///
/// OpenAI-compatible servers (DeepSeek Responses, some Chat Completions
/// complete messages) omit the key, send JSON `null`, or send an object
/// instead of a string. Missing/null become `""`; objects/arrays are
/// re-serialized so the rest of the stack still sees a string.
pub fn deserialize_tool_arguments<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(tool_arguments_from_value(Option::<Value>::deserialize(
        deserializer,
    )?))
}

/// Streaming `function.arguments` fragment. Missing/null stay `None`; a
/// JSON object becomes `Some(compact_json)`.
pub fn deserialize_optional_tool_arguments<'de, D>(
    deserializer: D,
) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match Option::<Value>::deserialize(deserializer)? {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s),
        Some(other) => Some(other.to_string()),
    })
}

/// Fill Responses wire quirks so `async-openai`'s required fields deserialize.
///
/// DeepSeek omits `function_call.arguments` and `output_text.annotations`.
pub fn normalize_tool_call_arguments(value: &mut Value) {
    match value {
        Value::Array(items) => {
            for item in items {
                normalize_tool_call_arguments(item);
            }
        }
        Value::Object(map) => {
            for child in map.values_mut() {
                normalize_tool_call_arguments(child);
            }
            if object_expects_string_arguments(map) {
                coerce_arguments_field(map);
            }
            if object_expects_annotations(map) {
                coerce_missing_array_field(map, "annotations");
            }
        }
        _ => {}
    }
}

fn object_expects_string_arguments(map: &serde_json::Map<String, Value>) -> bool {
    matches!(
        map.get("type").and_then(Value::as_str),
        Some("function_call")
            | Some("mcp_call")
            | Some("mcp_approval_request")
            | Some("response.function_call_arguments.done")
            | Some("response.mcp_call_arguments.done")
    )
}

fn object_expects_annotations(map: &serde_json::Map<String, Value>) -> bool {
    matches!(map.get("type").and_then(Value::as_str), Some("output_text"))
}

fn coerce_arguments_field(map: &mut serde_json::Map<String, Value>) {
    let replacement = match map.get("arguments") {
        None | Some(Value::Null) => Value::String(String::new()),
        Some(Value::String(_)) => return,
        Some(other) => Value::String(other.to_string()),
    };
    map.insert("arguments".to_owned(), replacement);
}

fn coerce_missing_array_field(map: &mut serde_json::Map<String, Value>, key: &str) {
    match map.get(key) {
        None | Some(Value::Null) => {
            map.insert(key.to_owned(), Value::Array(Vec::new()));
        }
        _ => {}
    }
}

fn tool_arguments_from_value(value: Option<Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s,
        Some(other) => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use serde_json::json;

    #[derive(Debug, Deserialize)]
    struct CompleteArgs {
        #[serde(default, deserialize_with = "deserialize_tool_arguments")]
        arguments: String,
    }

    #[derive(Debug, Deserialize)]
    struct DeltaArgs {
        #[serde(default, deserialize_with = "deserialize_optional_tool_arguments")]
        arguments: Option<String>,
    }

    #[test]
    fn complete_arguments_missing_and_null_become_empty_string() {
        let missing: CompleteArgs = serde_json::from_value(json!({})).unwrap();
        assert_eq!(missing.arguments, "");
        let null: CompleteArgs = serde_json::from_value(json!({ "arguments": null })).unwrap();
        assert_eq!(null.arguments, "");
    }

    #[test]
    fn complete_arguments_string_passes_through() {
        let got: CompleteArgs =
            serde_json::from_value(json!({ "arguments": "{\"path\":\"a\"}" })).unwrap();
        assert_eq!(got.arguments, r#"{"path":"a"}"#);
    }

    #[test]
    fn complete_arguments_object_is_reserialized() {
        let got: CompleteArgs =
            serde_json::from_value(json!({ "arguments": { "path": "a" } })).unwrap();
        assert_eq!(got.arguments, r#"{"path":"a"}"#);
    }

    #[test]
    fn delta_arguments_missing_and_null_are_none() {
        let missing: DeltaArgs = serde_json::from_value(json!({})).unwrap();
        assert_eq!(missing.arguments, None);
        let null: DeltaArgs = serde_json::from_value(json!({ "arguments": null })).unwrap();
        assert_eq!(null.arguments, None);
    }

    #[test]
    fn delta_arguments_object_is_reserialized() {
        let got: DeltaArgs =
            serde_json::from_value(json!({ "arguments": { "path": "a" } })).unwrap();
        assert_eq!(got.arguments.as_deref(), Some(r#"{"path":"a"}"#));
    }

    #[test]
    fn normalize_fills_missing_function_call_arguments() {
        let mut value = json!({
            "type": "response.output_item.added",
            "item": {
                "type": "function_call",
                "call_id": "call_1",
                "name": "read_file"
            }
        });
        normalize_tool_call_arguments(&mut value);
        assert_eq!(
            value.pointer("/item/arguments").and_then(Value::as_str),
            Some("")
        );
        assert_eq!(
            value.pointer("/item/name").and_then(Value::as_str),
            Some("read_file")
        );
    }

    #[test]
    fn normalize_stringifies_object_function_call_arguments() {
        let mut value = json!({
            "type": "function_call",
            "call_id": "call_1",
            "name": "read_file",
            "arguments": { "target_file": "src/main.rs" }
        });
        normalize_tool_call_arguments(&mut value);
        assert_eq!(
            value.get("arguments").and_then(Value::as_str),
            Some(r#"{"target_file":"src/main.rs"}"#)
        );
    }

    #[test]
    fn normalize_leaves_string_arguments_unchanged() {
        let mut value = json!({
            "type": "function_call",
            "arguments": "{\"x\":1}"
        });
        normalize_tool_call_arguments(&mut value);
        assert_eq!(
            value.get("arguments").and_then(Value::as_str),
            Some(r#"{"x":1}"#)
        );
    }

    #[test]
    fn normalize_fills_function_call_arguments_done() {
        let mut value = json!({
            "type": "response.function_call_arguments.done",
            "item_id": "item-1",
            "output_index": 0,
            "sequence_number": 4
        });
        normalize_tool_call_arguments(&mut value);
        assert_eq!(value.get("arguments").and_then(Value::as_str), Some(""));
    }

    #[test]
    fn normalize_fills_missing_output_text_annotations() {
        let mut value = json!({
            "type": "response.content_part.added",
            "part": {
                "type": "output_text",
                "text": "Hello"
            }
        });
        normalize_tool_call_arguments(&mut value);
        assert_eq!(value.pointer("/part/annotations"), Some(&json!([])));
        assert_eq!(
            value.pointer("/part/text").and_then(Value::as_str),
            Some("Hello")
        );
    }

    #[test]
    fn normalize_leaves_existing_output_text_annotations() {
        let mut value = json!({
            "type": "output_text",
            "text": "cited",
            "annotations": [{
                "type": "url_citation",
                "url": "https://example.com",
                "title": "Example",
                "start_index": 0,
                "end_index": 5
            }]
        });
        normalize_tool_call_arguments(&mut value);
        assert_eq!(
            value
                .get("annotations")
                .and_then(Value::as_array)
                .map(Vec::len),
            Some(1)
        );
    }
}
