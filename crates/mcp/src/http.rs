// SPDX-License-Identifier: GPL-3.0-or-later
//! Optional local Streamable HTTP transport for the MCP server (MCP-004). Off by default.
//!
//! Started with `--http` (see `main.rs`). It is a small server on `std::net`, so it adds no
//! dependency, and it bridges every HTTP session to the same rmcp service the stdio transport uses
//! through an in-process pipe, so tools behave identically.
//!
//! * **Binding.** `127.0.0.1:8765` by default. A non-loopback address is refused unless the operator
//!   passes `--http-allow-remote`; for access from other machines put a TLS-terminating reverse
//!   proxy in front (see `docs/mcp/http.md`) and keep SolarCraft on loopback.
//! * **Authentication.** Every request needs `Authorization: Bearer <token>`. The token is read from
//!   a file (`--http-token-file`, at least 16 characters, one line) and compared in constant time.
//!   There is no OAuth server and no anonymous mode.
//! * **Protocol.** `POST /mcp` carries one JSON-RPC message per request. Requests are answered with
//!   `application/json`; notifications and responses get `202`. `initialize` opens a session and
//!   returns `Mcp-Session-Id`, which later requests must send; `DELETE /mcp` ends it. `GET` answers
//!   `405` (the server offers no server-initiated stream). JSON-RPC batches are not supported.
//! * **Browser safety.** A request whose `Origin` or `Host` names a host that is not loopback or
//!   listed with `--http-allowed-host` is refused with `403` (DNS-rebinding protection).
use rmcp::{ServerHandler, ServiceExt};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader as TokioBufReader, ReadHalf, WriteHalf, DuplexStream};

const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
const MAX_SESSIONS: usize = 64;
const MIN_TOKEN_LEN: usize = 16;
const CALL_TIMEOUT_S: u64 = 1800;
pub const DEFAULT_BIND: &str = "127.0.0.1:8765";

#[derive(Debug, Clone)]
pub struct HttpConfig {
    pub bind: SocketAddr,
    pub token: String,
    pub allow_remote: bool,
    /// Extra host names accepted in `Host` and `Origin` (for a reverse proxy).
    pub allowed_hosts: Vec<String>,
}

/// Read the bearer token from `path`: the first non-empty line, trimmed, at least 16 characters.
pub fn load_token(path: &std::path::Path) -> Result<String, String> {
    let text = std::fs::read_to_string(path).map_err(|x| format!("token file {}: {x}", path.display()))?;
    let token = text.lines().map(str::trim).find(|l| !l.is_empty()).ok_or_else(|| format!("token file {} is empty", path.display()))?.to_string();
    if token.len() < MIN_TOKEN_LEN { return Err(format!("the token in {} is shorter than {MIN_TOKEN_LEN} characters", path.display())); }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if std::fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o077 != 0) { eprintln!("solarcraft-mcp: warning: {} is readable by other users; use chmod 600", path.display()); }
    }
    Ok(token)
}

/// Constant-time equality for tokens (length differences leak only the length).
fn token_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut diff = (a.len() ^ b.len()) as u8;
    for i in 0..a.len().max(b.len()) { diff |= a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0); }
    diff == 0
}

struct Bridge { tx: WriteHalf<DuplexStream>, rx: TokioBufReader<ReadHalf<DuplexStream>> }

struct Shared<S> {
    cfg: HttpConfig,
    make: Box<dyn Fn() -> S + Send + Sync>,
    handle: tokio::runtime::Handle,
    sessions: Mutex<Vec<(String, Arc<Mutex<Bridge>>)>>,
    counter: AtomicU64,
}

/// A running server; `stop` ends the accept loop (sessions end with the process).
pub struct Running { pub addr: SocketAddr, #[cfg_attr(not(test), allow(dead_code))] stop: Arc<AtomicBool>, thread: Option<std::thread::JoinHandle<()>> }
impl Running {
    #[cfg(test)]
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
        if let Some(t) = self.thread.take() { let _ = t.join(); }
    }
    /// Block until the server stops (never, unless `stop` is called from elsewhere).
    pub fn wait(mut self) { if let Some(t) = self.thread.take() { let _ = t.join(); } }
}

/// Bind and serve. `make` builds the handler for each MCP session.
pub fn start<S>(cfg: HttpConfig, make: impl Fn() -> S + Send + Sync + 'static, handle: tokio::runtime::Handle) -> Result<Running, String>
where S: ServerHandler + 'static
{
    if !cfg.bind.ip().is_loopback() && !cfg.allow_remote { return Err(format!("{} is not a loopback address; pass --http-allow-remote to bind it (prefer a reverse proxy, see docs/mcp/http.md)", cfg.bind)); }
    if cfg.token.len() < MIN_TOKEN_LEN { return Err("the bearer token is too short".into()); }
    let listener = TcpListener::bind(cfg.bind).map_err(|x| format!("cannot bind {}: {x}", cfg.bind))?;
    let addr = listener.local_addr().map_err(|x| x.to_string())?;
    let shared = Arc::new(Shared { cfg, make: Box::new(make), handle, sessions: Mutex::new(vec![]), counter: AtomicU64::new(0) });
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let thread = std::thread::spawn(move || {
        for conn in listener.incoming() {
            if flag.load(Ordering::SeqCst) { break; }
            let Ok(stream) = conn else { continue };
            let shared = shared.clone();
            std::thread::spawn(move || { let _ = serve_connection(&shared, stream); });
        }
    });
    Ok(Running { addr, stop, thread: Some(thread) })
}

struct Request { method: String, path: String, headers: HashMap<String, String>, body: Vec<u8> }

fn read_request(stream: &mut TcpStream) -> Result<Request, (u16, &'static str)> {
    // Bound everything read from the socket, so a request line without a newline cannot grow without limit.
    let mut reader = BufReader::new(stream.try_clone().map_err(|_| (500, "io"))?.take((MAX_HEADER_BYTES + MAX_BODY_BYTES) as u64));
    let mut line = String::new();
    reader.read_line(&mut line).map_err(|_| (400, "unreadable request"))?;
    if line.len() > MAX_HEADER_BYTES { return Err((431, "request line too large")); }
    let mut parts = line.split_whitespace();
    let (method, path) = (parts.next().ok_or((400, "empty request"))?.to_string(), parts.next().ok_or((400, "no path"))?.to_string());
    let mut headers = HashMap::new();
    let mut total = line.len();
    loop {
        let mut h = String::new();
        let n = reader.read_line(&mut h).map_err(|_| (400, "unreadable header"))?;
        total += n;
        if total > MAX_HEADER_BYTES { return Err((431, "headers too large")); }
        if n == 0 || h == "\r\n" || h == "\n" { break; }
        if let Some((k, v)) = h.split_once(':') { headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string()); }
    }
    if headers.contains_key("transfer-encoding") { return Err((501, "chunked bodies are not supported; send Content-Length")); }
    let len: usize = headers.get("content-length").map(|v| v.parse().map_err(|_| (400, "bad Content-Length"))).transpose()?.unwrap_or(0);
    if len > MAX_BODY_BYTES { return Err((413, "body too large")); }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).map_err(|_| (400, "short body"))?;
    Ok(Request { method, path, headers, body })
}

fn respond(stream: &mut TcpStream, status: u16, extra: &[(&str, String)], body: &[u8]) {
    let reason = match status { 200 => "OK", 202 => "Accepted", 400 => "Bad Request", 401 => "Unauthorized", 403 => "Forbidden", 404 => "Not Found", 405 => "Method Not Allowed", 413 => "Payload Too Large", 431 => "Request Header Fields Too Large", 501 => "Not Implemented", 503 => "Service Unavailable", 504 => "Gateway Timeout", _ => "Internal Server Error" };
    let mut head = format!("HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n", body.len());
    if !body.is_empty() { head.push_str("Content-Type: application/json\r\n"); }
    for (k, v) in extra { head.push_str(&format!("{k}: {v}\r\n")); }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn error_body(code: i64, message: &str) -> Vec<u8> { json!({"jsonrpc": "2.0", "id": null, "error": {"code": code, "message": message}}).to_string().into_bytes() }

/// Host part of `Host` or of an `Origin` URL, without port.
fn host_of(value: &str) -> String {
    let v = value.trim().trim_start_matches("http://").trim_start_matches("https://");
    let v = v.split('/').next().unwrap_or(v);
    match v.strip_prefix('[') { Some(rest) => format!("[{}]", rest.split(']').next().unwrap_or("")), None => v.split(':').next().unwrap_or(v).to_ascii_lowercase() }
}

fn host_allowed(cfg: &HttpConfig, host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "[::1]") || cfg.allowed_hosts.iter().any(|h| h.eq_ignore_ascii_case(host))
}

fn serve_connection<S: ServerHandler + 'static>(shared: &Arc<Shared<S>>, mut stream: TcpStream) -> std::io::Result<()> {
    stream.set_read_timeout(Some(std::time::Duration::from_secs(30)))?;
    let req = match read_request(&mut stream) { Ok(r) => r, Err((status, msg)) => { respond(&mut stream, status, &[], &error_body(-32600, msg)); return Ok(()); } };
    stream.set_read_timeout(None)?;
    // Authentication comes first: an unauthenticated caller learns nothing else.
    let presented = req.headers.get("authorization").and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer "))).unwrap_or("").trim();
    if !token_eq(presented, &shared.cfg.token) {
        respond(&mut stream, 401, &[("WWW-Authenticate", "Bearer realm=\"solarcraft-mcp\"".into())], &error_body(-32001, "missing or invalid bearer token"));
        return Ok(());
    }
    if let Some(host) = req.headers.get("host") { if !host_allowed(&shared.cfg, &host_of(host)) { respond(&mut stream, 403, &[], &error_body(-32002, "host not allowed")); return Ok(()); } }
    if let Some(origin) = req.headers.get("origin") { if !host_allowed(&shared.cfg, &host_of(origin)) { respond(&mut stream, 403, &[], &error_body(-32002, "origin not allowed")); return Ok(()); } }
    if req.path.split('?').next() != Some("/mcp") && req.path.split('?').next() != Some("/mcp/") { respond(&mut stream, 404, &[], &error_body(-32601, "the MCP endpoint is /mcp")); return Ok(()); }
    let session_header = req.headers.get("mcp-session-id").cloned();
    match req.method.as_str() {
        "GET" => respond(&mut stream, 405, &[("Allow", "POST, DELETE".into())], &error_body(-32601, "this server has no unsolicited messages, so it offers no GET stream; progress of a call streams on that call's POST response")),
        "DELETE" => {
            let Some(id) = session_header else { respond(&mut stream, 400, &[], &error_body(-32600, "Mcp-Session-Id header required")); return Ok(()); };
            let removed = { let mut s = shared.sessions.lock().unwrap_or_else(|e| e.into_inner()); let n = s.len(); s.retain(|(k, _)| *k != id); s.len() != n };
            respond(&mut stream, if removed { 200 } else { 404 }, &[], b"");
        }
        "POST" => post(shared, &mut stream, &req, session_header),
        _ => respond(&mut stream, 405, &[("Allow", "POST, DELETE".into())], &error_body(-32601, "method not allowed")),
    }
    Ok(())
}

fn new_session_id<S>(shared: &Shared<S>) -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(shared.counter.fetch_add(1, Ordering::SeqCst));
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    let a = h.finish();
    let mut h2 = std::collections::hash_map::RandomState::new().build_hasher();
    h2.write_u64(a);
    format!("{a:016x}{:016x}", h2.finish())
}

fn post<S: ServerHandler + 'static>(shared: &Arc<Shared<S>>, stream: &mut TcpStream, req: &Request, session_header: Option<String>) {
    let msg: Value = match serde_json::from_slice(&req.body) { Ok(v) => v, Err(_) => { respond(stream, 400, &[], &error_body(-32700, "invalid JSON")); return; } };
    if !msg.is_object() { respond(stream, 400, &[], &error_body(-32600, "send one JSON-RPC message per request")); return; }
    let method = msg["method"].as_str().unwrap_or("").to_string();
    let wants_reply = !method.is_empty() && msg.get("id").is_some_and(|i| !i.is_null());
    let mut headers: Vec<(&str, String)> = vec![];
    let bridge = if method == "initialize" {
        let (client, server) = tokio::io::duplex(1 << 20);
        let (sr, sw) = tokio::io::split(server);
        let service = (shared.make)();
        shared.handle.spawn(async move { if let Ok(running) = service.serve((sr, sw)).await { let _ = running.waiting().await; } });
        let (cr, cw) = tokio::io::split(client);
        let id = new_session_id(shared);
        let b = Arc::new(Mutex::new(Bridge { tx: cw, rx: TokioBufReader::new(cr) }));
        {
            let mut s = shared.sessions.lock().unwrap_or_else(|e| e.into_inner());
            if s.len() >= MAX_SESSIONS { s.remove(0); }
            s.push((id.clone(), b.clone()));
        }
        headers.push(("Mcp-Session-Id", id));
        b
    } else {
        let Some(id) = session_header else { respond(stream, 400, &[], &error_body(-32600, "Mcp-Session-Id header required")); return; };
        let found = shared.sessions.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(k, _)| *k == id).map(|(_, b)| b.clone());
        match found { Some(b) => b, None => { respond(stream, 404, &[], &error_body(-32600, "unknown session; send initialize again")); return; } }
    };
    let mut line = msg.to_string();
    line.push('\n');
    let want = msg.get("id").cloned();
    // A call with a progress token from a client that accepts event streams is answered as a stream: the request's own
    // notifications (progress) as events, then the result (MCP-004). Other calls get one JSON body as before.
    let streaming = wants_reply && msg["params"]["_meta"].get("progressToken").is_some_and(|t| !t.is_null())
        && req.headers.get("accept").is_some_and(|a| a.to_ascii_lowercase().contains("text/event-stream"));
    let mut b = bridge.lock().unwrap_or_else(|e| e.into_inner());
    let b = &mut *b;
    let mut opened = false;
    let outcome: Result<Option<String>, &'static str> = shared.handle.block_on(async {
        b.tx.write_all(line.as_bytes()).await.map_err(|_| "session closed")?;
        b.tx.flush().await.map_err(|_| "session closed")?;
        if !wants_reply { return Ok(None); }
        let read = async {
            loop {
                let mut out = String::new();
                if b.rx.read_line(&mut out).await.map_err(|_| "session closed")? == 0 { return Err("session closed"); }
                let Ok(v) = serde_json::from_str::<Value>(&out) else { continue };
                let is_answer = v.get("method").is_none() && v.get("id") == want.as_ref();
                if streaming {
                    // Notifications about this request go out as they happen; unrelated server requests are skipped.
                    let notification = v.get("method").is_some() && v.get("id").is_none();
                    if is_answer || notification {
                        if !opened { open_stream(stream, &headers); opened = true; }
                        write_event(stream, out.trim_end());
                    }
                    if is_answer { return Ok(None); }
                } else if is_answer { return Ok(Some(out)); }
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(CALL_TIMEOUT_S), read).await.map_err(|_| "timed out")?
    });
    match outcome {
        Ok(Some(body)) => respond(stream, 200, &headers, body.trim_end().as_bytes()),
        Ok(None) if streaming && opened => {}
        Ok(None) => respond(stream, 202, &headers, b""),
        Err("timed out") if opened => write_event(stream, &String::from_utf8_lossy(&error_body(-32003, "the tool call timed out"))),
        Err("timed out") => respond(stream, 504, &[], &error_body(-32003, "the tool call timed out")),
        Err(m) if opened => write_event(stream, &String::from_utf8_lossy(&error_body(-32003, m))),
        Err(m) => respond(stream, 503, &[], &error_body(-32003, m)),
    }
}

/// Start a `text/event-stream` answer. The body ends when the connection closes.
fn open_stream(stream: &mut TcpStream, extra: &[(&str, String)]) {
    let mut head = String::from("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: close\r\n");
    for (k, v) in extra { head.push_str(&format!("{k}: {v}\r\n")); }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.flush();
}

fn write_event(stream: &mut TcpStream, json: &str) {
    let _ = stream.write_all(format!("event: message\ndata: {json}\n\n").as_bytes());
    let _ = stream.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal in-process HTTP client: one request per connection.
    fn send(addr: SocketAddr, method: &str, headers: &[(&str, &str)], body: &str) -> (u16, HashMap<String, String>, String) {
        let mut s = TcpStream::connect(addr).unwrap();
        let mut req = format!("{method} /mcp HTTP/1.1\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
        for (k, v) in headers { req.push_str(&format!("{k}: {v}\r\n")); }
        req.push_str("\r\n");
        s.write_all(req.as_bytes()).unwrap();
        s.write_all(body.as_bytes()).unwrap();
        let mut raw = String::new();
        s.read_to_string(&mut raw).unwrap();
        let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
        let mut lines = head.lines();
        let status = lines.next().unwrap().split_whitespace().nth(1).unwrap().parse().unwrap();
        let headers = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string())).collect();
        (status, headers, body.to_string())
    }

    const TOKEN: &str = "test-token-0123456789abcdef";

    fn rpc(addr: SocketAddr, session: Option<&str>, body: Value) -> (u16, HashMap<String, String>, Value) {
        let auth = format!("Bearer {TOKEN}");
        let mut h = vec![("Authorization", auth.as_str()), ("Content-Type", "application/json"), ("Host", "127.0.0.1")];
        if let Some(s) = session { h.push(("Mcp-Session-Id", s)); }
        let (status, headers, text) = send(addr, "POST", &h, &body.to_string());
        (status, headers, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn authenticated_http_session_runs_tools_and_replays_idempotent_calls() {
        let ws = std::env::temp_dir().join(format!("sc-mcp-http-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        std::env::set_var("SOLARCRAFT_CONFIG", ws.join(".solarcraft-config"));
        let template = crate::SolarCraftMcp::new(ws.clone());
        let cfg = HttpConfig { bind: "127.0.0.1:0".parse().unwrap(), token: TOKEN.into(), allow_remote: false, allowed_hosts: vec![] };
        // Refusals before the server exists: a public bind without opt-in, a short token.
        assert!(start(HttpConfig { bind: "0.0.0.0:0".parse().unwrap(), ..cfg.clone() }, { let t = template.clone(); move || t.clone() }, tokio::runtime::Handle::current()).is_err());
        assert!(start(HttpConfig { token: "short".into(), ..cfg.clone() }, { let t = template.clone(); move || t.clone() }, tokio::runtime::Handle::current()).is_err());
        let running = start(cfg, { let t = template.clone(); move || t.clone() }, tokio::runtime::Handle::current()).unwrap();
        let addr = running.addr;
        let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}});

        // Authentication, host and origin checks come before anything else.
        let (st, hd, _) = send(addr, "POST", &[("Host", "127.0.0.1")], &init.to_string());
        assert_eq!(st, 401);
        assert!(hd.contains_key("www-authenticate"));
        assert_eq!(send(addr, "POST", &[("Authorization", "Bearer wrong-token-0123456789"), ("Host", "127.0.0.1")], &init.to_string()).0, 401);
        let auth = format!("Bearer {TOKEN}");
        assert_eq!(send(addr, "GET", &[("Authorization", &auth), ("Host", "127.0.0.1")], "").0, 405);
        assert_eq!(send(addr, "POST", &[("Authorization", &auth), ("Host", "evil.example")], &init.to_string()).0, 403);
        assert_eq!(send(addr, "POST", &[("Authorization", &auth), ("Host", "127.0.0.1"), ("Origin", "https://evil.example")], &init.to_string()).0, 403);
        assert_eq!(send(addr, "POST", &[("Authorization", &auth), ("Host", "127.0.0.1")], "{not json").0, 400);

        // Initialize, then everything needs the session id.
        let (st, hd, v) = rpc(addr, None, init);
        assert_eq!(st, 200, "{v}");
        assert!(v["result"]["serverInfo"].is_object());
        let sid = hd["mcp-session-id"].clone();
        assert_eq!(rpc(addr, Some(&sid), json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).0, 202);
        assert_eq!(rpc(addr, None, json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).0, 400);
        assert_eq!(rpc(addr, Some("0000"), json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).0, 404);
        let (_, _, tools) = rpc(addr, Some(&sid), json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}));
        let find = |name: &str| tools["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == name).unwrap().clone();
        assert!(find("create_project")["inputSchema"]["properties"]["idempotency_key"].is_object(), "mutating tools advertise the key");
        assert!(find("get_project")["inputSchema"]["properties"]["idempotency_key"].is_null(), "read-only tools do not");

        // Idempotency: the same key and arguments replay; changed arguments are refused; a new key runs again.
        let call = |id: u64, args: Value| rpc(addr, Some(&sid), json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "create_project", "arguments": args}})).2;
        let args = json!({"file": "idem.solarcraft", "name": "Idem", "latitude": 4.7, "longitude": -74.0, "idempotency_key": "create-idem-1"});
        let first = call(10, args.clone());
        assert_ne!(first["result"]["isError"], json!(true), "{first}");
        assert!(ws.join("idem.solarcraft").is_file());
        let again = call(11, args.clone());
        assert_eq!(again["result"], first["result"], "the repeat returns the stored result and runs nothing");
        let mut changed = args.clone();
        changed["name"] = json!("Another name");
        let refused = call(12, changed);
        assert!(refused["error"]["message"].as_str().unwrap().contains("idempotency_key"), "{refused}");
        let mut fresh = args.clone();
        fresh["idempotency_key"] = json!("create-idem-2");
        assert_eq!(call(13, fresh)["result"]["isError"], json!(true), "a new key really runs, and the file exists");
        assert!(call(14, json!({"file": "x.solarcraft", "name": "X", "latitude": 1.0, "longitude": 1.0, "idempotency_key": 5}))["error"].is_object());
        // Without a key nothing is stored.
        let plain = json!({"file": "idem.solarcraft", "name": "Idem", "latitude": 4.7, "longitude": -74.0});
        assert_eq!(call(15, plain)["result"]["isError"], json!(true));

        // A call with a progress token from a client that accepts event streams streams its progress, then the result.
        let made = rpc(addr, Some(&sid), json!({"jsonrpc": "2.0", "id": 30, "method": "tools/call", "params": {"name": "create_project", "arguments": {"file": "sse.solarcraft", "name": "Sse", "latitude": 47.0, "longitude": 8.0, "target_kwp": 4}}})).2;
        assert_ne!(made["result"]["isError"], json!(true), "{made}");
        let weather = rpc(addr, Some(&sid), json!({"jsonrpc": "2.0", "id": 31, "method": "tools/call", "params": {"name": "use_demo_weather", "arguments": {"file": "sse.solarcraft"}}})).2;
        assert_ne!(weather["result"]["isError"], json!(true), "{weather}");
        let stream_call = json!({"jsonrpc": "2.0", "id": 32, "method": "tools/call", "params": {"name": "simulate", "arguments": {"file": "sse.solarcraft"}, "_meta": {"progressToken": "sse-1"}}});
        let (st, hd, body) = send(addr, "POST", &[("Authorization", &auth), ("Host", "127.0.0.1"), ("Mcp-Session-Id", &sid), ("Content-Type", "application/json"), ("Accept", "application/json, text/event-stream")], &stream_call.to_string());
        assert_eq!(st, 200);
        assert_eq!(hd["content-type"], "text/event-stream");
        let events: Vec<Value> = body.lines().filter_map(|l| l.strip_prefix("data: ")).map(|d| serde_json::from_str(d).unwrap()).collect();
        let progress: Vec<f64> = events.iter().filter(|e| e["method"] == "notifications/progress").map(|e| e["params"]["progress"].as_f64().unwrap()).collect();
        assert!(progress.len() >= 3 && progress.windows(2).all(|w| w[1] > w[0]) && *progress.last().unwrap() == 100.0, "{progress:?}");
        let last = events.last().unwrap();
        assert_eq!(last["id"], 32);
        assert!(last["result"]["structuredContent"]["annual"]["ac_kwh"].as_f64().unwrap() > 1000.0, "{last}");
        // Without Accept for streams the same call answers as one JSON body, as before.
        let (st, hd, body) = send(addr, "POST", &[("Authorization", &auth), ("Host", "127.0.0.1"), ("Mcp-Session-Id", &sid), ("Content-Type", "application/json")], &stream_call.to_string());
        assert_eq!(st, 200);
        assert_eq!(hd["content-type"], "application/json");
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["id"], 32);

        // Ending the session.
        assert_eq!(send(addr, "DELETE", &[("Authorization", &auth), ("Host", "127.0.0.1"), ("Mcp-Session-Id", &sid)], "").0, 200);
        assert_eq!(rpc(addr, Some(&sid), json!({"jsonrpc": "2.0", "id": 20, "method": "tools/list"})).0, 404);
        running.stop();
        std::fs::remove_dir_all(&ws).ok();
    }

    #[test]
    fn token_file_rules() {
        let f = std::env::temp_dir().join(format!("sc-mcp-token-{}", std::process::id()));
        std::fs::write(&f, "\n  abcdefghijklmnopqrst  \n").unwrap();
        assert_eq!(load_token(&f).unwrap(), "abcdefghijklmnopqrst");
        std::fs::write(&f, "short\n").unwrap();
        assert!(load_token(&f).is_err());
        std::fs::write(&f, "\n\n").unwrap();
        assert!(load_token(&f).is_err());
        assert!(load_token(&f.with_extension("missing")).is_err());
        std::fs::remove_file(&f).ok();
    }

    #[test]
    fn token_comparison_and_host_parsing() {
        assert!(token_eq("abcdef0123456789", "abcdef0123456789"));
        assert!(!token_eq("abcdef0123456789", "abcdef0123456780"));
        assert!(!token_eq("short", "abcdef0123456789"));
        assert_eq!(host_of("http://Localhost:3000"), "localhost");
        assert_eq!(host_of("127.0.0.1:8765"), "127.0.0.1");
        assert_eq!(host_of("[::1]:80"), "[::1]");
        let cfg = HttpConfig { bind: "127.0.0.1:0".parse().unwrap(), token: "x".repeat(16), allow_remote: false, allowed_hosts: vec!["mcp.example.org".into()] };
        assert!(host_allowed(&cfg, "localhost") && host_allowed(&cfg, "mcp.example.org") && !host_allowed(&cfg, "evil.example"));
    }
}
