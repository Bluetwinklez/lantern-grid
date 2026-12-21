// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! Authentication of the control channel (#777).
//!
//! Anything on the machine, and a web page that POSTs `text/plain` to `127.0.0.1:<port>`, can
//! reach a loopback port. So the first line of every connection must be
//! `{"id":…,"method":"auth","params":{"token":"…"}}`, with the secret the app made at start. The
//! app keeps it in memory and writes it to a file only the user can read (or the user chooses it
//! with `LANTERN_GRID_CONTROL_TOKEN`); [`Remote`](crate::Remote) reads it from the same places.
//!
//! Any program can also listen on the port before the app does, and would be sent the token. So
//! [`Remote`](crate::Remote) never sends it: it first asks the server to prove that it knows the
//! token (`auth.hello` with a nonce), and then proves the same for itself. Each proof is an HMAC
//! over both nonces, the port and the side it comes from, so none can be replayed, or relayed
//! from the app on another port. A client that sends the token itself still works.

use std::path::PathBuf;

use serde_json::{Value, json};

/// Environment variable holding a token chosen by the user. The app uses it instead of making
/// one (and writes no file); clients use it instead of reading the file.
pub const TOKEN_ENV: &str = "LANTERN_GRID_CONTROL_TOKEN";
/// The method of the handshake line.
pub const AUTH_METHOD: &str = "auth";
/// The method of the line that asks the server for its proof, before the handshake line.
pub const HELLO_METHOD: &str = "auth.hello";
/// Shortest token the app accepts from the user (a made one has 256 bits).
pub const MIN_TOKEN_LEN: usize = 16;
/// Longest first line the app reads from a peer that hasn't authenticated yet.
pub const MAX_AUTH_LINE: usize = 4096;

/// Rounds the key of the proofs is stretched by. A stranger can ask for a proof, so a short token
/// chosen by the user could be guessed against it: this makes each guess slow (the two sides
/// compute it once per connection, in some milliseconds).
const KEY_ROUNDS: u32 = 20_000;

/// The proofs of one connection: what each side computes from the token and both nonces.
#[derive(Debug, PartialEq, Eq)]
pub struct Proofs {
    /// Sent by the server in its reply to [`HELLO_METHOD`].
    pub server: String,
    /// Sent by the client as `proof` in its [`AUTH_METHOD`] line.
    pub client: String,
}

impl Proofs {
    pub fn new(token: &str, port: u16, client_nonce: &str, server_nonce: &str) -> Proofs {
        use lantern_grid_engine::model::password::{hmac_sha256, stretched_key};
        let key = stretched_key(token.as_bytes(), format!("lantern-grid control {port}").as_bytes(), KEY_ROUNDS);
        let proof = |side: &str| hex(&hmac_sha256(&key, format!("{side}\n{client_nonce}\n{server_nonce}").as_bytes()));
        Proofs { server: proof("server"), client: proof("client") }
    }
}

/// A value no one can predict, for one connection: 256 bits as hex, from the keys the operating
/// system seeds the standard library's hash maps with.
pub fn nonce() -> String {
    use std::hash::{BuildHasher, Hasher, RandomState};
    let words = [0u8; 4].map(|_| RandomState::new().build_hasher().finish().to_be_bytes());
    hex(&words.concat())
}

/// Whether `s` can be a nonce: 32 to 128 hex digits.
fn is_nonce(s: &str) -> bool {
    (32..=128).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The line that asks the server for its proof.
pub fn hello_line(id: u64, nonce: &str) -> String {
    json!({"id": id, "method": HELLO_METHOD, "params": {"nonce": nonce}}).to_string()
}

/// Checks the server's reply to [`hello_line`] and gives the handshake line that proves the
/// client in turn. `None` when the server didn't prove that it knows the token.
pub fn answer_hello(id: u64, reply: &str, token: &str, port: u16, client_nonce: &str) -> Option<String> {
    let reply: Value = serde_json::from_str(reply.trim()).ok()?;
    let result = reply.get("result")?;
    let server_nonce = result.get("nonce").and_then(Value::as_str).filter(|n| is_nonce(n) && *n != client_nonce)?;
    let proofs = Proofs::new(token, port, client_nonce, server_nonce);
    let given = result.get("proof").and_then(Value::as_str)?;
    constant_time_eq(given.as_bytes(), proofs.server.as_bytes())
        .then(|| json!({"id": id, "method": AUTH_METHOD, "params": {"proof": proofs.client}}).to_string())
}

/// What the server does with a line of a connection that hasn't authenticated yet.
#[derive(Debug, PartialEq)]
pub enum Step {
    /// Send this reply and read another line.
    Continue(Value),
    /// Send this reply, then serve requests.
    Accept(Value),
    /// Send this reply and close the connection.
    Refuse(Value),
}

/// The server's side of one connection's handshake.
pub struct Handshake<'a> {
    token: &'a str,
    port: u16,
    /// Set once the client has asked for the server's proof.
    proofs: Option<Proofs>,
}

impl<'a> Handshake<'a> {
    pub fn new(token: &'a str, port: u16) -> Handshake<'a> {
        Handshake { token, port, proofs: None }
    }

    pub fn line(&mut self, line: &str) -> Step {
        let msg: Value = serde_json::from_str(line.trim()).unwrap_or(Value::Null);
        let id = || msg.get("id").cloned().unwrap_or(Value::Null);
        let param = |key: &str| msg.get("params").and_then(|p| p.get(key)).and_then(Value::as_str);
        let method = msg.get("method").and_then(Value::as_str);
        if let Some(proofs) = &self.proofs {
            let given = param("proof").unwrap_or("");
            return if method == Some(AUTH_METHOD) && constant_time_eq(given.as_bytes(), proofs.client.as_bytes()) {
                Step::Accept(json!({"id": id(), "ok": true, "result": {"authenticated": true}}))
            } else {
                Step::Refuse(refusal())
            };
        }
        if method == Some(HELLO_METHOD) {
            let Some(client_nonce) = param("nonce").filter(|n| is_nonce(n) && !self.token.is_empty()) else { return Step::Refuse(refusal()) };
            let server_nonce = nonce();
            let proofs = Proofs::new(self.token, self.port, client_nonce, &server_nonce);
            let reply = json!({"id": id(), "ok": true, "result": {"nonce": server_nonce, "proof": proofs.server}});
            self.proofs = Some(proofs);
            return Step::Continue(reply);
        }
        match check_first_line(line, self.token) {
            Ok(reply) => Step::Accept(reply),
            Err(reply) => Step::Refuse(reply),
        }
    }
}

/// The reply for a refused connection: the same whatever was wrong.
pub fn refusal() -> Value {
    json!({"ok": false, "error": "authentication required"})
}

/// Compare two secrets without stopping at the first difference. Unequal lengths are unequal
/// at once (the length of a token isn't secret).
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    // Keep the optimiser from turning the loop into an early exit.
    std::hint::black_box(diff) == 0
}

/// A made token as lowercase hex (two characters per byte).
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len().saturating_mul(2));
    for b in bytes {
        s.push(char::from(DIGITS[usize::from(b >> 4)]));
        s.push(char::from(DIGITS[usize::from(b & 15)]));
    }
    s
}

/// The handshake line of a client that sends the token itself, as its first line.
pub fn auth_line(id: u64, token: &str) -> String {
    json!({"id": id, "method": AUTH_METHOD, "params": {"token": token}}).to_string()
}

/// Check a connection's first line. `Ok` is the reply to send before serving further requests;
/// `Err` is the reply for a refused connection, which the caller sends and then closes. The
/// refusal is the same whatever was wrong, so it tells a stranger nothing.
pub fn check_first_line(line: &str, token: &str) -> Result<Value, Value> {
    let refused = refusal;
    let msg: Value = serde_json::from_str(line.trim()).map_err(|_| refused())?;
    if msg.get("method").and_then(Value::as_str) != Some(AUTH_METHOD) {
        return Err(refused());
    }
    let given = msg.get("params").and_then(|p| p.get("token")).and_then(Value::as_str).unwrap_or("");
    // Always compare, so a missing token costs the same as a wrong one.
    if constant_time_eq(given.as_bytes(), token.as_bytes()) && !token.is_empty() {
        Ok(json!({"id": msg.get("id").cloned().unwrap_or(Value::Null), "ok": true, "result": {"authenticated": true}}))
    } else {
        Err(refused())
    }
}

/// An app-selected folder for the tokens, set once before any window exists. The nightly channel
/// points it at its own private profile, so a nightly control server can never write the stable
/// app's token (and two channels can never authenticate each other).
static TOKEN_ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Choose the token folder for this process. Only a desktop app that owns its data root calls
/// this; a client (`lantern-grid-cli`, the MCP bridge) keeps reading the app's own folder.
pub fn set_token_root(dir: PathBuf) -> Result<(), String> {
    if !dir.is_absolute() {
        return Err("the control token folder must be absolute".into());
    }
    TOKEN_ROOT.set(dir).map_err(|_| "the control token folder was already selected".to_string())
}

/// The folder tokens go in: [`set_token_root`]'s when an app chose one, else the user's own.
pub fn token_root() -> Option<PathBuf> {
    TOKEN_ROOT.get().cloned().or_else(default_token_root)
}

fn default_token_root() -> Option<PathBuf> {
    let dir = if cfg!(windows) {
        PathBuf::from(std::env::var_os("USERPROFILE").filter(|v| !v.is_empty())?).join(".lantern-grid")
    } else if let Some(run) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        PathBuf::from(run).join("lantern-grid")
    } else {
        PathBuf::from(std::env::var_os("HOME").filter(|v| !v.is_empty())?).join(".cache").join("lantern-grid")
    };
    Some(dir)
}

/// Where the app writes the token it made for `port`, and where clients look for it: a folder
/// only the user can open (`$XDG_RUNTIME_DIR/lantern-grid`, else `~/.cache/lantern-grid`; on Windows
/// `%USERPROFILE%\.lantern-grid`), file `control-<port>.token`. `None` when no such folder is known.
pub fn token_path(port: u16) -> Option<PathBuf> {
    Some(token_root()?.join(format!("control-{port}.token")))
}

/// The port of a control address (`127.0.0.1:7979` → 7979).
fn port_of(addr: &str) -> Option<u16> {
    addr.rsplit(':').next()?.parse().ok()
}

/// The token a client uses for `addr`: [`TOKEN_ENV`] if set, else the file the app wrote.
pub fn client_token(addr: &str) -> Result<String, String> {
    if let Ok(t) = std::env::var(TOKEN_ENV)
        && !t.trim().is_empty()
    {
        return Ok(t.trim().to_string());
    }
    let path = port_of(addr).and_then(token_path).ok_or_else(|| format!("no control token: set {TOKEN_ENV}"))?;
    match std::fs::read_to_string(&path) {
        Ok(t) if !t.trim().is_empty() => Ok(t.trim().to_string()),
        _ => Err(format!("no control token: set {TOKEN_ENV}, or start the app on this machine and user (it writes {})", path.display())),
    }
}

/// Write `token` to [`token_path`] for the app: the folder is made private (mode 0700 on Unix),
/// an older file is replaced, and the new one is created readable by the user only (mode 0600).
/// Returns the path.
pub fn write_token_file(port: u16, token: &str) -> std::io::Result<PathBuf> {
    use std::io::Write;
    let path = token_path(port).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no user folder for the control token"))?;
    let dir = path.parent().ok_or_else(|| std::io::Error::other("token path has no folder"))?;
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Only our own folder: leave a shared one (`$XDG_RUNTIME_DIR` itself) as it is.
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    // Replace rather than open: a leftover file may have looser permissions, or be a link.
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&path)?;
    f.write_all(token.as_bytes())?;
    f.write_all(b"\n")?;
    Ok(path)
}

/// Removes the token file the app wrote for `port`, but only while it still holds `token`: a
/// later app on the same port has replaced it with its own, which stays. `true` when it was
/// removed. Called when the app exits, so a stale token doesn't outlive the run.
pub fn remove_token_file(port: u16, token: &str) -> bool {
    let Some(path) = token_path(port) else { return false };
    match std::fs::read_to_string(&path) {
        Ok(t) if t.trim() == token.trim() => std::fs::remove_file(&path).is_ok(),
        _ => false,
    }
}
