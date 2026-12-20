//! The two small network pieces: a plain HTTP caller for Etcher's local API
//! and a minimal WebSocket client for Stream Deck. Nothing else is linked in,
//! so the plugin stays tiny and idle costs nothing.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::OnceLock;
use std::time::Duration;

// ------------------------------------------------------------------ base64

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { B64[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { B64[n as usize & 63] as char } else { '=' });
    }
    out
}

// -------------------------------------------------------------------- HTTP

/// Where Etcher listens. `ETCHER_ADDR` overrides it (the fake deck uses that).
pub fn etcher_addr() -> &'static str {
    static A: OnceLock<String> = OnceLock::new();
    A.get_or_init(|| std::env::var("ETCHER_ADDR").unwrap_or_else(|_| "127.0.0.1:8768".into()))
}

fn connect() -> Result<TcpStream, String> {
    let addr: SocketAddr = etcher_addr().to_socket_addrs().map_err(|e| e.to_string())?.next().ok_or("no address")?;
    TcpStream::connect_timeout(&addr, Duration::from_millis(500)).map_err(|e| format!("Etcher is not running ({e})"))
}

/// One call to Etcher. Returns the status and the body text.
fn http(mut s: TcpStream, method: &str, path: &str, body: Option<&str>, timeout: Duration) -> Result<(u16, String), String> {
    let _ = s.set_read_timeout(Some(timeout));
    let _ = s.set_write_timeout(Some(timeout));
    let _ = s.set_nodelay(true);
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {}\r\nX-Etcher: 1\r\nConnection: close\r\nAccept: application/json\r\n", etcher_addr());
    if let Some(b) = body {
        req.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", b.len()));
    }
    req.push_str("\r\n");
    if let Some(b) = body {
        req.push_str(b);
    }
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut raw = Vec::with_capacity(16 * 1024);
    s.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or("short reply")?;
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let code: u16 = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or("bad status line")?;
    let mut payload = raw[split + 4..].to_vec();
    if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        payload = unchunk(&payload);
    }
    Ok((code, String::from_utf8_lossy(&payload).into_owned()))
}

fn unchunk(mut b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len());
    while let Some(p) = b.windows(2).position(|w| w == b"\r\n") {
        let n = usize::from_str_radix(String::from_utf8_lossy(&b[..p]).trim(), 16).unwrap_or(0);
        if n == 0 || b.len() < p + 2 + n {
            break;
        }
        out.extend_from_slice(&b[p + 2..p + 2 + n]);
        b = &b[(p + 2 + n + 2).min(b.len())..];
    }
    out
}

/// GET that returns the body on a 200 and the error text otherwise.
pub fn get(path: &str) -> Result<String, String> {
    let (code, body) = http(connect()?, "GET", path, None, Duration::from_secs(3))?;
    if code == 200 { Ok(body) } else { Err(error_text(&body, code)) }
}

pub enum PostError {
    Rejected(String),
    Uncertain(String),
}

pub fn post(path: &str, body: &str) -> Result<(), PostError> {
    let stream = connect().map_err(PostError::Rejected)?;
    let (code, text) = http(stream, "POST", path, Some(body), Duration::from_secs(5))
        .map_err(PostError::Uncertain)?;
    match code {
        200 => Ok(()),
        400..=499 => Err(PostError::Rejected(error_text(&text, code))),
        _ => Err(PostError::Uncertain(error_text(&text, code))),
    }
}

fn error_text(body: &str, code: u16) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v["error"].as_str().map(str::to_string))
        .unwrap_or_else(|| format!("Etcher said {code}"))
}

// --------------------------------------------------------------- WebSocket

pub struct WsWriter {
    s: TcpStream,
    n: u32,
}

pub struct WsReader {
    r: BufReader<TcpStream>,
    // A Ping can arrive between a key event's first and last frame.
    partial: Vec<u8>,
}

pub enum Frame {
    Text(String),
    Ping(Vec<u8>),
    Close,
}

/// Connect to Stream Deck's socket on `port` and finish the handshake.
pub fn ws_connect(port: u16) -> Result<(WsWriter, WsReader), String> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).map_err(|e| e.to_string())?;
    let _ = s.set_nodelay(true);
    let key = base64(&std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(7).to_le_bytes());
    let req = format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n");
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut r = BufReader::new(s.try_clone().map_err(|e| e.to_string())?);
    let mut line = String::new();
    r.read_line(&mut line).map_err(|e| e.to_string())?;
    if !line.contains(" 101 ") {
        return Err(format!("socket refused: {}", line.trim()));
    }
    loop {
        line.clear();
        r.read_line(&mut line).map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            break;
        }
    }
    Ok((WsWriter { s, n: 0x9E37_79B9 }, WsReader { r, partial: Vec::new() }))
}

impl WsWriter {
    fn frame(&mut self, op: u8, payload: &[u8]) -> Result<(), String> {
        self.n = self.n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let mask = self.n.to_le_bytes();
        let mut f = Vec::with_capacity(payload.len() + 14);
        f.push(0x80 | op);
        match payload.len() {
            n if n < 126 => f.push(0x80 | n as u8),
            n if n <= 0xFFFF => {
                f.push(0x80 | 126);
                f.extend_from_slice(&(n as u16).to_be_bytes());
            }
            n => {
                f.push(0x80 | 127);
                f.extend_from_slice(&(n as u64).to_be_bytes());
            }
        }
        f.extend_from_slice(&mask);
        f.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        self.s.write_all(&f).map_err(|e| e.to_string())
    }

    pub fn text(&mut self, t: &str) -> Result<(), String> {
        self.frame(1, t.as_bytes())
    }

    pub fn pong(&mut self, p: &[u8]) -> Result<(), String> {
        self.frame(10, p)
    }
}

impl WsReader {
    /// The next message. Blocks until one arrives.
    pub fn next(&mut self) -> Result<Frame, String> {
        loop {
            let mut h = [0u8; 2];
            self.r.read_exact(&mut h).map_err(|e| e.to_string())?;
            let (fin, op) = (h[0] & 0x80 != 0, h[0] & 0x0F);
            let masked = h[1] & 0x80 != 0;
            let mut len = (h[1] & 0x7F) as usize;
            if len == 126 {
                let mut b = [0u8; 2];
                self.r.read_exact(&mut b).map_err(|e| e.to_string())?;
                len = u16::from_be_bytes(b) as usize;
            } else if len == 127 {
                let mut b = [0u8; 8];
                self.r.read_exact(&mut b).map_err(|e| e.to_string())?;
                len = u64::from_be_bytes(b) as usize;
            }
            let mut mask = [0u8; 4];
            if masked {
                self.r.read_exact(&mut mask).map_err(|e| e.to_string())?;
            }
            let mut p = vec![0u8; len];
            self.r.read_exact(&mut p).map_err(|e| e.to_string())?;
            if masked {
                p.iter_mut().enumerate().for_each(|(i, b)| *b ^= mask[i % 4]);
            }
            match op {
                8 => return Ok(Frame::Close),
                9 if fin && len <= 125 => return Ok(Frame::Ping(p)),
                9 => return Err("invalid Stream Deck ping".into()),
                10 => continue,
                _ => {
                    if !fin {
                        self.partial.extend_from_slice(&p);
                        continue;
                    }
                    if !self.partial.is_empty() {
                        self.partial.extend_from_slice(&p);
                        p = std::mem::take(&mut self.partial);
                    }
                    let text = String::from_utf8(p).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
                    return Ok(Frame::Text(text));
                }
            }
        }
    }
}
