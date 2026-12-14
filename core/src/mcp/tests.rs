use super::protocol::{McpSession, PROTOCOL_VERSION};
use super::tools::{decode_args, is_valid_collection_id, is_valid_video_id, CONFIRM_CLEAR};
use super::transport::{call_ipc, mcp_config_json, serve_stdio, Endpoint, Limiter, McpHandler, McpServer};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[test]
fn validates_video_and_collection_ids() {
    assert!(is_valid_video_id("dQw4w9WgXcQ"));
    assert!(!is_valid_video_id("short"));
    assert!(is_valid_collection_id("MPREb_abc123"));
    assert!(is_valid_collection_id("VLPL12345"));
    assert!(is_valid_collection_id("UCxyz_987"));
    assert!(!is_valid_collection_id("bad_id"));
}

#[test]
fn decode_args_enforces_confirm_clear_and_unknown_keys() {
    let err = decode_args::<Value>("queue_clear", &json!({})).unwrap_err();
    assert_eq!(err, CONFIRM_CLEAR);

    let err = decode_args::<Value>("now_playing", &json!({"extra": 1})).unwrap_err();
    assert!(err.contains("invalid argument"));

    let ok: Value = decode_args("queue_clear", &json!({"confirm": true})).unwrap();
    assert_eq!(ok["confirm"], json!(true));
}

#[test]
fn limiter_enforces_gap_and_minute_window() {
    let mut lim = Limiter::default();
    let t0 = Instant::now();
    assert_eq!(lim.allow_after(t0, 2, Duration::from_secs(2), 1), Duration::ZERO);
    let wait = lim.allow_after(t0 + Duration::from_millis(500), 2, Duration::from_secs(2), 1);
    assert!(wait >= Duration::from_millis(1400));
    assert_eq!(lim.allow_after(t0 + Duration::from_secs(2), 2, Duration::from_secs(2), 1), Duration::ZERO);
    let min_wait = lim.allow_after(t0 + Duration::from_secs(4), 2, Duration::from_secs(2), 1);
    assert!(min_wait >= Duration::from_secs(55));
}

#[tokio::test]
async fn protocol_requires_initialize_and_supports_legacy_batch() {
    let mut session = McpSession::new("1.0.5");
    let uninit = session
        .dispatch(br#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#, |_, _| async {
            Ok(json!({}))
        })
        .await
        .unwrap();
    let uninit_v: Value = serde_json::from_slice(&uninit).unwrap();
    assert_eq!(uninit_v["error"]["code"], -32002);

    let init = session
        .dispatch(
            br#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}"#,
            |_, _| async { Ok(json!({})) },
        )
        .await
        .unwrap();
    let init_v: Value = serde_json::from_slice(&init).unwrap();
    assert_eq!(init_v["result"]["protocolVersion"], PROTOCOL_VERSION);
    assert_eq!(init_v["result"]["serverInfo"]["name"], "mochy");

    let list = session
        .dispatch(br#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#, |_, _| async {
            Ok(json!({}))
        })
        .await
        .unwrap();
    let list_v: Value = serde_json::from_slice(&list).unwrap();
    assert_eq!(list_v["result"]["tools"].as_array().unwrap().len(), 15);
}

#[tokio::test]
async fn ipc_and_stdio_bridge_round_trip() {
    let dir = std::env::temp_dir().join(format!("mochy-mcp-test-{}", uuid::Uuid::new_v4()));
    let _ = std::fs::create_dir_all(&dir);
    let ep = Endpoint::TcpFile(dir.join("endpoint.json"));

    let handler: McpHandler = Arc::new(|name, _args| {
        Box::pin(async move {
            Ok(json!({
                "tool": name,
                "status": "playing",
            }))
        })
    });
    let server = McpServer::start_at(ep.clone(), handler, Arc::new(|_| {}))
        .await
        .unwrap();

    let res = call_ipc(&ep, "now_playing", json!({})).await.unwrap();
    assert_eq!(res["tool"], "now_playing");

    let input = format!(
        "{}\n{}\n",
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":PROTOCOL_VERSION}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"now_playing","arguments":{}}}),
    );
    let mut output = Vec::new();
    serve_stdio(input.as_bytes(), &mut output, "1.0.5", Some(ep.clone()))
        .await
        .unwrap();
    let out_str = String::from_utf8(output).unwrap();
    let lines: Vec<Value> = out_str
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[1]["result"]["structuredContent"]["status"], "playing");

    server.close();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn config_json_formats_command() {
    let cfg = mcp_config_json(Path::new("/usr/local/bin/mochy-native"));
    let parsed: Value = serde_json::from_str(&cfg).unwrap();
    assert_eq!(parsed["mcpServers"]["mochy"]["args"], json!(["--mcp"]));
}
