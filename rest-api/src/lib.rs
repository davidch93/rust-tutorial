//! A people REST API with the data in memory.

use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::header::{self, CONNECTION, CONTENT_LENGTH, TRANSFER_ENCODING};
use axum::http::{HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use http_body::{Body as _, Frame, SizeHint};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use hyper_util::server::graceful::GracefulShutdown;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tower::ServiceExt;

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
    log_request(&method, &path, response.status(), start);
    response
}

fn log_request(method: &Method, path: &str, status: StatusCode, start: Instant) {
    eprintln!(
        "request method={method} path={path} status={} duration={:?}",
        status.as_u16(),
        start.elapsed()
    );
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

/// The limits a client has to keep to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    /// How long a client gets to send the complete headers of a request, counted from its first byte (from the
    /// connection for the first request, from the end of the previous response for a request that was read ahead).
    pub headers: Duration,
    /// How long a client gets to send the complete body of a request, counted from its headers.
    pub body: Duration,
    /// How long a keep-alive connection may wait for the next request.
    pub idle: Duration,
}

impl Default for Timeouts {
    fn default() -> Timeouts {
        Timeouts {
            headers: Duration::from_secs(5),
            body: Duration::from_secs(10),
            idle: Duration::from_secs(60),
        }
    }
}

/// What a connection is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Waiting for the first byte of a request.
    Idle,
    /// Receiving the headers of a request.
    Headers,
    /// A request is being handled and answered.
    Active,
}

/// What the limits of a connection need to know. The connection is closed when `deadline` passes.
#[derive(Debug, Clone, Copy)]
struct ConnState {
    phase: Phase,
    deadline: Option<tokio::time::Instant>,
    /// How many bytes were read from the connection so far.
    read: u64,
    /// Where the headers of the current request end, once they have been read.
    head_end: Option<u64>,
    /// How much of the `\r\n\r\n` that ends headers was seen at the end of the bytes read.
    head_scan: u8,
    /// Whether to look for the end of the headers of the next request. Not when some of its bytes were read already.
    scanning: bool,
    /// Where the current request ends, when that is known.
    request_end: Option<u64>,
    /// The response is done, and the limit in `after_flush` starts once it is flushed to the client.
    flush_pending: bool,
    after_flush: Duration,
}

impl ConnState {
    fn new(headers: Duration) -> ConnState {
        ConnState {
            phase: Phase::Headers,
            deadline: Some(tokio::time::Instant::now() + headers),
            read: 0,
            head_end: None,
            head_scan: 0,
            scanning: true,
            request_end: None,
            flush_pending: false,
            after_flush: headers,
        }
    }

    /// Counts the bytes just read, and finds the end of the headers in them.
    fn bytes_read(&mut self, bytes: &[u8]) {
        let start = self.read;
        self.read += bytes.len() as u64;
        if !self.scanning || self.head_end.is_some() {
            return;
        }
        const END: &[u8] = b"\r\n\r\n";
        for (i, byte) in bytes.iter().enumerate() {
            self.head_scan = if *byte == END[self.head_scan as usize] {
                self.head_scan + 1
            } else {
                u8::from(*byte == b'\r')
            };
            if self.head_scan as usize == END.len() {
                self.head_end = Some(start + i as u64 + 1);
                return;
            }
        }
    }

    /// The response is written: waits for the next request, or for the rest of one that was read already.
    fn response_done(&mut self, headers: Duration, idle: Duration) {
        let leftover = self.request_end.is_some_and(|end| self.read > end);
        self.phase = if leftover {
            Phase::Headers
        } else {
            Phase::Idle
        };
        self.after_flush = if leftover { headers } else { idle };
        self.deadline = None;
        self.flush_pending = true;
        self.head_end = None;
        self.head_scan = 0;
        // Without knowing where this request ended, or with the next one half read, the bytes of the next request
        // can't be told from the rest.
        self.scanning = self.request_end.is_some() && !leftover;
        self.request_end = None;
    }
}

type SharedState = Arc<watch::Sender<ConnState>>;

/// A connection that tells its `SharedState` about the bytes read and the flushes.
struct TimedIo {
    inner: TcpStream,
    state: SharedState,
    headers: Duration,
}

impl AsyncRead for TimedIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let poll = Pin::new(&mut self.inner).poll_read(cx, buf);
        if matches!(poll, Poll::Ready(Ok(()))) && buf.filled().len() > before {
            let deadline = tokio::time::Instant::now() + self.headers;
            self.state.send_if_modified(|state| {
                state.bytes_read(&buf.filled()[before..]);
                if state.phase != Phase::Idle {
                    return false;
                }
                state.phase = Phase::Headers;
                state.deadline = Some(deadline);
                true
            });
        }
        poll
    }
}

impl AsyncWrite for TimedIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let poll = Pin::new(&mut self.inner).poll_flush(cx);
        if matches!(poll, Poll::Ready(Ok(()))) {
            self.state.send_if_modified(|state| {
                if !state.flush_pending {
                    return false;
                }
                state.flush_pending = false;
                if state.deadline.is_some() {
                    return false;
                }
                state.deadline = Some(tokio::time::Instant::now() + state.after_flush);
                true
            });
        }
        poll
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// A request body that notes when it has been read to the end.
struct TrackedBody {
    inner: Body,
    done: Arc<AtomicBool>,
}

impl http_body::Body for TrackedBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let poll = Pin::new(&mut self.inner).poll_frame(cx);
        if matches!(poll, Poll::Ready(None | Some(Err(_)))) || self.inner.is_end_stream() {
            self.done.store(true, Ordering::Relaxed);
        }
        poll
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

/// A response body that sets the connection waiting for its next request once hyper is done with it.
struct IdleOnDrop {
    inner: Body,
    state: SharedState,
    timeouts: Timeouts,
}

impl http_body::Body for IdleOnDrop {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        Pin::new(&mut self.inner).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

impl Drop for IdleOnDrop {
    fn drop(&mut self) {
        let Timeouts { headers, idle, .. } = self.timeouts;
        self.state
            .send_modify(|state| state.response_done(headers, idle));
    }
}

/// Handles one request: answers `408` when the body is not complete in time.
async fn handle(
    app: Router,
    state: SharedState,
    timeouts: Timeouts,
    request: hyper::Request<Incoming>,
) -> Result<Response, Infallible> {
    let length = match (
        request.headers().get(TRANSFER_ENCODING),
        request.headers().get(CONTENT_LENGTH),
    ) {
        (Some(_), _) => None,
        (None, Some(value)) => value.to_str().ok().and_then(|v| v.parse::<u64>().ok()),
        (None, None) => Some(0),
    };
    state.send_modify(|state| {
        state.phase = Phase::Active;
        state.deadline = None;
        state.request_end = state.head_end.zip(length).map(|(head, body)| head + body);
    });
    let start = Instant::now();
    let method = request.method().clone();
    let path = request.uri().path().to_string();

    let done = Arc::new(AtomicBool::new(request.body().is_end_stream()));
    let request = request.map(|body| {
        Body::new(TrackedBody {
            inner: Body::new(body),
            done: done.clone(),
        })
    });
    let body_expired = async {
        tokio::time::sleep(timeouts.body).await;
        if done.load(Ordering::Relaxed) {
            std::future::pending::<()>().await;
        }
    };
    let mut response = tokio::select! {
        response = app.oneshot(request) => response.into_response(),
        () = body_expired => {
            let mut response = error(StatusCode::REQUEST_TIMEOUT, "request body not received in time");
            response.headers_mut().insert(CONNECTION, HeaderValue::from_static("close"));
            log_request(&method, &path, response.status(), start);
            response
        }
    };
    response = response.map(|body| {
        Body::new(IdleOnDrop {
            inner: body,
            state,
            timeouts,
        })
    });
    Ok(response)
}

/// Prepares one connection: the returned future serves it until it is done, or until it breaks a limit in
/// `timeouts`.
fn serve_connection(
    stream: TcpStream,
    app: Router,
    timeouts: Timeouts,
    graceful: &GracefulShutdown,
) -> impl Future<Output = ()> + Send + use<> {
    let (sender, mut changes) = watch::channel(ConnState::new(timeouts.headers));
    let state: SharedState = Arc::new(sender);
    let io = TokioIo::new(TimedIo {
        inner: stream,
        state: state.clone(),
        headers: timeouts.headers,
    });
    let service = service_fn(move |request| handle(app.clone(), state.clone(), timeouts, request));
    let connection = graceful.watch(http1::Builder::new().serve_connection(io, service));
    async move {
        tokio::pin!(connection);
        loop {
            let deadline = changes.borrow_and_update().deadline;
            let expired = async {
                match deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = &mut connection => return,
                Ok(()) = changes.changed() => {}
                () = expired => return,
            }
        }
    }
}

/// Serves `app` on `listener` until `shutdown` completes, then stops accepting connections and gives requests in
/// flight up to `grace` to finish. Idle connections are closed at once. Clients keep to `timeouts`.
pub async fn serve(
    listener: TcpListener,
    app: Router,
    shutdown: impl Future<Output = ()> + Send + 'static,
    grace: Duration,
    timeouts: Timeouts,
) -> io::Result<()> {
    let graceful = GracefulShutdown::new();
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            () = &mut shutdown => break,
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    tokio::spawn(serve_connection(stream, app.clone(), timeouts, &graceful));
                }
                Err(e) => {
                    eprintln!("accept failed: {e}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            },
        }
    }
    drop(listener);
    tokio::time::timeout(grace, graceful.shutdown())
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "requests in flight did not finish in time",
            )
        })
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
            Timeouts::default(),
        ));
        assert_eq!(get_status(addr).await, "HTTP/1.1 200 OK");
        tx.send(()).unwrap();
        server.await.unwrap().unwrap();
        assert!(TcpStream::connect(addr).await.is_err());
    }

    const SHORT: Timeouts = Timeouts {
        headers: Duration::from_millis(300),
        body: Duration::from_millis(500),
        idle: Duration::from_millis(900),
    };

    struct Running {
        addr: std::net::SocketAddr,
        stop: tokio::sync::oneshot::Sender<()>,
        server: tokio::task::JoinHandle<io::Result<()>>,
    }

    async fn start(timeouts: Timeouts) -> Running {
        start_with(Store::default(), Duration::from_secs(10), timeouts).await
    }

    async fn start_with(store: Store, grace: Duration, timeouts: Timeouts) -> Running {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop, rx) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(serve(
            listener,
            app(store, "t"),
            async {
                let _ = rx.await;
            },
            grace,
            timeouts,
        ));
        Running { addr, stop, server }
    }

    /// Reads one response with a `Content-Length` body.
    async fn read_response(stream: &mut TcpStream) -> String {
        let mut bytes = Vec::new();
        let mut total = None;
        loop {
            let mut chunk = vec![0; 64 * 1024];
            let n = stream.read(&mut chunk).await.unwrap();
            assert!(n > 0, "closed before a whole response");
            bytes.extend_from_slice(&chunk[..n]);
            if total.is_none()
                && let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n")
            {
                let head = String::from_utf8_lossy(&bytes[..end]).to_lowercase();
                let length: usize = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: ")?.parse().ok())
                    .unwrap_or(0);
                total = Some(end + 4 + length);
            }
            if total.is_some_and(|total| bytes.len() >= total) {
                return String::from_utf8_lossy(&bytes).to_string();
            }
        }
    }

    /// Waits for the server to close `stream`, and returns what it sent and how long that took.
    async fn closed_after(stream: &mut TcpStream) -> (String, Duration) {
        let start = Instant::now();
        let mut rest = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut rest))
            .await
            .expect("the server kept the connection open")
            .unwrap_or_default();
        (String::from_utf8_lossy(&rest).to_string(), start.elapsed())
    }

    fn assert_close_to(elapsed: Duration, limit: Duration) {
        assert!(elapsed >= limit - Duration::from_millis(50), "{elapsed:?}");
        assert!(elapsed < limit + Duration::from_millis(400), "{elapsed:?}");
    }

    const GET: &[u8] = b"GET /people/1 HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer t\r\n\r\n";

    #[tokio::test]
    async fn a_client_that_sends_nothing_is_closed_after_the_header_limit() {
        let server = start(SHORT).await;
        let mut stream = TcpStream::connect(server.addr).await.unwrap();
        let (rest, elapsed) = closed_after(&mut stream).await;
        assert_eq!(rest, "");
        assert_close_to(elapsed, SHORT.headers);
    }

    #[tokio::test]
    async fn a_client_that_stops_inside_the_headers_is_closed_after_the_header_limit() {
        let server = start(SHORT).await;
        let mut stream = TcpStream::connect(server.addr).await.unwrap();
        stream.write_all(b"GET /people HTTP/1.1\r\n").await.unwrap();
        let (rest, elapsed) = closed_after(&mut stream).await;
        assert_eq!(rest, "");
        assert_close_to(elapsed, SHORT.headers);
    }

    #[tokio::test]
    async fn a_reused_connection_gets_the_header_limit_for_its_next_request() {
        let server = start(SHORT).await;
        let mut stream = TcpStream::connect(server.addr).await.unwrap();
        stream.write_all(GET).await.unwrap();
        assert!(read_response(&mut stream).await.starts_with("HTTP/1.1 200"));
        stream.write_all(b"GET /people HTTP/1.1\r\n").await.unwrap();
        let (rest, elapsed) = closed_after(&mut stream).await;
        assert_eq!(rest, "");
        assert_close_to(elapsed, SHORT.headers);
    }

    #[tokio::test]
    async fn a_slow_body_gets_408_and_the_connection_is_closed() {
        let server = start(SHORT).await;
        let mut stream = TcpStream::connect(server.addr).await.unwrap();
        stream
            .write_all(b"POST /people HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer t\r\nContent-Length: 50\r\n\r\n{\"id\"")
            .await
            .unwrap();
        let (rest, elapsed) = closed_after(&mut stream).await;
        assert!(rest.starts_with("HTTP/1.1 408"), "{rest}");
        assert_close_to(elapsed, SHORT.body);
    }

    #[tokio::test]
    async fn an_idle_keep_alive_connection_is_closed_after_the_idle_limit() {
        let server = start(SHORT).await;
        let mut stream = TcpStream::connect(server.addr).await.unwrap();
        stream.write_all(GET).await.unwrap();
        assert!(read_response(&mut stream).await.starts_with("HTTP/1.1 200"));
        let (rest, elapsed) = closed_after(&mut stream).await;
        assert_eq!(rest, "");
        assert_close_to(elapsed, SHORT.idle);
    }

    #[tokio::test]
    async fn a_slow_client_within_the_limits_gets_its_answers() {
        let server = start(SHORT).await;
        let mut stream = TcpStream::connect(server.addr).await.unwrap();
        let pause = Duration::from_millis(150);
        // The headers in two parts.
        stream
            .write_all(b"GET /people/1 HTTP/1.1\r\n")
            .await
            .unwrap();
        tokio::time::sleep(pause).await;
        stream
            .write_all(b"Host: x\r\nAuthorization: Bearer t\r\n\r\n")
            .await
            .unwrap();
        assert!(read_response(&mut stream).await.starts_with("HTTP/1.1 200"));
        // Waiting between requests, then a body in two parts.
        tokio::time::sleep(pause * 2).await;
        let body = br#"{"id":"7","firstname":"Slow"}"#;
        let head = format!(
            "POST /people HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer t\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        stream.write_all(&body[..10]).await.unwrap();
        tokio::time::sleep(pause * 2).await;
        stream.write_all(&body[10..]).await.unwrap();
        assert!(read_response(&mut stream).await.starts_with("HTTP/1.1 201"));
    }

    #[tokio::test]
    async fn an_idle_keep_alive_connection_does_not_hold_the_shutdown_up() {
        let server = start(Timeouts::default()).await;
        let mut stream = TcpStream::connect(server.addr).await.unwrap();
        stream.write_all(GET).await.unwrap();
        assert!(read_response(&mut stream).await.starts_with("HTTP/1.1 200"));
        server.stop.send(()).unwrap();
        let result = tokio::time::timeout(Duration::from_secs(2), server.server)
            .await
            .expect("the shutdown waited for the idle connection");
        result.unwrap().unwrap();
        let (rest, _) = closed_after(&mut stream).await;
        assert_eq!(rest, "");
    }

    #[tokio::test]
    async fn a_next_request_read_ahead_gets_the_header_limit() {
        let server = start(SHORT).await;
        let mut stream = TcpStream::connect(server.addr).await.unwrap();
        // A whole request and the start of the next one, in one write.
        let both = [GET, b"GET /people HTTP/1.1\r\n"].concat();
        stream.write_all(&both).await.unwrap();
        assert!(read_response(&mut stream).await.starts_with("HTTP/1.1 200"));
        let (rest, elapsed) = closed_after(&mut stream).await;
        assert_eq!(rest, "");
        assert!(elapsed < SHORT.idle, "{elapsed:?}");
        assert_close_to(elapsed, SHORT.headers);
    }

    #[tokio::test]
    async fn a_slow_download_is_not_cut_off_as_idle() {
        let mut big = person("1", "", "Doe");
        big.firstname = "x".repeat(16 << 20);
        let server = start_with(Store::with(vec![big]), Duration::from_secs(10), SHORT).await;
        let mut stream = TcpStream::connect(server.addr).await.unwrap();
        stream.write_all(GET).await.unwrap();
        // Longer than the idle limit, with most of the response unread.
        tokio::time::sleep(SHORT.idle + SHORT.headers).await;
        let response = read_response(&mut stream).await;
        assert!(response.starts_with("HTTP/1.1 200"));
        assert!(response.len() > 16 << 20);
    }

    #[tokio::test]
    async fn requests_in_flight_finish_on_shutdown() {
        let timeouts = Timeouts {
            body: Duration::from_secs(5),
            ..SHORT
        };
        let server = start(timeouts).await;
        let mut stream = TcpStream::connect(server.addr).await.unwrap();
        let body = br#"{"id":"8"}"#;
        let head = format!(
            "POST /people HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer t\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        stream.write_all(&body[..4]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        server.stop.send(()).unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!server.server.is_finished());
        stream.write_all(&body[4..]).await.unwrap();
        assert!(read_response(&mut stream).await.starts_with("HTTP/1.1 201"));
        server.server.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn shutdown_gives_up_on_requests_in_flight_after_the_grace() {
        let timeouts = Timeouts {
            body: Duration::from_secs(5),
            ..SHORT
        };
        let server = start_with(Store::default(), Duration::from_millis(300), timeouts).await;
        let mut stream = TcpStream::connect(server.addr).await.unwrap();
        stream
            .write_all(b"POST /people HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer t\r\nContent-Length: 50\r\n\r\n{")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        server.stop.send(()).unwrap();
        let result = tokio::time::timeout(Duration::from_secs(2), server.server)
            .await
            .expect("the shutdown ignored the grace");
        assert_eq!(result.unwrap().unwrap_err().kind(), io::ErrorKind::TimedOut);
    }
}
