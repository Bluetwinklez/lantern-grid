// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! Where MCP tool calls end up: a control-channel method call.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use serde_json::{Value, json};

/// Something that answers control-channel methods (`engine.execute`, `engine.commands`,
/// `document.inspect`, `sheet.read`, `ui.screenshot`, …).
pub trait Backend {
    /// Call one method. `Ok` carries the `result`, `Err` the error message.
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String>;
    /// True when a real UI is attached (`ui.screenshot` and dialogs work).
    fn has_ui(&self) -> bool;
    /// Short human description ("headless", "connected to 127.0.0.1:7979").
    fn describe(&self) -> String;
}

/// Read/write timeout on the control connection (longer than the server's 60 s UI wait).
pub(crate) const IO_TIMEOUT: Duration = Duration::from_secs(70);
/// Longest reply line accepted from the app (guards against a runaway peer).
const MAX_REPLY: u64 = 256 * 1024 * 1024;

/// A running Lantern Grid app, reached through its loopback control port.
pub struct Remote {
    addr: String,
    token: String,
    conn: Option<(BufReader<TcpStream>, TcpStream)>,
    next_id: u64,
    io_timeout: Duration,
}

struct RoundtripError {
    err: std::io::Error,
    /// True once the request line was written to the socket, so retrying would risk running a
    /// non-idempotent command twice.
    written: bool,
}

impl Remote {
    /// Connect to `addr` (`127.0.0.1:7979`), failing fast when nothing is listening. The app
    /// requires a token (#777): `LANTERN_GRID_CONTROL_TOKEN`, else the file the app wrote for this port.
    pub fn connect(addr: &str) -> std::io::Result<Self> {
        let token = crate::control_auth::client_token(addr).map_err(|e| std::io::Error::new(std::io::ErrorKind::PermissionDenied, e))?;
        Self::connect_with_token(addr, token)
    }

    /// Like [`Remote::connect`] with a token the caller already has.
    pub fn connect_with_token(addr: &str, token: String) -> std::io::Result<Self> {
        let mut r = Self { addr: addr.to_string(), token, conn: None, next_id: 1, io_timeout: IO_TIMEOUT };
        r.reconnect()?;
        Ok(r)
    }

    #[cfg(test)]
    pub(crate) fn set_io_timeout(&mut self, timeout: Duration) {
        self.io_timeout = timeout;
        if let Some((reader, writer)) = self.conn.as_mut() {
            reader.get_ref().set_read_timeout(Some(timeout)).ok();
            writer.set_write_timeout(Some(timeout)).ok();
        }
    }

    pub fn addr(&self) -> &str {
        &self.addr
    }

    fn reconnect(&mut self) -> std::io::Result<()> {
        self.conn = None;
        let mut last = std::io::Error::new(std::io::ErrorKind::NotFound, format!("cannot resolve {}", self.addr));
        for sa in self.addr.to_socket_addrs()? {
            // The token goes over plain TCP, so only to this machine: a network peer could read it,
            // and the app's control port listens on loopback only.
            if !sa.ip().is_loopback() {
                last = std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("{sa} is not a loopback address: the control token is sent only to 127.0.0.1 or ::1"),
                );
                continue;
            }
            match TcpStream::connect_timeout(&sa, Duration::from_secs(2)) {
                Ok(s) => {
                    s.set_nodelay(true).ok();
                    s.set_read_timeout(Some(self.io_timeout)).ok();
                    s.set_write_timeout(Some(self.io_timeout)).ok();
                    let read = s.try_clone()?;
                    let mut conn = (BufReader::new(read), s);
                    Self::authenticate(&mut conn, &self.token)?;
                    self.conn = Some(conn);
                    return Ok(());
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// The handshake every connection starts with. The app proves that it knows the token before
    /// this side proves the same; the token itself is never sent, so a program that took the
    /// app's port learns nothing from it (see [`crate::control_auth`]).
    fn authenticate(conn: &mut (BufReader<TcpStream>, TcpStream), token: &str) -> std::io::Result<()> {
        let (reader, writer) = conn;
        let port = writer.peer_addr()?.port();
        let mut exchange = |line: String| -> std::io::Result<String> {
            writer.write_all(line.as_bytes())?;
            writer.write_all(b"\n")?;
            writer.flush()?;
            let mut reply = String::new();
            std::io::Read::take(&mut *reader, 64 * 1024).read_line(&mut reply)?;
            Ok(reply)
        };
        let nonce = crate::control_auth::nonce();
        let hello = exchange(crate::control_auth::hello_line(0, &nonce))?;
        let Some(auth) = crate::control_auth::answer_hello(0, &hello, token, port, &nonce) else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "what listens on this port didn't prove that it knows the control token, so nothing was sent to it (is it another program, an older version of the app, or is LANTERN_GRID_CONTROL_TOKEN or the token file for this port out of date?)",
            ));
        };
        let reply = exchange(auth)?;
        let ok = serde_json::from_str::<Value>(reply.trim()).ok().and_then(|v| v.get("ok").and_then(Value::as_bool)) == Some(true);
        if ok {
            Ok(())
        } else {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "the app refused the control token (is LANTERN_GRID_CONTROL_TOKEN or the app's token file for this port out of date?)",
            ))
        }
    }

    fn roundtrip(&mut self, line: &str) -> Result<String, RoundtripError> {
        if self.conn.is_none() {
            self.reconnect().map_err(|err| RoundtripError { err, written: false })?;
        }
        let Some((reader, writer)) = self.conn.as_mut() else {
            return Err(RoundtripError { err: std::io::Error::new(std::io::ErrorKind::NotConnected, "not connected"), written: false });
        };
        let mut msg = String::with_capacity(line.len().saturating_add(1));
        msg.push_str(line);
        msg.push('\n');
        writer.write_all(msg.as_bytes()).map_err(|err| RoundtripError { err, written: false })?;
        writer.flush().map_err(|err| RoundtripError { err, written: true })?;
        let mut reply = String::new();
        let n = std::io::Read::take(reader, MAX_REPLY).read_line(&mut reply).map_err(|err| RoundtripError { err, written: true })?;
        if n == 0 {
            return Err(RoundtripError { err: std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "control channel closed"), written: true });
        }
        Ok(reply)
    }
}

impl Backend for Remote {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let line = json!({"id": id, "method": method, "params": params}).to_string();
        // One retry with a fresh connection only if the line was not written yet (the app may have
        // restarted). Never resend after writing, or a slow command could run twice.
        // A connection that was already open and that the app closed or reset is stale (the app
        // restarted or dropped it): the request did not reach a live app, so it is sent again on a
        // fresh one. A timeout is never retried.
        let reused = self.conn.is_some();
        let reply = match self.roundtrip(&line) {
            Ok(r) => r,
            Err(e) if !e.written || (reused && is_stale(&e.err)) => {
                self.conn = None;
                self.roundtrip(&line).map_err(|e| {
                    self.conn = None;
                    format!("Lantern Grid app at {} is not reachable: {}", self.addr, e.err)
                })?
            }
            Err(e) => {
                self.conn = None;
                return Err(format!("Lantern Grid app at {} did not reply: {}", self.addr, e.err));
            }
        };
        let v: Value = serde_json::from_str(reply.trim()).map_err(|e| format!("bad reply from app: {e}"))?;
        if v.get("ok").and_then(Value::as_bool) == Some(true) {
            Ok(v.get("result").cloned().unwrap_or(Value::Null))
        } else {
            Err(v.get("error").and_then(Value::as_str).unwrap_or("unknown error").to_string())
        }
    }

    fn has_ui(&self) -> bool {
        true
    }

    fn describe(&self) -> String {
        format!("connected to the Lantern Grid app at {}", self.addr)
    }
}

/// Whether `err` says the peer had already closed or reset the connection.
fn is_stale(err: &std::io::Error) -> bool {
    use std::io::ErrorKind::{BrokenPipe, ConnectionAborted, ConnectionReset, UnexpectedEof};
    matches!(err.kind(), BrokenPipe | ConnectionAborted | ConnectionReset | UnexpectedEof)
}
