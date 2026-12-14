//! MCP tool definitions, JSON schemas, and strict argument validation.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const CONFIRM_CLEAR: &str =
    "ask the user before clearing upcoming tracks, then pass confirm: true";

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct McpTrack {
    pub video_id: String,
    pub collection_id: String,
    pub subtitle: String,
    pub title: String,
    pub artists: String,
    pub album: String,
    pub duration: String,
    pub kind: String,
    pub rating: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct McpState {
    pub track: McpTrack,
    pub status: String,
    pub position_seconds: f64,
    pub current_index: i64,
    pub queue_total: usize,
    pub shuffle: bool,
    pub repeat: u8,
    pub volume: f64,
    pub seeking: bool,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub playback_error: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct McpItems {
    pub items: Vec<McpTrack>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct McpPage {
    pub items: Vec<McpTrack>,
    pub total: usize,
    pub offset: usize,
    pub current_index: i64,
    pub recommendations_start: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct ToolAnnotations {
    #[serde(rename = "readOnlyHint")]
    pub read_only: bool,
    #[serde(rename = "destructiveHint")]
    pub destructive: bool,
    #[serde(rename = "idempotentHint")]
    pub idempotent: bool,
    #[serde(rename = "openWorldHint")]
    pub open_world: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct ToolDefinition {
    pub name: &'static str,
    pub description: &'static str,
    #[serde(rename = "inputSchema")]
    pub input: Value,
    #[serde(rename = "outputSchema")]
    pub output: Value,
    pub annotations: ToolAnnotations,
}

fn obj(fields: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": fields,
        "required": required,
        "additionalProperties": false,
    })
}

fn ann(read_only: bool, destructive: bool, idempotent: bool, open_world: bool) -> ToolAnnotations {
    ToolAnnotations {
        read_only,
        destructive,
        idempotent,
        open_world,
    }
}

pub fn tool_definitions() -> Vec<ToolDefinition> {
    let text = json!({"type": "string"});
    let boolean = json!({"type": "boolean"});
    let index = json!({"type": "integer", "minimum": 0});
    let video_id = json!({"type": "string", "pattern": "^[A-Za-z0-9_-]{11}$"});
    let collection_id = json!({"type": "string", "pattern": "^(MPR|OL|VL|PL|UC)[A-Za-z0-9_-]{1,197}$"});
    let rating = json!({"type": "string", "enum": ["like", "dislike", "none"]});

    let track = obj(
        json!({
            "video_id": text,
            "collection_id": text,
            "subtitle": text,
            "title": text,
            "artists": text,
            "album": text,
            "duration": text,
            "kind": text,
            "rating": {"type": "string", "enum": ["like", "dislike", "none", "unknown"]},
        }),
        &[
            "video_id",
            "collection_id",
            "subtitle",
            "title",
            "artists",
            "album",
            "duration",
            "kind",
            "rating",
        ],
    );

    let state = obj(
        json!({
            "track": track,
            "status": {"type": "string", "enum": ["stopped", "loading", "playing", "paused"]},
            "position_seconds": {"type": "number"},
            "current_index": {"type": "integer", "minimum": -1},
            "queue_total": index,
            "shuffle": boolean,
            "repeat": {"type": "integer", "enum": [0, 1, 2]},
            "volume": {"type": "number", "minimum": 0, "maximum": 100},
            "seeking": boolean,
            "playback_error": text,
        }),
        &[
            "track",
            "status",
            "position_seconds",
            "current_index",
            "queue_total",
            "shuffle",
            "repeat",
            "volume",
            "seeking",
        ],
    );

    let items = obj(json!({"items": {"type": "array", "items": track}}), &["items"]);
    let page = obj(
        json!({
            "items": {"type": "array", "items": track},
            "total": index,
            "offset": index,
            "recommendations_start": {"type": "integer", "minimum": -1},
            "current_index": {"type": "integer", "minimum": -1},
        }),
        &["items", "total", "offset", "current_index", "recommendations_start"],
    );

    let mut play_now = obj(
        json!({
            "video_id": video_id,
            "collection_id": collection_id,
            "shuffle": boolean,
        }),
        &[],
    );
    play_now["oneOf"] = json!([
        {"required": ["video_id"], "not": {"anyOf": [{"required": ["collection_id"]}, {"required": ["shuffle"]}]}},
        {"required": ["collection_id"], "not": {"required": ["video_id"]}},
    ]);

    vec![
        ToolDefinition {
            name: "now_playing",
            description: "Read the current track and playback state. The track ID is empty when no track is loaded.",
            input: obj(json!({}), &[]),
            output: state.clone(),
            annotations: ann(true, false, true, false),
        },
        ToolDefinition {
            name: "queue_list",
            description: "Read the queue in playback order. Offset defaults to 0 and limit to 20 (max 50).",
            input: obj(json!({"offset": index, "limit": {"type": "integer", "minimum": 1, "maximum": 50}}), &[]),
            output: page,
            annotations: ann(true, false, true, false),
        },
        ToolDefinition {
            name: "search",
            description: "Search YouTube Music for songs (default), videos, albums, playlists, artists, or all. Use video_id to play or queue tracks, or collection_id with play_now.",
            input: obj(
                json!({
                    "query": {"type": "string", "minLength": 1, "maxLength": 200},
                    "kind": {"type": "string", "enum": ["songs", "videos", "albums", "playlists", "artists", "all"]},
                }),
                &["query"],
            ),
            output: items,
            annotations: ann(true, false, false, true),
        },
        ToolDefinition {
            name: "playback",
            description: "Play, pause, toggle playback, or go to the next or previous track. Returns the playback state.",
            input: obj(json!({"action": {"type": "string", "enum": ["play", "pause", "toggle", "next", "previous"]}}), &["action"]),
            output: state.clone(),
            annotations: ann(false, false, false, true),
        },
        ToolDefinition {
            name: "play_now",
            description: "Use one video_id to play a track immediately, or one collection_id to replace the queue with an album, playlist, or artist tracks. Shuffle is available for collections and defaults to false.",
            input: play_now,
            output: state.clone(),
            annotations: ann(false, true, false, true),
        },
        ToolDefinition {
            name: "queue_add",
            description: "Add tracks in the given order. Use next to insert after the current track or end to append. Adding to an empty queue starts playback.",
            input: obj(
                json!({
                    "video_ids": {"type": "array", "items": video_id, "minItems": 1, "maxItems": 10},
                    "position": {"type": "string", "enum": ["next", "end"]},
                }),
                &["video_ids", "position"],
            ),
            output: state.clone(),
            annotations: ann(false, false, false, true),
        },
        ToolDefinition {
            name: "queue_remove",
            description: "Remove one entry by its queue index. The current track cannot be removed. Read queue_list again before removing another entry.",
            input: obj(json!({"index": index}), &["index"]),
            output: state.clone(),
            annotations: ann(false, true, false, false),
        },
        ToolDefinition {
            name: "queue_move",
            description: "Move an upcoming entry to its final queue index. Read queue_list again before another move.",
            input: obj(json!({"index": index, "to": index}), &["index", "to"]),
            output: state.clone(),
            annotations: ann(false, false, false, false),
        },
        ToolDefinition {
            name: "queue_clear",
            description: "Remove upcoming tracks and keep the current track. Requires confirm: true and an explicit request from the user.",
            input: obj(json!({"confirm": {"type": "boolean", "const": true}}), &["confirm"]),
            output: state.clone(),
            annotations: ann(false, true, true, false),
        },
        ToolDefinition {
            name: "seek",
            description: "Seek to an absolute position in seconds in the current track. Start playback first.",
            input: obj(json!({"seconds": {"type": "number", "minimum": 0, "maximum": 86400}}), &["seconds"]),
            output: state.clone(),
            annotations: ann(false, false, true, false),
        },
        ToolDefinition {
            name: "set_volume",
            description: "Set Mochy Desktop's volume from 0 to 100 and save it for the next launch.",
            input: obj(json!({"volume": {"type": "number", "minimum": 0, "maximum": 100}}), &["volume"]),
            output: state.clone(),
            annotations: ann(false, false, true, false),
        },
        ToolDefinition {
            name: "set_shuffle",
            description: "Enable or disable shuffle for the upcoming queue.",
            input: obj(json!({"enabled": boolean}), &["enabled"]),
            output: state.clone(),
            annotations: ann(false, false, true, false),
        },
        ToolDefinition {
            name: "set_repeat",
            description: "Set repeat to 0 (off) or 1/2 (repeat current track).",
            input: obj(json!({"mode": {"type": "integer", "enum": [0, 1, 2]}}), &["mode"]),
            output: state.clone(),
            annotations: ann(false, false, true, false),
        },
        ToolDefinition {
            name: "like",
            description: "Set a track rating to like or none (or dislike to remove like in local library). Defaults to the current track.",
            input: obj(json!({"video_id": video_id, "rating": rating}), &["rating"]),
            output: obj(json!({"video_id": video_id, "rating": rating}), &["video_id", "rating"]),
            annotations: ann(false, true, true, true),
        },
        ToolDefinition {
            name: "start_radio",
            description: "Replace upcoming tracks with a radio seeded from a track. Defaults to the current track.",
            input: obj(json!({"video_id": video_id}), &[]),
            output: state,
            annotations: ann(false, true, false, true),
        },
    ]
}

pub fn known_tool(name: &str) -> bool {
    tool_definitions().iter().any(|t| t.name == name)
}

pub fn is_valid_video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn is_valid_collection_id(id: &str) -> bool {
    let prefixes = ["MPR", "OL", "VL", "PL", "UC"];
    let Some(prefix) = prefixes.iter().find(|p| id.starts_with(*p)) else {
        return false;
    };
    let rest = &id[prefix.len()..];
    !rest.is_empty()
        && rest.len() <= 197
        && rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn decode_args<T: serde::de::DeserializeOwned>(name: &str, raw: &Value) -> Result<T, String> {
    let defs = tool_definitions();
    let Some(tool) = defs.iter().find(|t| t.name == name) else {
        return Err("unknown tool; list the Mochy tools and use a listed name".into());
    };
    let obj_val = match raw {
        Value::Null => serde_json::Map::new(),
        Value::Object(map) => map.clone(),
        _ => return Err("arguments must be an object".into()),
    };

    if let Some(required) = tool.input.get("required").and_then(Value::as_array) {
        for req in required.iter().filter_map(Value::as_str) {
            match obj_val.get(req) {
                None | Some(Value::Null) => {
                    if req == "confirm" {
                        return Err(CONFIRM_CLEAR.into());
                    }
                    return Err(format!("missing argument: {req}"));
                }
                _ => {}
            }
        }
    }

    let props = tool
        .input
        .get("properties")
        .and_then(Value::as_object)
        .ok_or_else(|| "invalid tool schema".to_string())?;
    for (key, value) in &obj_val {
        if !props.contains_key(key) || value.is_null() {
            return Err(format!("invalid argument: {key}"));
        }
    }

    serde_json::from_value(Value::Object(obj_val)).map_err(|e| format!("invalid arguments: {e}"))
}
