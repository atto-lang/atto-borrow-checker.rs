//! The dashboard server, over real connections.

mod common;

use atto_borrow_checker::wire_v1::parse_json;
use common::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Stdio};

struct Server(Child, String);

impl Server {
    fn start(store: &[&str]) -> Self {
        let mut child = command(CHECK)
            .args([&["serve", "--listen", "127.0.0.1:0"], store].concat())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let address = line
            .trim()
            .strip_prefix("dashboard: http://")
            .and_then(|rest| rest.strip_suffix('/'))
            .unwrap_or_else(|| panic!("{line:?}"))
            .to_owned();
        Server(child, address)
    }
    fn send(&self, request: &str) -> String {
        let mut stream = TcpStream::connect(&self.1).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut reply = String::new();
        // A refused request may be closed before it is read in full.
        let _ = stream.read_to_string(&mut reply);
        reply
    }
    fn get(&self, target: &str) -> (String, String) {
        let reply = self.send(&format!(
            "GET {target} HTTP/1.1\r\nHost: {}\r\n\r\n",
            self.1
        ));
        let (head, body) = reply.split_once("\r\n\r\n").unwrap();
        (head.to_owned(), body.to_owned())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn history(folder: &Folder) -> (String, String) {
    let file = folder.file(
        "<script>alert(1)</script>.atto".replace('/', "_").as_str(),
        "fnc main(): int {\n  val a = new Box();\n  val b = take! a;\n  return a.value;\n}\n",
    );
    let log = folder.0.join("runs.jsonl").to_str().unwrap().to_owned();
    let db = folder.0.join("runs.db").to_str().unwrap().to_owned();
    assert_eq!(
        code(&run(CHECK, &["check", &file, "--log", &log, "--db", &db])),
        1
    );
    (log, db)
}

#[test]
fn pages_and_api_answer_from_either_store() {
    let folder = Folder::new("serve");
    let (log, db) = history(&folder);
    let mut bodies = Vec::new();
    for store in [["--log", &log], ["--db", &db]] {
        let server = Server::start(&store);
        for (target, kind) in [
            ("/", "text/html"),
            ("/dashboard.js", "text/javascript"),
            ("/dashboard.css", "text/css"),
            ("/healthz", "application/json"),
            ("/api/v1/codes", "application/json"),
        ] {
            let (head, body) = server.get(target);
            assert!(head.starts_with("HTTP/1.1 200 OK"), "{target}: {head}");
            assert!(
                head.contains(&format!("Content-Type: {kind}")),
                "{target}: {head}"
            );
            assert!(head.contains("Content-Security-Policy: default-src 'none'"));
            assert!(head.contains("nosniff") && !body.is_empty());
        }
        let page = parse_json(&server.get("/api/v1/runs").1).unwrap();
        let id = string(get(&list(get(&page, "runs"))[0], "id")).to_owned();
        let detail = server.get(&format!("/api/v1/runs/{id}")).1;
        let findings = parse_json(&detail).unwrap();
        assert_eq!(
            string(get(&list(get(&findings, "findings"))[0], "code")),
            "E_MOVED"
        );
        bodies.push(detail);
    }
    assert_eq!(bodies[0], bodies[1]);
}

#[test]
fn requests_that_are_not_for_this_server_are_refused() {
    let folder = Folder::new("refuse");
    let (log, _) = history(&folder);
    let server = Server::start(&["--log", &log]);
    let own = &server.1;
    for (request, status) in [
        // A web page can point its own DNS name at 127.0.0.1.
        (
            "GET /api/v1/runs HTTP/1.1\r\nHost: attacker.example\r\n\r\n".to_owned(),
            "421",
        ),
        ("GET /api/v1/runs HTTP/1.1\r\n\r\n".to_owned(), "421"),
        (
            format!("GET /api/v1/runs HTTP/1.1\r\nHost: {own}\r\nHost: attacker.example\r\n\r\n"),
            "421",
        ),
        (
            format!("POST /api/v1/runs HTTP/1.1\r\nHost: {own}\r\nContent-Length: 0\r\n\r\n"),
            "405",
        ),
        (
            format!("GET /../Cargo.toml HTTP/1.1\r\nHost: {own}\r\n\r\n"),
            "404",
        ),
        (
            format!("GET /api/v1/runs/../../x HTTP/1.1\r\nHost: {own}\r\n\r\n"),
            "404",
        ),
        (
            format!("GET /api/v1/runs/0000000000000000 HTTP/1.1\r\nHost: {own}\r\n\r\n"),
            "404",
        ),
        (
            format!("GET /api/v1/runs?limit=9999 HTTP/1.1\r\nHost: {own}\r\n\r\n"),
            "400",
        ),
        ("nonsense\r\n\r\n".to_owned(), "400"),
    ] {
        let reply = server.send(&request);
        assert!(
            reply.starts_with(&format!("HTTP/1.1 {status} ")),
            "{request:?} gave {reply:?}"
        );
    }
    let head = server.send(&format!("HEAD / HTTP/1.1\r\nHost: {own}\r\n\r\n"));
    assert!(
        head.starts_with("HTTP/1.1 200") && head.ends_with("\r\n\r\n"),
        "no body: {head:?}"
    );
    // An endless header line is cut off, and the server keeps working.
    server.send(&format!("GET / HTTP/1.1\r\nX: {}", "a".repeat(40_000)));
    assert!(server.get("/healthz").0.starts_with("HTTP/1.1 200"));
}

#[test]
fn it_does_not_start_exposed_or_without_a_history() {
    let folder = Folder::new("start");
    let (log, _) = history(&folder);
    let missing = folder.0.join("missing.jsonl");
    for (args, reason) in [
        (
            vec!["--log", &log, "--listen", "0.0.0.0:0"],
            "--allow-remote",
        ),
        (vec!["--log", missing.to_str().unwrap()], "No such file"),
        (vec!["--log", &log, "--listen", "nonsense"], "--listen"),
    ] {
        let output = run(CHECK, &[&["serve"], &args[..]].concat());
        assert_eq!(code(&output), 2);
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(reason),
            "{output:?}"
        );
    }
}
