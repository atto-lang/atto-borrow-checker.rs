//! The local dashboard: a small read-only HTTP server over a run history.
//!
//! It answers GET and HEAD, never writes, and never reads a path from a
//! request. By default it listens on loopback and refuses requests whose
//! `Host` is not this server, which stops a web page from reading the history
//! through a DNS name that resolves to 127.0.0.1.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use atto_borrow_checker::wire_v1::{write_json, Json};

use crate::catalog;
use crate::history::{page_json, Store};
use crate::render::{obj, s, VERSION};

const PAGE: &str = include_str!("../../web/index.html");
const SCRIPT: &str = include_str!("../../web/dashboard.js");
const STYLE: &str = include_str!("../../web/dashboard.css");
const MAX_CONNECTIONS: usize = 32;
const MAX_REQUEST_BYTES: u64 = 16 * 1024;
const TIMEOUT: Duration = Duration::from_secs(5);

struct Reply {
    status: &'static str,
    kind: &'static str,
    body: String,
}

fn json(status: &'static str, value: &Json) -> Reply {
    Reply {
        status,
        kind: "application/json; charset=utf-8",
        body: write_json(value),
    }
}

fn error(status: &'static str, message: &str) -> Reply {
    json(status, &obj(vec![("error", s(message))]))
}

struct Server {
    store: Store,
    /// Accepted `Host` values, or `None` when any host is allowed.
    hosts: Option<Vec<String>>,
    active: AtomicUsize,
}

pub fn run(store: Store, listen: &str, allow_remote: bool) -> Result<(), String> {
    // Fail now, not on the first page view, when the history is unusable.
    store.recent(1)?;
    let addresses: Vec<SocketAddr> = listen
        .to_socket_addrs()
        .map_err(|error| format!("--listen {listen}: {error}"))?
        .collect();
    let remote = addresses.iter().any(|address| !address.ip().is_loopback());
    if remote && !allow_remote {
        return Err(format!(
            "--listen {listen} is reachable from other machines and the dashboard has no login; add --allow-remote to accept that"
        ));
    }
    let listener =
        TcpListener::bind(&addresses[..]).map_err(|error| format!("--listen {listen}: {error}"))?;
    let address = listener.local_addr().map_err(|error| error.to_string())?;
    let port = address.port();
    let server = Arc::new(Server {
        store,
        hosts: (!remote).then(|| {
            vec![
                format!("localhost:{port}"),
                format!("127.0.0.1:{port}"),
                format!("[::1]:{port}"),
                address.to_string(),
            ]
        }),
        active: AtomicUsize::new(0),
    });
    println!("dashboard: http://{address}/");
    std::io::stdout()
        .flush()
        .map_err(|error| error.to_string())?;
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            // For example out of file descriptors: give requests time to end.
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        if server.active.fetch_add(1, Ordering::AcqRel) >= MAX_CONNECTIONS {
            server.active.fetch_sub(1, Ordering::AcqRel);
            continue;
        }
        let shared = Arc::clone(&server);
        let started = std::thread::Builder::new().spawn(move || {
            let _ = shared.answer(stream);
            shared.active.fetch_sub(1, Ordering::AcqRel);
        });
        if started.is_err() {
            server.active.fetch_sub(1, Ordering::AcqRel);
        }
    }
    Ok(())
}

impl Server {
    fn answer(&self, mut stream: TcpStream) -> std::io::Result<()> {
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        let mut head = Vec::new();
        let mut reader = BufReader::new((&stream).take(MAX_REQUEST_BYTES));
        loop {
            let before = head.len();
            reader.read_until(b'\n', &mut head)?;
            let line = &head[before..];
            if line.is_empty() || line == b"\r\n" || line == b"\n" {
                break;
            }
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        let (reply, with_body) = self.route(&head);
        write!(
            stream,
            "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\
             Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n\
             Cross-Origin-Resource-Policy: same-origin\r\n\
             Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
             base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n\r\n",
            reply.status,
            reply.kind,
            reply.body.len()
        )?;
        if with_body {
            stream.write_all(reply.body.as_bytes())?;
        }
        stream.flush()
    }

    fn route(&self, head: &str) -> (Reply, bool) {
        let mut lines = head.lines();
        let mut first = lines.next().unwrap_or_default().split(' ');
        let (method, target, version) = (first.next(), first.next(), first.next());
        let (Some(method), Some(target), Some("HTTP/1.1" | "HTTP/1.0"), None) =
            (method, target, version, first.next())
        else {
            return (error("400 Bad Request", "malformed request"), true);
        };
        if let Some(hosts) = &self.hosts {
            let named: Vec<&str> = lines
                .filter_map(|line| line.split_once(':'))
                .filter(|(name, _)| name.eq_ignore_ascii_case("host"))
                .map(|(_, value)| value.trim())
                .collect();
            let known = matches!(named[..], [host] if hosts.iter().any(|own| own.eq_ignore_ascii_case(host)));
            if !known {
                return (error("421 Misdirected Request", "unknown host"), true);
            }
        }
        if method != "GET" && method != "HEAD" {
            return (
                error("405 Method Not Allowed", "this server is read-only"),
                true,
            );
        }
        (self.resource(target), method == "GET")
    }

    fn resource(&self, target: &str) -> Reply {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let page = |kind, body: &str| Reply {
            status: "200 OK",
            kind,
            body: body.to_string(),
        };
        match path {
            "/" => page("text/html; charset=utf-8", PAGE),
            "/dashboard.js" => page("text/javascript; charset=utf-8", SCRIPT),
            "/dashboard.css" => page("text/css; charset=utf-8", STYLE),
            "/healthz" => json(
                "200 OK",
                &obj(vec![("ok", Json::Bool(true)), ("version", s(VERSION))]),
            ),
            "/api/v1/codes" => {
                let entries = catalog::codes().filter_map(catalog::json);
                json(
                    "200 OK",
                    &obj(vec![("codes", Json::Arr(entries.collect()))]),
                )
            }
            "/api/v1/runs" => {
                let limit = match query
                    .split('&')
                    .find_map(|part| part.strip_prefix("limit="))
                {
                    None => 100,
                    Some(text) => match text.parse::<usize>() {
                        Ok(limit @ 1..=500) => limit,
                        _ => return error("400 Bad Request", "limit must be 1 to 500"),
                    },
                };
                match self.store.recent(limit) {
                    Ok(page) => json("200 OK", &page_json(&page)),
                    Err(message) => error("500 Internal Server Error", &message),
                }
            }
            _ => match path.strip_prefix("/api/v1/runs/") {
                Some(id) if id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit()) => {
                    match self.store.find(id) {
                        Ok(Some(run)) => json("200 OK", &run.json(true)),
                        Ok(None) => error("404 Not Found", "no such run"),
                        Err(message) => error("500 Internal Server Error", &message),
                    }
                }
                _ => error("404 Not Found", "no such page"),
            },
        }
    }
}
