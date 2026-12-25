use serde_json::{Map, Value, json};

use crate::catalog::{catalog, instructions};

pub const MODERN: &str = "2026-07-28";
pub const LEGACY: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_SERVER: &str = "io.modelcontextprotocol/serverInfo";
const CATALOG_LIFETIME: u64 = 60_000;

#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall {
    pub id: Value,
    pub is_modern: bool,
    pub progress: Option<Value>,
    pub tool: String,
    pub arguments: Value,
}

#[derive(Debug, PartialEq)]
pub enum Action {
    Nothing,
    Reply(Value),
    List { id: Value, is_modern: bool },
    Call(ToolCall),
    Cancel(Value),
}

fn error(id: &Value, code: i64, message: &str, data: Option<Value>) -> Action {
    let mut body = json!({"code": code, "message": message});
    if let Some(data) = data {
        body["data"] = data;
    }
    Action::Reply(json!({"jsonrpc": "2.0", "id": id, "error": body}))
}

fn identity() -> Value {
    json!({"name": "slicer", "title": "Slicer", "version": env!("CARGO_PKG_VERSION")})
}

pub fn result(id: &Value, is_modern: bool, mut body: Map<String, Value>) -> Value {
    if is_modern {
        body.insert("resultType".into(), "complete".into());
        body.insert("_meta".into(), json!({META_SERVER: identity()}));
    }
    json!({"jsonrpc": "2.0", "id": id, "result": body})
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(fields) => fields,
        _ => Map::new(),
    }
}

pub fn handle(line: &[u8], tools: &Value) -> Action {
    let Ok(message) = serde_json::from_slice::<Value>(line) else {
        return error(&Value::Null, -32700, "the message is not valid JSON", None);
    };
    let Some(fields) = message.as_object() else {
        return error(&Value::Null, -32600, "one JSON object per line is expected", None);
    };
    let Some(method) = fields.get("method").and_then(Value::as_str) else {
        let is_answer = fields.contains_key("result") || fields.contains_key("error");
        return if is_answer { Action::Nothing } else { error(&Value::Null, -32600, "the method is missing", None) };
    };
    let empty = Value::Null;
    let parameters = fields.get("params").unwrap_or(&empty);
    let Some(id) = fields.get("id") else {
        return match (method, parameters.get("requestId")) {
            ("notifications/cancelled", Some(id)) => Action::Cancel(id.clone()),
            _ => Action::Nothing,
        };
    };
    if !(id.is_string() || id.is_i64() || id.is_u64()) {
        return error(&Value::Null, -32600, "the id must be a text or a whole number", None);
    }
    let requested = parameters.get("_meta").and_then(|meta| meta.get(META_VERSION)).and_then(Value::as_str);
    if let Some(requested) = requested.filter(|version| *version != MODERN && !LEGACY.contains(version)) {
        let data = json!({"requested": requested, "supported": supported()});
        return error(id, -32022, "Unsupported protocol version", Some(data));
    }
    let is_modern = requested == Some(MODERN);
    let reply = |body: Value| Action::Reply(result(id, is_modern, object(body)));
    match method {
        "server/discover" => {
            let mut body = object(json!({
                "supportedVersions": supported(),
                "capabilities": {"tools": {}},
                "instructions": instructions(),
                "ttlMs": CATALOG_LIFETIME,
                "cacheScope": "private",
            }));
            body.insert("serverInfo".into(), identity());
            Action::Reply(result(id, true, body))
        }
        "initialize" => {
            let wanted = parameters.get("protocolVersion").and_then(Value::as_str).unwrap_or_default();
            let version = LEGACY.into_iter().find(|version| *version == wanted).unwrap_or(LEGACY[0]);
            reply(json!({
                "protocolVersion": version,
                "capabilities": {"tools": {"listChanged": true}},
                "serverInfo": identity(),
                "instructions": instructions(),
            }))
        }
        "ping" => reply(json!({})),
        "tools/list" => Action::List { id: id.clone(), is_modern },
        "tools/call" => {
            let name = parameters.get("name").and_then(Value::as_str).unwrap_or_default();
            let has =
                |tools: &Value| tools.as_array().is_some_and(|tools| tools.iter().any(|tool| tool["name"] == name));
            let known = has(tools) || has(catalog());
            if !known {
                return error(
                    id,
                    -32602,
                    &format!("unknown tool: {}", name.chars().take(60).collect::<String>()),
                    None,
                );
            }
            let arguments = parameters.get("arguments").filter(|value| !value.is_null()).cloned();
            Action::Call(ToolCall {
                id: id.clone(),
                is_modern,
                progress: parameters.get("_meta").and_then(|meta| meta.get("progressToken")).cloned(),
                tool: name.to_owned(),
                arguments: arguments.unwrap_or_else(|| json!({})),
            })
        }
        _ => error(id, -32601, "unknown method", None),
    }
}

pub fn tool_list(id: &Value, is_modern: bool, tools: &Value) -> Value {
    let mut body = object(json!({"tools": tools}));
    if is_modern {
        body.insert("ttlMs".into(), CATALOG_LIFETIME.into());
        body.insert("cacheScope".into(), "private".into());
    }
    result(id, is_modern, body)
}

fn supported() -> Vec<&'static str> {
    std::iter::once(MODERN).chain(LEGACY).collect()
}

pub fn tool_result(call: &ToolCall, data: &Value, failed: bool, picture: Option<&Value>) -> Value {
    let mut content = vec![json!({"type": "text", "text": data.to_string()})];
    if let Some(picture) = picture.filter(|picture| picture.is_object()) {
        content.push(json!({"type": "image", "data": picture["base64"], "mimeType": picture["kind"]}));
    }
    let body = object(json!({"content": content, "isError": failed}));
    result(&call.id, call.is_modern, body)
}

pub fn progress(token: &Value, step: u64, stage: &str) -> Value {
    json!({"jsonrpc": "2.0", "method": "notifications/progress",
        "params": {"progressToken": token, "progress": step, "message": stage}})
}
