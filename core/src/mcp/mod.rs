//! Local Model Context Protocol (MCP) server for Mochy Desktop.

pub mod protocol;
pub mod tools;
pub mod transport;

#[cfg(test)]
mod tests;

pub use protocol::{McpSession, INSTRUCTIONS, PROTOCOL_VERSION};
pub use tools::{
    decode_args, known_tool, tool_definitions, McpItems, McpPage, McpState, McpTrack,
    CONFIRM_CLEAR,
};
pub use transport::{
    call_ipc, default_endpoint, mcp_config_json, mcp_launch_for, mcp_setup_prompt, serve_stdio,
    serve_stdio_sync, Endpoint, Limiter, McpHandler, McpServer, McpStatus,
};
