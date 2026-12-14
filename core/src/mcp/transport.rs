//! Local IPC server, stdio MCP bridge, rate limiter, and client config helpers.

use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::watch;

use super::protocol::McpSession;

pub const REQUEST_LIMIT: usize = 64 << 10;
pub const RESULT_LIMIT: usize = 1 << 20;
pub const CONNECTION_LIMIT: usize = 4;
pub const CALL_TIMEOUT: Duration = Duration::from_secs(30);

pub type McpHandler = Arc<
    dyn Fn(String, Value) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send>>
        + Send
        + Sync,
>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Endpoint {
    #[cfg(unix)]
    Unix(PathBuf),
    TcpFile(PathBuf),
}

pub fn default_endpoint() -> Result<Endpoint, String> {
    #[cfg(unix)]
    {
        let uid = nix_uid();
        let base = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        let mut path = base.join(format!("mochy-mcp-{uid}")).join("control.sock");
        if path.to_string_lossy().len() >= 104 {
            path = PathBuf::from("/tmp").join(format!("mochy-mcp-{uid}")).join("control.sock");
        }
        if path.to_string_lossy().len() >= 104 {
            return Err("Mochy MCP socket path is too long; shorten XDG_RUNTIME_DIR".into());
        }
        Ok(Endpoint::Unix(path))
    }
    #[cfg(not(unix))]
    {
        let dir = dirs::data_local_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("mochy");
        Ok(Endpoint::TcpFile(dir.join("mcp-endpoint.json")))
    }
}

#[cfg(unix)]
fn nix_uid() -> u32 {
    // whoami::username or std::os::unix::fs::MetadataExt on /proc/self
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/proc/self")
        .or_else(|_| dirs::home_dir().map(std::fs::metadata).transpose().map(|m| m.ok_or_else(|| std::io::Error::other("")))?)
        .map(|m| m.uid())
        .unwrap_or(0)
}

#[derive(Serialize, Deserialize)]
struct ToolCallIpc {
    name: String,
    #[serde(default)]
    arguments: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
struct IpcResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct TcpEndpointMeta {
    host: String,
    port: u16,
    token: String,
    pid: u32,
}

#[derive(Clone, Debug, Default)]
pub struct McpStatus {
    pub listening: bool,
    pub clients: usize,
    pub failure: String,
    pub last_tool: String,
    pub last_failed: bool,
    pub last_at_hms: String,
}

pub struct McpServer {
    stop_tx: watch::Sender<bool>,
    endpoint: Endpoint,
    status: Arc<Mutex<McpStatus>>,
    clients: Arc<AtomicUsize>,
    stopped: AtomicBool,
}

impl McpServer {
    pub async fn start(
        handler: McpHandler,
        on_change: Arc<dyn Fn(McpStatus) + Send + Sync>,
    ) -> Result<Self, String> {
        let endpoint = default_endpoint()?;
        Self::start_at(endpoint, handler, on_change).await
    }

    pub async fn start_at(
        endpoint: Endpoint,
        handler: McpHandler,
        on_change: Arc<dyn Fn(McpStatus) + Send + Sync>,
    ) -> Result<Self, String> {
        let (stop_tx, stop_rx) = watch::channel(false);
        let clients = Arc::new(AtomicUsize::new(0));
        let status = Arc::new(Mutex::new(McpStatus {
            listening: true,
            ..McpStatus::default()
        }));

        match &endpoint {
            #[cfg(unix)]
            Endpoint::Unix(path) => {
                if let Some(parent) = path.parent() {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::create_dir_all(parent).map_err(|e| format!("create MCP socket dir: {e}"))?;
                    let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
                }
                if path.exists() {
                    match tokio::net::UnixStream::connect(path).await {
                        Ok(_) => return Err("another Mochy Desktop instance is already listening".into()),
                        Err(_) => {
                            let _ = std::fs::remove_file(path);
                        }
                    }
                }
                let listener = tokio::net::UnixListener::bind(path)
                    .map_err(|e| format!("bind MCP Unix socket: {e}"))?;
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
                }
                spawn_unix_accept(
                    listener,
                    path.clone(),
                    stop_rx,
                    clients.clone(),
                    status.clone(),
                    handler,
                    on_change.clone(),
                );
            }
            Endpoint::TcpFile(path) => {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                    .await
                    .map_err(|e| format!("bind MCP local listener: {e}"))?;
                let port = listener
                    .local_addr()
                    .map_err(|e| format!("read MCP port: {e}"))?
                    .port();
                let token = random_hex_token()?;
                write_tcp_meta(
                    path,
                    &TcpEndpointMeta {
                        host: "127.0.0.1".into(),
                        port,
                        token: token.clone(),
                        pid: std::process::id(),
                    },
                )?;
                spawn_tcp_accept(
                    listener,
                    path.clone(),
                    token,
                    stop_rx,
                    clients.clone(),
                    status.clone(),
                    handler,
                    on_change.clone(),
                );
            }
        }

        if let Ok(s) = status.lock() {
            on_change(s.clone());
        }

        Ok(Self {
            stop_tx,
            endpoint,
            status,
            clients,
            stopped: AtomicBool::new(false),
        })
    }

    pub fn status(&self) -> McpStatus {
        self.status.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn close(&self) {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = self.stop_tx.send(true);
        if let Ok(mut s) = self.status.lock() {
            s.listening = false;
            s.clients = 0;
        }
        match &self.endpoint {
            #[cfg(unix)]
            Endpoint::Unix(path) => {
                let _ = std::fs::remove_file(path);
            }
            Endpoint::TcpFile(path) => {
                let _ = std::fs::remove_file(path);
            }
        }
        let _ = self.clients.load(Ordering::Relaxed);
    }
}

impl Drop for McpServer {
    fn drop(&mut self) {
        self.close();
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn random_hex_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "failed to generate MCP auth token".to_string())?;
    let mut out = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

fn write_tcp_meta(path: &Path, meta: &TcpEndpointMeta) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create MCP config dir: {e}"))?;
    }
    let json = serde_json::to_string_pretty(meta).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json).map_err(|e| format!("write MCP endpoint file: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("save MCP endpoint file: {e}"))?;
    Ok(())
}

fn update_status(
    status: &Arc<Mutex<McpStatus>>,
    on_change: &Arc<dyn Fn(McpStatus) + Send + Sync>,
    f: impl FnOnce(&mut McpStatus),
) {
    let snap = {
        let Ok(mut guard) = status.lock() else { return };
        f(&mut guard);
        guard.clone()
    };
    on_change(snap);
}

#[cfg(unix)]
fn spawn_unix_accept(
    listener: tokio::net::UnixListener,
    path: PathBuf,
    mut stop_rx: watch::Receiver<bool>,
    clients: Arc<AtomicUsize>,
    status: Arc<Mutex<McpStatus>>,
    handler: McpHandler,
    on_change: Arc<dyn Fn(McpStatus) + Send + Sync>,
) {
    let expected_uid = nix_uid();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
                        let _ = std::fs::remove_file(&path);
                        return;
                    }
                }
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else {
                        update_status(&status, &on_change, |s| {
                            s.listening = false;
                            s.failure = "MCP listener closed".into();
                        });
                        return;
                    };
                    if stream.peer_cred().ok().map(|c| c.uid()).is_some_and(|u| u != expected_uid) {
                        continue;
                    }
                    if clients.load(Ordering::Relaxed) >= CONNECTION_LIMIT {
                        continue;
                    }
                    let n = clients.fetch_add(1, Ordering::SeqCst) + 1;
                    update_status(&status, &on_change, |s| s.clients = n);
                    let (clients, status, handler, on_change) = (clients.clone(), status.clone(), handler.clone(), on_change.clone());
                    tokio::spawn(async move {
                        let (reader, writer) = tokio::io::split(stream);
                        serve_ipc_conn(reader, writer, None, &status, &handler, &on_change).await;
                        let n = clients.fetch_sub(1, Ordering::SeqCst).saturating_sub(1);
                        update_status(&status, &on_change, |s| s.clients = n);
                    });
                }
            }
        }
    });
}

fn spawn_tcp_accept(
    listener: tokio::net::TcpListener,
    path: PathBuf,
    token: String,
    mut stop_rx: watch::Receiver<bool>,
    clients: Arc<AtomicUsize>,
    status: Arc<Mutex<McpStatus>>,
    handler: McpHandler,
    on_change: Arc<dyn Fn(McpStatus) + Send + Sync>,
) {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
                        let _ = std::fs::remove_file(&path);
                        return;
                    }
                }
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else {
                        update_status(&status, &on_change, |s| {
                            s.listening = false;
                            s.failure = "MCP listener closed".into();
                        });
                        return;
                    };
                    if clients.load(Ordering::Relaxed) >= CONNECTION_LIMIT {
                        continue;
                    }
                    let n = clients.fetch_add(1, Ordering::SeqCst) + 1;
                    update_status(&status, &on_change, |s| s.clients = n);
                    let (clients, status, handler, on_change, token) = (
                        clients.clone(),
                        status.clone(),
                        handler.clone(),
                        on_change.clone(),
                        token.clone(),
                    );
                    tokio::spawn(async move {
                        let (reader, writer) = tokio::io::split(stream);
                        serve_ipc_conn(reader, writer, Some(&token), &status, &handler, &on_change).await;
                        let n = clients.fetch_sub(1, Ordering::SeqCst).saturating_sub(1);
                        update_status(&status, &on_change, |s| s.clients = n);
                    });
                }
            }
        }
    });
}

async fn serve_ipc_conn<R, W>(
    reader: R,
    mut writer: W,
    expected_token: Option<&str>,
    status: &Arc<Mutex<McpStatus>>,
    handler: &McpHandler,
    on_change: &Arc<dyn Fn(McpStatus) + Send + Sync>,
) where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut lines = BufReader::new(reader.take((REQUEST_LIMIT + 2) as u64)).lines();
    let Ok(Ok(Some(line))) = tokio::time::timeout(Duration::from_secs(2), lines.next_line()).await else {
        return;
    };
    let response = match serde_json::from_str::<ToolCallIpc>(&line) {
        Err(_) => IpcResponse {
            result: None,
            error: Some("invalid Mochy tool request".into()),
        },
        Ok(req) if req.name.is_empty() => IpcResponse {
            result: None,
            error: Some("invalid Mochy tool request".into()),
        },
        Ok(req) => {
            if let Some(expected) = expected_token {
                let ok = req
                    .token
                    .as_deref()
                    .is_some_and(|got| constant_time_eq(got.as_bytes(), expected.as_bytes()));
                if !ok {
                    IpcResponse {
                        result: None,
                        error: Some("unauthorized Mochy MCP request".into()),
                    }
                } else {
                    run_tool_call(req.name, req.arguments, status, handler, on_change).await
                }
            } else {
                run_tool_call(req.name, req.arguments, status, handler, on_change).await
            }
        }
    };
    if let Ok(mut bytes) = serde_json::to_vec(&response) {
        bytes.push(b'\n');
        let _ = tokio::time::timeout(CALL_TIMEOUT, writer.write_all(&bytes)).await;
        let _ = writer.flush().await;
    }
}

async fn run_tool_call(
    name: String,
    args: Value,
    status: &Arc<Mutex<McpStatus>>,
    handler: &McpHandler,
    on_change: &Arc<dyn Fn(McpStatus) + Send + Sync>,
) -> IpcResponse {
    let outcome = tokio::time::timeout(CALL_TIMEOUT, handler(name.clone(), args)).await;
    let (resp, failed) = match outcome {
        Ok(Ok(value)) => (
            IpcResponse {
                result: Some(value),
                error: None,
            },
            false,
        ),
        Ok(Err(err)) => (
            IpcResponse {
                result: None,
                error: Some(err),
            },
            true,
        ),
        Err(_) => (
            IpcResponse {
                result: None,
                error: Some("Mochy Desktop timed out executing the tool".into()),
            },
            true,
        ),
    };
    let hms = chrono::Local::now().format("%H:%M:%S").to_string();
    update_status(status, on_change, |s| {
        s.last_tool = name;
        s.last_failed = failed;
        s.last_at_hms = hms;
    });
    resp
}

pub async fn call_ipc(endpoint: &Endpoint, name: &str, arguments: Value) -> Result<Value, String> {
    let mut req = ToolCallIpc {
        name: name.to_string(),
        arguments,
        token: None,
    };

    let (mut reader, mut writer): (Box<dyn AsyncRead + Unpin + Send>, Box<dyn AsyncWrite + Unpin + Send>) = match endpoint {
        #[cfg(unix)]
        Endpoint::Unix(path) => {
            let stream = tokio::net::UnixStream::connect(path)
                .await
                .map_err(|_| "start Mochy Desktop and enable Settings > Integrations > Local MCP server".to_string())?;
            let (r, w) = tokio::io::split(stream);
            (Box::new(r), Box::new(w))
        }
        Endpoint::TcpFile(path) => {
            let raw = std::fs::read_to_string(path)
                .map_err(|_| "start Mochy Desktop and enable Settings > Integrations > Local MCP server".to_string())?;
            let meta: TcpEndpointMeta = serde_json::from_str(&raw)
                .map_err(|_| "start Mochy Desktop and enable Settings > Integrations > Local MCP server".to_string())?;
            req.token = Some(meta.token);
            let stream = tokio::net::TcpStream::connect((meta.host.as_str(), meta.port))
                .await
                .map_err(|_| "start Mochy Desktop and enable Settings > Integrations > Local MCP server".to_string())?;
            let (r, w) = tokio::io::split(stream);
            (Box::new(r), Box::new(w))
        }
    };

    let mut line = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
    if line.len() > REQUEST_LIMIT {
        return Err("tool request exceeds Mochy Desktop's 64 KiB limit".into());
    }
    line.push(b'\n');

    tokio::time::timeout(CALL_TIMEOUT + Duration::from_secs(1), async {
        writer.write_all(&line).await.map_err(|_| {
            "the Mochy Desktop connection closed; check AI control and retry".to_string()
        })?;
        writer.flush().await.map_err(|_| {
            "the Mochy Desktop connection closed; check AI control and retry".to_string()
        })?;
        let mut lines = BufReader::new((&mut reader).take(RESULT_LIMIT as u64)).lines();
        let reply_line = lines
            .next_line()
            .await
            .map_err(|_| "the Mochy Desktop connection closed; check AI control and retry".to_string())?
            .ok_or_else(|| {
                "the Mochy Desktop connection closed; check AI control and retry".to_string()
            })?;
        let resp: IpcResponse = serde_json::from_str(&reply_line)
            .map_err(|_| "invalid Mochy Desktop reply".to_string())?;
        if let Some(err) = resp.error {
            return Err(err);
        }
        Ok(resp.result.unwrap_or(Value::Null))
    })
    .await
    .map_err(|_| "no reply from Mochy Desktop in time; read now_playing before retrying".to_string())?
}

pub async fn serve_stdio<R, W>(
    reader: R,
    mut writer: W,
    version: impl Into<String>,
    endpoint: Option<Endpoint>,
) -> Result<(), String>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let ep = match endpoint {
        Some(e) => e,
        None => default_endpoint()?,
    };
    let mut session = McpSession::new(version);
    let mut buf = BufReader::new(reader);
    let mut raw = Vec::new();

    loop {
        raw.clear();
        let n = buf
            .read_until(b'\n', &mut raw)
            .await
            .map_err(|e| format!("read stdio: {e}"))?;
        if n == 0 {
            return Ok(());
        }
        let trimmed = raw
            .strip_suffix(b"\n")
            .unwrap_or(&raw)
            .strip_suffix(b"\r")
            .unwrap_or_else(|| raw.strip_suffix(b"\n").unwrap_or(&raw));
        let reply = if trimmed.len() > REQUEST_LIMIT {
            Some(
                br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Request exceeds 64 KiB"}}"#
                    .to_vec(),
            )
        } else if trimmed.iter().all(|b| b.is_ascii_whitespace()) {
            None
        } else {
            let ep = ep.clone();
            session
                .dispatch(trimmed, move |name, args| {
                    let ep = ep.clone();
                    async move { call_ipc(&ep, &name, args).await }
                })
                .await
        };
        if let Some(mut out) = reply {
            out.push(b'\n');
            writer
                .write_all(&out)
                .await
                .map_err(|e| format!("write stdio: {e}"))?;
            writer
                .flush()
                .await
                .map_err(|e| format!("flush stdio: {e}"))?;
        }
    }
}

pub fn serve_stdio_sync(version: &str, endpoint: Option<Endpoint>) -> Result<(), String> {
    use std::io::{BufRead, Write};
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("couldn't start MCP runtime: {e}"))?;
    let ep = match endpoint {
        Some(e) => e,
        None => default_endpoint()?,
    };
    let mut session = McpSession::new(version);
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut reader = std::io::BufReader::new(stdin.lock());
    let mut writer = stdout.lock();
    let mut raw = Vec::new();

    loop {
        raw.clear();
        let n = reader
            .read_until(b'\n', &mut raw)
            .map_err(|e| format!("read stdio: {e}"))?;
        if n == 0 {
            return Ok(());
        }
        let trimmed = raw
            .strip_suffix(b"\n")
            .unwrap_or(&raw)
            .strip_suffix(b"\r")
            .unwrap_or_else(|| raw.strip_suffix(b"\n").unwrap_or(&raw));
        let reply = if trimmed.len() > REQUEST_LIMIT {
            Some(
                br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Request exceeds 64 KiB"}}"#
                    .to_vec(),
            )
        } else if trimmed.iter().all(|b| b.is_ascii_whitespace()) {
            None
        } else {
            rt.block_on(session.dispatch(trimmed, |name, args| {
                let ep = ep.clone();
                async move { call_ipc(&ep, &name, args).await }
            }))
        };
        if let Some(mut out) = reply {
            out.push(b'\n');
            writer
                .write_all(&out)
                .map_err(|e| format!("write stdio: {e}"))?;
            writer.flush().map_err(|e| format!("flush stdio: {e}"))?;
        }
    }
}

pub fn mcp_launch_for(executable: &Path) -> (String, Vec<String>) {
    if cfg!(windows) {
        if let Some(dir) = executable.parent() {
            let helper = dir.join("mochy-mcp.exe");
            if helper.exists() {
                return (helper.to_string_lossy().into_owned(), Vec::new());
            }
        }
    }
    (
        executable.to_string_lossy().into_owned(),
        vec!["--mcp".to_string()],
    )
}

pub fn mcp_config_json(executable: &Path) -> String {
    let (command, args) = mcp_launch_for(executable);
    let payload = json!({
        "mcpServers": {
            "mochy": {
                "command": command,
                "args": args,
            }
        }
    });
    serde_json::to_string_pretty(&payload).unwrap_or_default()
}

pub fn mcp_setup_prompt(executable: &Path) -> String {
    let config = mcp_config_json(executable);
    format!(
        "Connect my running Mochy Desktop app to this client as a local stdio MCP server named mochy.\n\n\
         Mochy Desktop must be open with Settings > Integrations > Local MCP server switched on. \
         If I need to open Mochy Desktop, turn it on, or approve the server in this client, ask me to do it.\n\n\
         Use this client's standard way to add a local stdio MCP server. Preserve the command and args array exactly:\n\n\
         {config}\n\n\
         Add or update only the mochy entry. List the tools to check the connection, then wait for me to ask before calling one. \
         Clear upcoming tracks only if I explicitly ask, then pass confirm: true."
    )
}

/// Sliding-window rate limiter matching Echo Music Desktop's `mcpcontrol.Limiter`.
#[derive(Default)]
pub struct Limiter {
    times: VecDeque<Instant>,
}

impl Limiter {
    pub fn allow_after(
        &mut self,
        now: Instant,
        count: usize,
        gap: Duration,
        n: usize,
    ) -> Duration {
        if n > count {
            return Duration::from_secs(60);
        }
        let minute = Duration::from_secs(60);
        while let Some(&first) = self.times.front() {
            if now.saturating_duration_since(first) >= minute {
                self.times.pop_front();
            } else {
                break;
            }
        }
        let mut wait = Duration::ZERO;
        if self.times.len() + n > count {
            let over = self.times.len() + n - count;
            if let Some(&pivot) = self.times.get(over - 1) {
                wait = minute.saturating_sub(now.saturating_duration_since(pivot));
            }
        }
        if let Some(&last) = self.times.back() {
            let gap_wait = gap.saturating_sub(now.saturating_duration_since(last));
            if gap_wait > wait {
                wait = gap_wait;
            }
        }
        if wait.is_zero() {
            for _ in 0..n {
                self.times.push_back(now);
            }
        }
        wait
    }
}
