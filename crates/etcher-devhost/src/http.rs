//! The host's own small HTTP server and client: JSON over loopback, one request per connection.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering::*};
use std::sync::Arc;
use std::time::Duration;

pub const PORT: u16 = 8771;
const HEAD_BYTES: u64 = 8 * 1024;
const BODY_BYTES: usize = 64 * 1024;
const CONNECTIONS: usize = 16;

pub struct Request {
    pub method: String,
    pub path: String,
    pub body: Value,
}

/// An answer, or a status and what went wrong in plain words.
pub type Reply = Result<Value, (u16, String)>;

/// Answers requests until the process ends.
pub fn serve(listener: TcpListener, handle: impl Fn(Request) -> Reply + Send + Sync + 'static) {
    let (handle, open) = (Arc::new(handle), Arc::new(AtomicUsize::new(0)));
    let port = listener.local_addr().map_or(PORT, |a| a.port());
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        if open.fetch_add(1, AcqRel) >= CONNECTIONS {
            open.fetch_sub(1, AcqRel);
            continue;
        }
        let (handle, done) = (handle.clone(), open.clone());
        let answer = move || {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
            let reply = read(&stream, port).and_then(|request| handle(request));
            let (status, body) = match reply {
                Ok(body) => (200, body),
                Err((status, error)) => (status, json!({ "error": error })),
            };
            let body = body.to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                 Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
                if status == 200 { "OK" } else { "Error" },
                body.len()
            );
            done.fetch_sub(1, AcqRel);
        };
        if std::thread::Builder::new().name("http".into()).spawn(answer).is_err() {
            open.fetch_sub(1, AcqRel);
        }
    }
}

fn read(stream: &TcpStream, port: u16) -> Result<Request, (u16, String)> {
    let bad = |what: &str| (400, what.to_owned());
    let mut reader = BufReader::new(stream);
    let mut head = (&mut reader).take(HEAD_BYTES);
    let mut line = || {
        let mut line = String::new();
        match head.read_line(&mut line) {
            Ok(_) if line.ends_with('\n') => Ok(line.trim_end().to_owned()),
            _ => Err(bad("The request was cut short or too long")),
        }
    };
    let first = line()?;
    let mut words = first.split(' ');
    let (method, path) = (words.next().unwrap_or_default().to_owned(), words.next().unwrap_or_default().to_owned());
    let (mut ours, mut host, mut length) = (false, String::new(), 0);
    loop {
        let line = line()?;
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').ok_or_else(|| bad("A header is malformed"))?;
        let value = value.trim();
        match name.to_ascii_lowercase().as_str() {
            "x-etcher" => ours = value == "1",
            "host" => host = value.to_ascii_lowercase(),
            // only web pages send this, and none of them has business here
            "origin" => return Err((403, "Web pages may not use this".into())),
            "content-length" => length = value.parse().map_err(|_| bad("The length is not a number"))?,
            "transfer-encoding" => return Err(bad("Send a Content-Length")),
            _ => {}
        }
    }
    if !ours || (host != format!("127.0.0.1:{port}") && host != format!("localhost:{port}")) {
        return Err((403, "This is for Etcher only".into()));
    }
    if length > BODY_BYTES {
        return Err((413, "The request is too long".into()));
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).map_err(|_| bad("The request was cut short"))?;
    let body = if body.is_empty() { json!({}) } else { serde_json::from_slice(&body).map_err(|_| bad("That is not JSON"))? };
    Ok(Request { method, path, body })
}

/// Asks a running host. `Err` means there is none, or it did not answer.
pub fn call(port: u16, method: &str, path: &str, body: &Value) -> std::io::Result<(u16, Value)> {
    let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port).into();
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(2))?;
    stream.set_read_timeout(Some(Duration::from_secs(20)))?;
    let body = body.to_string();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Etcher: 1\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply)?;
    let parsed = reply.split_once("\r\n\r\n").and_then(|(head, body)| {
        Some((head.split(' ').nth(1)?.parse().ok()?, serde_json::from_str(body).ok()?))
    });
    parsed.ok_or_else(|| std::io::ErrorKind::InvalidData.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(port: u16, request: &str) -> String {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        reply
    }

    #[test]
    fn only_etcher_gets_an_answer() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            serve(listener, |r| match r.path.as_str() {
                "/echo" => Ok(json!({ "method": r.method, "body": r.body })),
                _ => Err((404, "There is nothing here".into())),
            })
        });
        let (status, reply) = call(port, "POST", "/echo", &json!({ "name": "Bäss" })).unwrap();
        assert_eq!((status, reply), (200, json!({ "method": "POST", "body": { "name": "Bäss" } })));
        assert_eq!(call(port, "GET", "/other", &json!({})).unwrap(), (404, json!({ "error": "There is nothing here" })));

        let host = format!("Host: 127.0.0.1:{port}\r\n");
        for (request, status) in [
            (format!("GET /echo HTTP/1.1\r\n{host}X-Etcher: 1\r\n\r\n"), 200),
            (format!("GET /echo HTTP/1.1\r\n{host}\r\n"), 403),
            ("GET /echo HTTP/1.1\r\nHost: evil.example\r\nX-Etcher: 1\r\n\r\n".into(), 403),
            (format!("GET /echo HTTP/1.1\r\n{host}X-Etcher: 1\r\nOrigin: http://127.0.0.1\r\n\r\n"), 403),
            (format!("POST /echo HTTP/1.1\r\n{host}X-Etcher: 1\r\nContent-Length: 2\r\n\r\n{{x"), 400),
            (format!("POST /echo HTTP/1.1\r\n{host}X-Etcher: 1\r\nContent-Length: 99999\r\n\r\n"), 413),
        ] {
            assert!(raw(port, &request).starts_with(&format!("HTTP/1.1 {status} ")), "{request}");
        }
    }
}
