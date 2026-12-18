use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};

const TOKEN: &str = "test-token";

struct Server {
    child: Child,
    addr: String,
}

impl Server {
    fn start() -> Server {
        let mut child = Command::new(env!("CARGO_BIN_EXE_rest-api"))
            .args(["--addr", "127.0.0.1:0"])
            .env("REST_API_TOKEN", TOKEN)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stderr.as_mut().unwrap())
            .read_line(&mut line)
            .unwrap();
        let addr = line
            .trim()
            .strip_prefix("listening on ")
            .expect("startup line")
            .to_string();
        Server { child, addr }
    }

    /// Sends one request with the right token and returns the status code and the body.
    fn request(&self, method: &str, path: &str, body: &str) -> (u16, String) {
        self.request_with(method, path, body, &format!("Bearer {TOKEN}"))
    }

    /// Like `request`, with the given `Authorization` header value (empty sends none).
    fn request_with(&self, method: &str, path: &str, body: &str, auth: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(&self.addr).unwrap();
        let auth = if auth.is_empty() {
            String::new()
        } else {
            format!("Authorization: {auth}\r\n")
        };
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: x\r\n{auth}Connection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
        (status, body.to_string())
    }

    fn json(&self, method: &str, path: &str, body: &str) -> (u16, serde_json::Value) {
        let (status, body) = self.request(method, path, body);
        (
            status,
            serde_json::from_str(&body).unwrap_or(serde_json::Value::Null),
        )
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn lists_and_gets_people() {
    let server = Server::start();
    let (status, people) = server.json("GET", "/people", "");
    assert_eq!(status, 200);
    assert_eq!(people.as_array().unwrap().len(), 3);
    assert_eq!(people[0]["address"]["city"], "City X");
    assert!(people[2].get("address").is_none());

    let (status, person) = server.json("GET", "/people/2", "");
    assert_eq!(status, 200);
    assert_eq!(person["firstname"], "Koko");

    let (status, body) = server.request("GET", "/people/99", "");
    assert_eq!((status, body.as_str()), (404, "person not found\n"));
}

#[test]
fn finds_people_by_name() {
    let server = Server::start();
    let (status, people) = server.json("GET", "/find-people?firstname=john&lastname=doe", "");
    assert_eq!(status, 200);
    assert_eq!(people.as_array().unwrap().len(), 1);
    let (_, people) = server.json("GET", "/find-people?lastname=Doe", "");
    assert_eq!(people.as_array().unwrap().len(), 2);
    let (_, people) = server.json("GET", "/find-people?firstname=nobody", "");
    assert_eq!(people, serde_json::json!([]));
}

#[test]
fn creates_and_deletes_a_person() {
    let server = Server::start();
    let new = r#"{"id":"4","firstname":"Jane","lastname":"Roe"}"#;
    let (status, person) = server.json("POST", "/people", new);
    assert_eq!(status, 201);
    assert_eq!(person["id"], "4");
    assert_eq!(server.json("GET", "/people/4", "").0, 200);

    assert_eq!(server.request("POST", "/people", new).0, 409);
    assert_eq!(server.request("DELETE", "/people/4", "").0, 204);
    assert_eq!(server.request("DELETE", "/people/4", "").0, 404);
    assert_eq!(server.request("GET", "/people/4", "").0, 404);
}

#[test]
fn rejects_bad_bodies() {
    let server = Server::start();
    assert_eq!(
        server.request("POST", "/people", "not json"),
        (400, "invalid JSON body\n".to_string())
    );
    assert_eq!(
        server.request("POST", "/people", r#"{"firstname":"x"}"#),
        (400, "id is required\n".to_string())
    );
    let big = format!(r#"{{"id":"9","firstname":"{}"}}"#, "a".repeat(16 << 10));
    assert_eq!(server.request("POST", "/people", &big).0, 413);
}

#[test]
fn a_full_store_refuses_more_people() {
    let server = Server::start();
    for i in 4..=1000 {
        let body = format!(r#"{{"id":"{i}"}}"#);
        assert_eq!(server.request("POST", "/people", &body).0, 201);
    }
    assert_eq!(
        server.request("POST", "/people", r#"{"id":"1001"}"#),
        (507, "store is full\n".to_string())
    );
    assert_eq!(server.request("DELETE", "/people/1", "").0, 204);
    assert_eq!(server.request("POST", "/people", r#"{"id":"1001"}"#).0, 201);
}

#[test]
fn requests_without_the_right_token_get_401() {
    let server = Server::start();
    for auth in [
        "",
        "Bearer wrong",
        "Bearer ",
        "test-token",
        "Basic dGVzdC10b2tlbg==",
    ] {
        assert_eq!(
            server.request_with("GET", "/people", "", auth),
            (401, "missing or wrong token\n".to_string()),
            "auth {auth:?}"
        );
    }
    assert_eq!(server.request_with("DELETE", "/people/1", "", "").0, 401);
    assert_eq!(
        server
            .request_with("POST", "/people", r#"{"id":"9"}"#, "")
            .0,
        401
    );
    // Nothing changed behind the refused requests.
    let (_, people) = server.json("GET", "/people", "");
    assert_eq!(people.as_array().unwrap().len(), 3);
}

#[test]
fn starting_without_a_token_exits_1() {
    let output = Command::new(env!("CARGO_BIN_EXE_rest-api"))
        .args(["--addr", "127.0.0.1:0"])
        .env_remove("REST_API_TOKEN")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("REST_API_TOKEN")
    );
}

#[test]
fn unknown_route_is_404_and_wrong_method_is_405() {
    let server = Server::start();
    assert_eq!(server.request("GET", "/nope", "").0, 404);
    assert_eq!(server.request("DELETE", "/people", "").0, 405);
}

#[test]
fn sigterm_stops_the_server_with_exit_code_0() {
    let mut server = Server::start();
    assert_eq!(server.request("GET", "/people", "").0, 200);
    let kill = Command::new("kill")
        .arg("-TERM")
        .arg(server.child.id().to_string())
        .status()
        .unwrap();
    assert!(kill.success());
    let status = server.child.wait().unwrap();
    assert_eq!(status.code(), Some(0));
}

#[test]
fn a_busy_address_exits_1() {
    let first = Server::start();
    let output = Command::new(env!("CARGO_BIN_EXE_rest-api"))
        .args(["--addr", &first.addr])
        .env("REST_API_TOKEN", TOKEN)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("listen failed")
    );
}
