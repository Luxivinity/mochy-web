//! JSON-RPC 2.0 MCP session dispatcher matching Echo Music Desktop's protocol surface.

use serde::Deserialize;
use serde_json::{json, Value};

use super::tools::{known_tool, tool_definitions};

pub const PROTOCOL_VERSION: &str = "2025-11-25";

pub const INSTRUCTIONS: &str = "Read now_playing before changing playback or the queue. Queue indexes are zero-based; use queue_list to check them before editing. Use video_id values from search or queue_list. A collection_id from search replaces the queue in play_now. start_radio also replaces upcoming tracks. Previous restarts the current track after 3 seconds. Clear the upcoming queue only at the user's request; pass confirm: true. Read up to 50 queue items per page. Search returns up to 10 items, with 10 searches per minute and a 6-second gap. Next, previous, track play_now and start_radio share 20 calls per minute and a 2-second gap. Collection play_now allows 10 calls per minute with a 3-second gap. Ratings allow 10 calls per minute. Local commands share 120 calls per minute. Queue additions allow 1 to 10 IDs per call and 30 IDs per minute. If told to wait, wait that long and retry once.";

#[derive(Deserialize)]
struct RpcRequest {
    jsonrpc: String,
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Deserialize)]
struct InitParams {
    #[serde(rename = "protocolVersion")]
    protocol_version: String,
}

#[derive(Deserialize)]
struct ListParams {
    #[serde(default)]
    cursor: Option<String>,
}

#[derive(Deserialize)]
struct ToolCallParams {
    name: String,
    #[serde(default)]
    arguments: Value,
}

fn encode(id: Value, result: Option<Value>, code: i64, message: &str) -> Vec<u8> {
    let mut obj = serde_json::Map::new();
    obj.insert("jsonrpc".into(), Value::String("2.0".into()));
    obj.insert("id".into(), id);
    if code != 0 {
        obj.insert("error".into(), json!({"code": code, "message": message}));
    } else {
        obj.insert("result".into(), result.unwrap_or(Value::Null));
    }
    serde_json::to_vec(&Value::Object(obj)).unwrap_or_else(|_| {
        br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32603,"message":"Internal error"}}"#.to_vec()
    })
}

pub struct McpSession {
    version: String,
    protocol: String,
}

impl McpSession {
    pub fn new(version: impl Into<String>) -> Self {
        let version = version.into();
        Self {
            version: if version.is_empty() { "development".into() } else { version },
            protocol: String::new(),
        }
    }

    fn legacy(&self) -> bool {
        self.protocol == "2024-11-05" || self.protocol == "2025-03-26"
    }

    pub async fn dispatch<F, Fut>(&mut self, data: &[u8], handler: F) -> Option<Vec<u8>>
    where
        F: Fn(String, Value) -> Fut,
        Fut: std::future::Future<Output = Result<Value, String>>,
    {
        let trimmed = std::str::from_utf8(data).ok()?.trim();
        if trimmed.is_empty() {
            return None;
        }
        let parsed: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => return Some(encode(Value::Null, None, -32700, "Parse error")),
        };
        if let Value::Array(batch) = parsed {
            if self.legacy() && !batch.is_empty() {
                let mut replies = Vec::with_capacity(batch.len());
                for entry in batch {
                    if let Some(reply) = self.dispatch_value(entry, &handler).await {
                        if let Ok(v) = serde_json::from_slice::<Value>(&reply) {
                            replies.push(v);
                        }
                    }
                }
                if replies.is_empty() {
                    return None;
                }
                return serde_json::to_vec(&replies).ok();
            }
            return Some(encode(Value::Null, None, -32600, "Invalid request"));
        }
        self.dispatch_value(parsed, &handler).await
    }

    async fn dispatch_value<F, Fut>(&mut self, value: Value, handler: &F) -> Option<Vec<u8>>
    where
        F: Fn(String, Value) -> Fut,
        Fut: std::future::Future<Output = Result<Value, String>>,
    {
        let Ok(req) = serde_json::from_value::<RpcRequest>(value) else {
            return Some(encode(Value::Null, None, -32600, "Invalid request"));
        };
        if req.jsonrpc != "2.0" || req.method.is_empty() {
            return Some(encode(Value::Null, None, -32600, "Invalid request"));
        }
        let Some(id) = req.id else {
            return None;
        };
        if !(id.is_string() || id.is_number()) {
            return Some(encode(Value::Null, None, -32600, "Invalid request"));
        }

        if self.protocol.is_empty() && req.method.starts_with("tools/") {
            return Some(encode(id, None, -32002, "Server not initialized"));
        }

        match req.method.as_str() {
            "initialize" => {
                if !self.protocol.is_empty() {
                    return Some(encode(id, None, -32600, "Server already initialized"));
                }
                let Ok(params) = serde_json::from_value::<InitParams>(req.params) else {
                    return Some(encode(id, None, -32602, "Invalid params"));
                };
                if params.protocol_version.is_empty() {
                    return Some(encode(id, None, -32602, "Invalid params"));
                }
                let negotiated = match params.protocol_version.as_str() {
                    PROTOCOL_VERSION | "2025-06-18" | "2025-03-26" | "2024-11-05" => {
                        params.protocol_version
                    }
                    _ => PROTOCOL_VERSION.to_string(),
                };
                self.protocol = negotiated.clone();
                Some(encode(
                    id,
                    Some(json!({
                        "protocolVersion": negotiated,
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "mochy", "version": self.version},
                        "instructions": INSTRUCTIONS,
                    })),
                    0,
                    "",
                ))
            }
            "ping" => Some(encode(id, Some(json!({})), 0, "")),
            "tools/list" => {
                if !req.params.is_null() {
                    let Ok(params) = serde_json::from_value::<ListParams>(req.params) else {
                        return Some(encode(id, None, -32602, "Invalid params"));
                    };
                    if params.cursor.as_deref().is_some_and(|c| !c.is_empty()) {
                        return Some(encode(id, None, -32602, "Invalid cursor"));
                    }
                }
                let defs = tool_definitions();
                if self.legacy() {
                    let items: Vec<Value> = defs
                        .into_iter()
                        .map(|t| {
                            let mut entry = json!({
                                "name": t.name,
                                "description": t.description,
                                "inputSchema": t.input,
                            });
                            if self.protocol == "2025-03-26" {
                                entry["annotations"] = serde_json::to_value(t.annotations).unwrap_or(Value::Null);
                            }
                            entry
                        })
                        .collect();
                    return Some(encode(id, Some(json!({"tools": items})), 0, ""));
                }
                Some(encode(id, Some(json!({"tools": defs})), 0, ""))
            }
            "tools/call" => {
                let Ok(params) = serde_json::from_value::<ToolCallParams>(req.params) else {
                    return Some(encode(id, None, -32602, "Invalid params"));
                };
                if params.name.is_empty()
                    || (!params.arguments.is_null() && !params.arguments.is_object())
                {
                    return Some(encode(id, None, -32602, "Invalid params"));
                }
                if !known_tool(&params.name) {
                    return Some(encode(id, None, -32602, "Unknown tool; use tools/list"));
                }
                let args = if params.arguments.is_null() {
                    json!({})
                } else {
                    params.arguments
                };
                match handler(params.name, args).await {
                    Ok(result) => {
                        let text = serde_json::to_string(&result).unwrap_or_else(|_| "{}".into());
                        let mut reply = json!({
                            "content": [{"type": "text", "text": text}],
                        });
                        if !self.legacy() {
                            reply["structuredContent"] = result;
                        }
                        Some(encode(id, Some(reply), 0, ""))
                    }
                    Err(err) => Some(encode(
                        id,
                        Some(json!({
                            "isError": true,
                            "content": [{"type": "text", "text": err}],
                        })),
                        0,
                        "",
                    )),
                }
            }
            _ => Some(encode(id, None, -32601, "Method not found")),
        }
    }
}
