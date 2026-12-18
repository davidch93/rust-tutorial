//! A people REST API with the data in memory.

use std::future::Future;
use std::io;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;

/// The largest request body `POST /people` accepts.
pub const MAX_BODY_BYTES: usize = 8 << 10;

/// The most people `Store::create` lets the store hold, so POSTs cannot fill the memory. `Store::with` does not check it.
pub const MAX_PEOPLE: usize = 1000;

/// How long requests in flight get to finish on shutdown.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub city: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub firstname: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lastname: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<Address>,
}

/// Why `Store::create` refused a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateError {
    Duplicate,
    Full,
}

/// The people, shared between requests.
#[derive(Debug, Clone)]
pub struct Store {
    people: Arc<RwLock<Vec<Person>>>,
}

impl Default for Store {
    /// A store with the sample data.
    fn default() -> Store {
        let person = |id: &str, first: &str, last: &str, address: Option<(&str, &str)>| Person {
            id: id.into(),
            firstname: first.into(),
            lastname: last.into(),
            address: address.map(|(city, state)| Address {
                city: city.into(),
                state: state.into(),
            }),
        };
        Store::with(vec![
            person("1", "John", "Doe", Some(("City X", "State X"))),
            person("2", "Koko", "Doe", Some(("City Z", "State Y"))),
            person("3", "Francis", "Sunday", None),
        ])
    }
}

impl Store {
    /// A store with `people`, however many; only `create` enforces `MAX_PEOPLE`.
    pub fn with(people: Vec<Person>) -> Store {
        Store {
            people: Arc::new(RwLock::new(people)),
        }
    }

    pub fn all(&self) -> Vec<Person> {
        self.people.read().unwrap().clone()
    }

    pub fn get(&self, id: &str) -> Option<Person> {
        self.people
            .read()
            .unwrap()
            .iter()
            .find(|p| p.id == id)
            .cloned()
    }

    /// Matching is case-insensitive and an empty value matches everyone.
    pub fn find(&self, firstname: &str, lastname: &str) -> Vec<Person> {
        let matches = |value: &str, wanted: &str| {
            wanted.is_empty() || value.to_lowercase() == wanted.to_lowercase()
        };
        let people = self.people.read().unwrap();
        people
            .iter()
            .filter(|p| matches(&p.firstname, firstname) && matches(&p.lastname, lastname))
            .cloned()
            .collect()
    }

    /// Fails when a person with the same ID already exists or the store is full.
    pub fn create(&self, person: Person) -> Result<(), CreateError> {
        let mut people = self.people.write().unwrap();
        if people.iter().any(|p| p.id == person.id) {
            return Err(CreateError::Duplicate);
        }
        if people.len() >= MAX_PEOPLE {
            return Err(CreateError::Full);
        }
        people.push(person);
        Ok(())
    }

    /// Returns false when no person has that ID.
    pub fn delete(&self, id: &str) -> bool {
        let mut people = self.people.write().unwrap();
        match people.iter().position(|p| p.id == id) {
            Some(index) => {
                people.remove(index);
                true
            }
            None => false,
        }
    }
}

#[derive(Debug, Deserialize)]
struct FindParams {
    #[serde(default)]
    firstname: String,
    #[serde(default)]
    lastname: String,
}

fn error(status: StatusCode, message: &'static str) -> Response {
    (status, format!("{message}\n")).into_response()
}

async fn get_people(State(store): State<Store>) -> Json<Vec<Person>> {
    Json(store.all())
}

async fn get_person(State(store): State<Store>, Path(id): Path<String>) -> Response {
    match store.get(&id) {
        Some(person) => Json(person).into_response(),
        None => error(StatusCode::NOT_FOUND, "person not found"),
    }
}

async fn find_people(
    State(store): State<Store>,
    Query(params): Query<FindParams>,
) -> Json<Vec<Person>> {
    Json(store.find(&params.firstname, &params.lastname))
}

async fn create_person(State(store): State<Store>, body: Bytes) -> Response {
    let Ok(person) = serde_json::from_slice::<Person>(&body) else {
        return error(StatusCode::BAD_REQUEST, "invalid JSON body");
    };
    if person.id.is_empty() {
        return error(StatusCode::BAD_REQUEST, "id is required");
    }
    match store.create(person.clone()) {
        Ok(()) => (StatusCode::CREATED, Json(person)).into_response(),
        Err(CreateError::Duplicate) => error(StatusCode::CONFLICT, "person already exists"),
        Err(CreateError::Full) => error(StatusCode::INSUFFICIENT_STORAGE, "store is full"),
    }
}

async fn delete_person(State(store): State<Store>, Path(id): Path<String>) -> Response {
    if store.delete(&id) {
        StatusCode::NO_CONTENT.into_response()
    } else {
        error(StatusCode::NOT_FOUND, "person not found")
    }
}

/// Logs the method, path, status and duration of each request.
async fn log_requests(request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_string();
    let start = Instant::now();
    let response = next.run(request).await;
    eprintln!(
        "request method={method} path={path} status={} duration={:?}",
        response.status().as_u16(),
        start.elapsed()
    );
    response
}

/// Compares without stopping at the first difference, so timing does not leak the token.
fn same_token(given: &[u8], expected: &[u8]) -> bool {
    let mut diff = given.len() ^ expected.len();
    for (i, byte) in expected.iter().enumerate() {
        diff |= usize::from(byte ^ given.get(i).copied().unwrap_or(0));
    }
    diff == 0
}

/// Rejects requests that do not carry `Authorization: Bearer <token>`.
async fn require_token(State(token): State<Arc<str>>, request: Request, next: Next) -> Response {
    let given = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        // The scheme name is case-insensitive.
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("Bearer"))
        .map(|(_, given)| given);
    match given {
        Some(given) if same_token(given.as_bytes(), token.as_bytes()) => next.run(request).await,
        _ => {
            let mut response = error(StatusCode::UNAUTHORIZED, "missing or wrong token");
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
            response
        }
    }
}

/// All routes, on top of `store`. Every request needs `Authorization: Bearer <token>`.
pub fn app(store: Store, token: &str) -> Router {
    Router::new()
        .route("/people", get(get_people).post(create_person))
        .route("/people/{id}", get(get_person).delete(delete_person))
        .route("/find-people", get(find_people))
        .layer(middleware::from_fn_with_state(
            Arc::<str>::from(token),
            require_token,
        ))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(middleware::from_fn(log_requests))
        .with_state(store)
}

/// Serves `app` on `listener` until `shutdown` completes, then stops accepting connections and gives requests in
/// flight up to `grace` to finish.
pub async fn serve(
    listener: TcpListener,
    app: Router,
    shutdown: impl Future<Output = ()> + Send + 'static,
    grace: Duration,
) -> io::Result<()> {
    let (signalled_tx, signalled_rx) = tokio::sync::oneshot::channel();
    let signal = async move {
        shutdown.await;
        let _ = signalled_tx.send(());
    };
    let server = axum::serve(listener, app).with_graceful_shutdown(signal);
    let deadline = async {
        if signalled_rx.await.is_ok() {
            tokio::time::sleep(grace).await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    tokio::select! {
        result = server => result,
        () = deadline => Err(io::Error::new(io::ErrorKind::TimedOut, "requests in flight did not finish in time")),
    }
}

/// Completes on Ctrl+C or, on Unix, `SIGTERM`.
pub async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    fn person(id: &str, first: &str, last: &str) -> Person {
        Person {
            id: id.into(),
            firstname: first.into(),
            lastname: last.into(),
            address: None,
        }
    }

    #[test]
    fn default_store_has_the_sample_people() {
        let ids: Vec<String> = Store::default().all().into_iter().map(|p| p.id).collect();
        assert_eq!(ids, ["1", "2", "3"]);
    }

    #[test]
    fn get_finds_by_id() {
        let store = Store::default();
        assert_eq!(store.get("3").unwrap().firstname, "Francis");
        assert!(store.get("9").is_none());
    }

    #[test]
    fn find_is_case_insensitive_and_empty_matches_everyone() {
        let store = Store::default();
        assert_eq!(store.find("john", "DOE").len(), 1);
        assert_eq!(store.find("", "doe").len(), 2);
        assert_eq!(store.find("", "").len(), 3);
        assert!(store.find("nobody", "").is_empty());
    }

    #[test]
    fn create_rejects_a_duplicate_id() {
        let store = Store::default();
        assert_eq!(store.create(person("4", "Jane", "Roe")), Ok(()));
        assert_eq!(
            store.create(person("4", "Other", "Roe")),
            Err(CreateError::Duplicate)
        );
        assert_eq!(store.all().len(), 4);
    }

    #[test]
    fn create_refuses_people_once_the_store_is_full() {
        let store = Store::with(Vec::new());
        for i in 0..MAX_PEOPLE {
            assert_eq!(store.create(person(&i.to_string(), "A", "B")), Ok(()));
        }
        assert_eq!(
            store.create(person("extra", "A", "B")),
            Err(CreateError::Full)
        );
        assert_eq!(store.all().len(), MAX_PEOPLE);
    }

    #[test]
    fn same_token_needs_an_exact_match() {
        assert!(same_token(b"secret", b"secret"));
        assert!(!same_token(b"secre", b"secret"));
        assert!(!same_token(b"secrets", b"secret"));
        assert!(!same_token(b"Secret", b"secret"));
        assert!(!same_token(b"", b"secret"));
    }

    #[test]
    fn delete_removes_once() {
        let store = Store::default();
        assert!(store.delete("1"));
        assert!(!store.delete("1"));
        assert_eq!(store.all().len(), 2);
    }

    #[test]
    fn empty_fields_are_left_out_of_the_json() {
        let json = serde_json::to_string(&person("1", "", "Doe")).unwrap();
        assert_eq!(json, r#"{"id":"1","lastname":"Doe"}"#);
    }

    async fn get_status(addr: std::net::SocketAddr) -> String {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream
            .write_all(b"GET /people/1 HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer t\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response.lines().next().unwrap().to_string()
    }

    #[tokio::test]
    async fn serve_answers_and_stops_when_shutdown_completes() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(serve(
            listener,
            app(Store::default(), "t"),
            async {
                let _ = rx.await;
            },
            Duration::from_secs(5),
        ));
        assert_eq!(get_status(addr).await, "HTTP/1.1 200 OK");
        tx.send(()).unwrap();
        server.await.unwrap().unwrap();
        assert!(TcpStream::connect(addr).await.is_err());
    }
}
