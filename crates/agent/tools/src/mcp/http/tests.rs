//! Connections to a Streamable HTTP server played by a wiremock server.

use crate::mcp::{
    CallFailure, CallResult, McpConnection, McpContent, McpFailure, ProcessSlot,
    without_library_logs,
};
use http::{HeaderName, HeaderValue};
use miso_core::config::{ResolvedMcpServer, ResolvedTransport};
use miso_core::mcp_permissions::ServerName;
use miso_core::project::ClientEnv;
use serde_json::{Map, Value, json};
use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::Layer as _;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt as _;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const SECRET: &str = "s3cr3t-key-91c4";
const FOREVER: Duration = Duration::from_secs(60);

/// Answers like a small MCP server with sessions. A `tools/call` for `unauthorized`, `expired`,
/// `busy` and `slow` plays a server that stops accepting the client, forgets its session, answers
/// 503 and never answers. `streamed` answers as an event stream.
struct FakeMcp {
    /// The standalone GET stream answers `200` and ends at once instead of `405`.
    stream_ends: bool,
    /// The session DELETE hangs.
    slow_delete: bool,
    /// `initialize` answers with the version the client asked for.
    echoes_version: bool,
}

impl FakeMcp {
    fn new() -> Self {
        Self {
            stream_ends: false,
            slow_delete: false,
            echoes_version: false,
        }
    }
}

fn answer(id: &Value, result: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

impl Respond for FakeMcp {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        match request.method.as_str() {
            "GET" if self.stream_ends => ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_raw("", "text/event-stream"),
            "GET" => ResponseTemplate::new(405),
            "DELETE" if self.slow_delete => ResponseTemplate::new(200).set_delay(FOREVER),
            "DELETE" => ResponseTemplate::new(200),
            _ => post(self, request),
        }
    }
}

fn post(fake: &FakeMcp, request: &Request) -> ResponseTemplate {
    let body: Value = request.body_json().unwrap();
    let id = &body["id"];
    match body["method"].as_str().unwrap_or_default() {
        "initialize" => answer(
            id,
            json!({
                // The last version that has sessions, and so the standalone GET stream.
                "protocolVersion": if fake.echoes_version {
                    body["params"]["protocolVersion"].clone()
                } else {
                    json!("2025-06-18")
                },
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "fake", "version": "1"},
            }),
        )
        .insert_header("mcp-session-id", "session-1"),
        "tools/list" if request.headers.contains_key("x-list-status") => {
            let status = request.headers["x-list-status"].to_str().unwrap();
            let template = ResponseTemplate::new(status.parse::<u16>().unwrap());
            match status {
                "302" => template.insert_header("location", "http://127.0.0.1:1/"),
                _ => template,
            }
        }
        "tools/list" if request.headers.contains_key("x-list-challenge") => {
            ResponseTemplate::new(401).insert_header("www-authenticate", "Bearer")
        }
        "tools/list" => answer(
            id,
            json!({"tools": [{"name": "alpha", "inputSchema": {"type": "object"}}]}),
        ),
        "tools/call" => match body["params"]["name"].as_str().unwrap_or_default() {
            "unauthorized" => ResponseTemplate::new(401),
            "expired" => ResponseTemplate::new(404),
            "busy" => ResponseTemplate::new(503),
            "moved" => ResponseTemplate::new(302).insert_header("location", "http://127.0.0.1:1/"),
            "slow" => answer(id, json!({"content": []})).set_delay(FOREVER),
            "streamed" => {
                let result = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {"content": [{"type": "text", "text": "from a stream"}]},
                });
                ResponseTemplate::new(200)
                    .set_body_raw(format!("data: {result}\n\n"), "text/event-stream")
            }
            "reject" => ResponseTemplate::new(200).set_body_json(
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": "no"}}),
            ),
            _ => answer(id, json!({"content": [{"type": "text", "text": "hello"}]})),
        },
        _ => ResponseTemplate::new(202),
    }
}

async fn serving(responder: impl Respond + 'static) -> MockServer {
    let server = MockServer::builder().start().await;
    Mock::given(any())
        .respond_with(responder)
        .mount(&server)
        .await;
    server
}

fn definition(
    url: &str,
    headers: &[(&str, &str)],
    startup_ms: u64,
    tool_ms: u64,
) -> ResolvedMcpServer {
    let headers = headers
        .iter()
        .map(|(name, value)| {
            let mut value = HeaderValue::from_str(value).unwrap();
            value.set_sensitive(true);
            (HeaderName::from_bytes(name.as_bytes()).unwrap(), value)
        })
        .collect();
    let mut server = ResolvedMcpServer {
        name: ServerName::try_from("remote".to_owned()).unwrap(),
        transport: ResolvedTransport::Http {
            url: url.parse().unwrap(),
            headers,
        },
        tools: None,
        timeouts: Default::default(),
    };
    server.timeouts.startup = Duration::from_millis(startup_ms);
    server.timeouts.tool = Duration::from_millis(tool_ms);
    server
}

async fn connect_to(server: &ResolvedMcpServer) -> Result<McpConnection, McpFailure> {
    McpConnection::connect(
        server,
        &ProcessSlot::default(),
        &std::env::temp_dir(),
        &ClientEnv::from_vars([("PATH", "/bin")]),
    )
    .await
}

async fn connect(url: &str, headers: &[(&str, &str)]) -> McpConnection {
    connect_to(&definition(url, headers, 20_000, 20_000))
        .await
        .unwrap()
}

async fn call(connection: &McpConnection, tool: &str) -> Result<CallResult, CallFailure> {
    connection
        .call(tool, Map::new(), &CancellationToken::new())
        .await
}

fn bodies(requests: &[Request]) -> Vec<String> {
    requests
        .iter()
        .map(|request| String::from_utf8_lossy(&request.body).into_owned())
        .collect()
}

/// Waits until a request satisfying `wanted` has arrived, then returns every request so far.
async fn requests_until(server: &MockServer, wanted: impl Fn(&Request) -> bool) -> Vec<Request> {
    for _ in 0..250 {
        let requests = server.received_requests().await.unwrap();
        if requests.iter().any(&wanted) {
            return requests;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the server never got the request");
}

#[tokio::test]
async fn it_lists_tools_and_calls_one() {
    let server = serving(FakeMcp::new()).await;
    let connection = connect(&format!("{}/mcp", server.uri()), &[]).await;

    assert_eq!(connection.tools().len(), 1);
    assert_eq!(connection.tools()[0].name, "alpha");
    let result = call(&connection, "alpha").await.unwrap();
    assert_eq!(result.content, [McpContent::Text("hello".into())]);
}

#[tokio::test]
async fn a_call_answered_as_an_event_stream_returns_its_result() {
    let server = serving(FakeMcp::new()).await;
    let connection = connect(&server.uri(), &[]).await;

    let result = call(&connection, "streamed").await.unwrap();

    assert_eq!(result.content, [McpContent::Text("from a stream".into())]);
}

#[tokio::test]
async fn a_server_that_echoes_the_requested_version_keeps_its_session() {
    let server = serving(FakeMcp {
        echoes_version: true,
        ..FakeMcp::new()
    })
    .await;
    let connection = connect(&server.uri(), &[]).await;
    call(&connection, "alpha").await.unwrap();

    let requests = server.received_requests().await.unwrap();

    let posts: Vec<_> = requests
        .iter()
        .filter(|request| request.method.as_str() == "POST")
        .collect();
    assert!(posts.len() >= 4, "{} POSTs", posts.len());
    for request in &posts[1..] {
        let session = request.headers.get("mcp-session-id");
        assert_eq!(
            session.map(|value| value.to_str().unwrap()),
            Some("session-1"),
            "{}",
            String::from_utf8_lossy(&request.body)
        );
    }
}

#[tokio::test]
async fn the_headers_go_with_every_request_including_the_session_delete() {
    let server = serving(FakeMcp::new()).await;
    let connection = connect(&format!("{}/mcp", server.uri()), &[("x-api-key", SECRET)]).await;
    call(&connection, "alpha").await.unwrap();
    drop(connection);

    let requests = requests_until(&server, |request| request.method.as_str() == "DELETE").await;

    let methods: Vec<_> = requests.iter().map(|r| r.method.as_str()).collect();
    for wanted in ["POST", "GET", "DELETE"] {
        assert!(
            methods.contains(&wanted),
            "{wanted} missing from {methods:?}"
        );
    }
    assert!(methods.iter().filter(|m| **m == "POST").count() >= 4);
    for request in &requests {
        let sent = request
            .headers
            .get("x-api-key")
            .map(|v| v.to_str().unwrap());
        assert_eq!(sent, Some(SECRET), "{} {}", request.method, request.url);
    }
}

#[tokio::test]
async fn a_redirect_is_refused_and_the_headers_never_reach_its_target() {
    let target = serving(FakeMcp::new()).await;
    let origin = serving(
        ResponseTemplate::new(307).insert_header("location", format!("{}/mcp", target.uri())),
    )
    .await;

    let failure = connect_to(&definition(
        &format!("{}/mcp", origin.uri()),
        &[("x-api-key", SECRET)],
        20_000,
        20_000,
    ))
    .await
    .unwrap_err();

    assert_eq!(failure, McpFailure::Redirected);
    assert_eq!(origin.received_requests().await.unwrap().len(), 1);
    assert!(target.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_401_needs_credentials_with_or_without_a_challenge() {
    let with =
        serving(ResponseTemplate::new(401).insert_header("www-authenticate", "Bearer")).await;
    let without = serving(ResponseTemplate::new(401)).await;

    for server in [with, without] {
        let failure = connect_to(&definition(&server.uri(), &[], 20_000, 20_000))
            .await
            .unwrap_err();

        assert_eq!(failure, McpFailure::NeedsCredentials);
        assert_eq!(
            failure.to_string(),
            "needs credentials; set `headers` (OAuth is not supported)"
        );
    }
}

#[tokio::test]
async fn another_status_is_named_by_its_number() {
    for status in [403, 404, 500, 503] {
        let server = serving(ResponseTemplate::new(status)).await;

        let failure = connect_to(&definition(&server.uri(), &[], 20_000, 20_000))
            .await
            .unwrap_err();

        assert_eq!(failure, McpFailure::HttpStatus(status), "{status}");
        assert_eq!(
            failure.to_string(),
            format!("answered with HTTP status {status}")
        );
    }
}

#[tokio::test]
async fn a_header_that_mcp_reserves_fails_the_server_and_is_not_dropped() {
    let server = serving(FakeMcp::new()).await;

    let failure = connect_to(&definition(
        &server.uri(),
        &[("accept", "text/plain")],
        20_000,
        20_000,
    ))
    .await
    .unwrap_err();

    assert_eq!(failure, McpFailure::ReservedHeader);
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_host_that_refuses_connections_is_unreachable() {
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap()
    };

    let failure = connect_to(&definition(
        &format!("http://{closed}/mcp"),
        &[],
        20_000,
        20_000,
    ))
    .await
    .unwrap_err();

    assert_eq!(failure, McpFailure::Unreachable);
}

#[tokio::test]
async fn a_host_that_never_answers_ends_at_the_startup_timeout() {
    let server = serving(ResponseTemplate::new(200).set_delay(FOREVER)).await;
    let started = Instant::now();

    let failure = connect_to(&definition(&server.uri(), &[], 400, 20_000))
        .await
        .unwrap_err();

    assert_eq!(failure, McpFailure::StartupTimedOut);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn a_401_after_connecting_makes_the_call_unavailable() {
    let server = serving(FakeMcp::new()).await;
    let connection = connect(&server.uri(), &[]).await;

    let failure = call(&connection, "unauthorized").await.unwrap_err();

    assert_eq!(failure, CallFailure::Unavailable);
}

#[tokio::test]
async fn an_expired_session_fails_the_call_and_is_not_started_again() {
    let server = serving(FakeMcp::new()).await;
    let connection = connect(&server.uri(), &[]).await;

    let failure = call(&connection, "expired").await.unwrap_err();

    assert_eq!(failure, CallFailure::Unavailable);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let requests = server.received_requests().await.unwrap();
    let initializes = bodies(&requests)
        .iter()
        .filter(|body| body.contains(r#""method":"initialize""#))
        .count();
    assert_eq!(initializes, 1);
}

#[tokio::test]
async fn a_503_fails_only_the_call_that_met_it() {
    let server = serving(FakeMcp::new()).await;
    let connection = connect(&server.uri(), &[]).await;

    let failure = call(&connection, "busy").await.unwrap_err();
    let next = call(&connection, "alpha").await.unwrap();

    assert_eq!(failure, CallFailure::HttpStatus(503));
    assert_eq!(
        failure.to_string(),
        "the server answered with HTTP status 503"
    );
    assert_eq!(next.content, [McpContent::Text("hello".into())]);
}

#[tokio::test]
async fn a_redirect_fails_only_the_call_that_met_it() {
    let server = serving(FakeMcp::new()).await;
    let connection = connect(&server.uri(), &[]).await;

    let failure = call(&connection, "moved").await.unwrap_err();
    let next = call(&connection, "alpha").await.unwrap();

    assert_eq!(failure, CallFailure::Redirected);
    assert_eq!(
        failure.to_string(),
        "the server answered with a redirect, which is never followed"
    );
    assert_eq!(next.content, [McpContent::Text("hello".into())]);
}

#[tokio::test]
async fn a_dead_host_after_connecting_makes_the_call_unavailable() {
    let server = serving(FakeMcp::new()).await;
    let connection = connect(&server.uri(), &[]).await;
    drop(server);

    let failure = tokio::time::timeout(Duration::from_secs(10), call(&connection, "alpha"))
        .await
        .expect("the call must not hang")
        .unwrap_err();

    assert_eq!(failure, CallFailure::Unavailable);
}

#[tokio::test]
async fn a_json_rpc_error_is_rejected() {
    let server = serving(FakeMcp::new()).await;
    let connection = connect(&server.uri(), &[]).await;

    let failure = call(&connection, "reject").await.unwrap_err();

    assert_eq!(failure, CallFailure::Rejected("no".into()));
}

fn cancelled(request: &Request) -> bool {
    String::from_utf8_lossy(&request.body).contains("notifications/cancelled")
}

#[tokio::test]
async fn a_call_that_outlasts_the_tool_timeout_sends_the_cancel_notification() {
    let server = serving(FakeMcp::new()).await;
    let connection = connect_to(&definition(&server.uri(), &[], 20_000, 300))
        .await
        .unwrap();

    let failure = call(&connection, "slow").await.unwrap_err();

    assert_eq!(failure, CallFailure::TimedOut);
    requests_until(&server, cancelled).await;
}

#[tokio::test]
async fn a_cancelled_call_sends_the_cancel_notification() {
    let server = serving(FakeMcp::new()).await;
    let connection = connect(&server.uri(), &[]).await;
    let cancel = CancellationToken::new();
    let canceller = cancel.clone();
    let cancelling = async {
        requests_until(&server, |request| {
            String::from_utf8_lossy(&request.body).contains(r#""name":"slow""#)
        })
        .await;
        canceller.cancel();
    };

    let (failure, ()) = tokio::join!(connection.call("slow", Map::new(), &cancel), cancelling);

    assert_eq!(failure.unwrap_err(), CallFailure::Cancelled);
    requests_until(&server, cancelled).await;
}

#[tokio::test]
async fn an_ended_event_stream_is_not_reopened_again_and_again() {
    let server = serving(FakeMcp {
        stream_ends: true,
        ..FakeMcp::new()
    })
    .await;
    let _connection = connect(&server.uri(), &[]).await;

    tokio::time::sleep(Duration::from_millis(2_500)).await;

    let gets = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|request| request.method.as_str() == "GET")
        .count();
    assert_eq!(gets, 1);
}

#[tokio::test]
async fn dropping_the_connection_does_not_wait_for_the_session_delete() {
    let server = serving(FakeMcp {
        slow_delete: true,
        ..FakeMcp::new()
    })
    .await;
    let connection = connect(&server.uri(), &[]).await;
    let started = Instant::now();

    drop(connection);

    assert!(started.elapsed() < Duration::from_millis(200));
}

#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl LogBuffer {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

impl io::Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for LogBuffer {
    type Writer = LogBuffer;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Logs at the most verbose level through the filter `init_tracing` puts on its output layer.
/// `control` is written by a second layer with no filter, so it holds every event that reached the
/// subscriber, `rmcp`'s included, whatever the filter keeps out of `buffer`.
fn trace_logs(buffer: &LogBuffer, control: &LogBuffer) -> tracing::subscriber::DefaultGuard {
    let output = tracing_subscriber::fmt::layer()
        .with_writer(buffer.clone())
        .with_ansi(false)
        .with_filter(without_library_logs());
    let everything = tracing_subscriber::fmt::layer()
        .with_writer(control.clone())
        .with_ansi(false);
    let subscriber = tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::new("trace"))
        .with(output)
        .with(everything);
    tracing::subscriber::set_default(subscriber)
}

/// A secret in the query, in the path and in the user info, on a numeric and on a named host.
fn secret_urls(server: &MockServer) -> Vec<String> {
    let port = server.address().port();
    vec![
        format!("http://127.0.0.1:{port}/mcp?key={SECRET}"),
        format!("http://localhost:{port}/{SECRET}/mcp?key={SECRET}"),
        format!("http://user:{SECRET}@127.0.0.1:{port}/mcp"),
    ]
}

/// Connects to every URL, calls, closes, and returns what each failure says.
async fn exercise(urls: &[String]) -> Vec<String> {
    let mut seen = Vec::new();
    for url in urls {
        let server = definition(url, &[("x-api-key", SECRET)], 20_000, 20_000);
        match connect_to(&server).await {
            Ok(connection) => {
                seen.push(format!("{:?}", call(&connection, "alpha").await));
                seen.push(format!("{:?}", call(&connection, "unauthorized").await));
                drop(connection);
            }
            Err(failure) => seen.push(format!("{failure} {failure:?} {server:?}")),
        }
    }
    seen
}

#[tokio::test]
async fn a_key_in_the_url_is_in_no_reason_and_no_log_line() {
    let working = serving(FakeMcp::new()).await;
    let unauthorized = serving(ResponseTemplate::new(401)).await;
    let broken = serving(ResponseTemplate::new(500)).await;
    let redirecting = serving(
        ResponseTemplate::new(302).insert_header("location", format!("{}/mcp", working.uri())),
    )
    .await;
    let silent = serving(ResponseTemplate::new(200).set_delay(FOREVER)).await;
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let mut urls = secret_urls(&working);
    for server in [&unauthorized, &broken, &redirecting] {
        urls.extend(secret_urls(server));
    }
    urls.push(format!("http://127.0.0.1:{closed}/mcp?key={SECRET}"));
    urls.push(format!("{}/mcp?key={SECRET}", silent.uri()));

    // Without the filter the same run does write the key, so the check below can fail. A test
    // running in parallel can leave `tracing` with a stale answer about which events are wanted,
    // so the run is repeated until the key shows.
    let unfiltered = LogBuffer::default();
    for _ in 0..20 {
        let guard = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_writer(unfiltered.clone())
                .with_max_level(tracing::Level::TRACE)
                .with_ansi(false)
                .finish(),
        );
        exercise(&urls[urls.len() - 2..urls.len() - 1]).await;
        drop(guard);
        if unfiltered.text().contains(SECRET) {
            break;
        }
    }
    assert!(unfiltered.text().contains(SECRET), "{}", unfiltered.text());

    // The filtered half runs until the control layer of the same subscriber holds the key. Then
    // the events were emitted and reached it, so a buffer without the key is the filter's doing
    // and not a stale answer's.
    let buffer = LogBuffer::default();
    let control = LogBuffer::default();
    let _guard = trace_logs(&buffer, &control);
    let silent = definition(&urls[urls.len() - 1], &[], 300, 300);
    let mut seen = Vec::new();
    for _ in 0..20 {
        seen.extend(exercise(&urls[..urls.len() - 1]).await);
        let failure = connect_to(&silent).await.unwrap_err();
        seen.push(format!("{failure} {failure:?} {silent:?}"));
        // Closing sends the session DELETE after the connection is gone.
        tokio::time::sleep(Duration::from_millis(500)).await;
        if control.text().contains(SECRET) {
            break;
        }
    }

    assert!(control.text().contains(SECRET), "the control saw no event");
    assert!(seen.len() > 10);
    for text in seen.iter().chain([&buffer.text()]) {
        assert!(!text.contains(SECRET), "{text}");
    }
}

#[tokio::test]
async fn a_failure_while_listing_tools_reads_like_one_in_the_handshake() {
    let server = serving(FakeMcp::new()).await;
    let cases = [
        (("x-list-status", "401"), McpFailure::NeedsCredentials),
        (("x-list-challenge", "1"), McpFailure::NeedsCredentials),
        (("x-list-status", "302"), McpFailure::Redirected),
        (("x-list-status", "500"), McpFailure::HttpStatus(500)),
    ];
    for (header, expected) in cases {
        let failure = connect_to(&definition(&server.uri(), &[header], 20_000, 20_000))
            .await
            .unwrap_err();

        assert_eq!(failure, expected, "{header:?}");
    }
}
