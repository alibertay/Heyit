//! Local HTTP service with versioned endpoints.
//!
//! Two explicit modes are supported:
//! - loopback single-user (default, optional `QRT_SERVER_TOKEN` defence in depth);
//! - multi-user TLS with a versioned bearer-token auth config, per-tenant
//!   ownership, quotas and replay protection.
//!
//! Non-loopback binding fails closed unless TLS, auth configuration and an
//! explicit `--allow-remote` opt-in are all present. No custom cryptography is
//! used: TLS is Rustls, token digests are SHA-256 and comparison is constant
//! time. Request bodies, authorization headers and token values are never
//! logged.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};
use subtle::ConstantTimeEq;

use qrt_core::{Circuit, ErrorKind, Limits, Result, RuntimeError};
use qrt_engine::providers::{self as provider_api, ProviderRunOptions};
use qrt_engine::request::{
    AllocationPolicy, BackendSelection, DesiredResult, ExecutionModePolicy, ExecutionPolicy,
    ExecutionRequest, ExecutionScope, GraphOptions, ObjectiveWeights, PlanObjective,
    POLICY_SCHEMA_VERSION,
};
use qrt_engine::{JobService, QrtRuntime};

use crate::auth::{token_digest_bytes, AuthManager, Ownership, Principal, Quota, Role};
use crate::{features, CommandOutput};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderBody {
    provider: String,
    qasm: String,
    #[serde(default)]
    fixture: Option<String>,
    #[serde(default)]
    config: Option<String>,
    #[serde(default)]
    shots: Option<u64>,
    #[serde(default)]
    seed: Option<u64>,
    #[serde(default)]
    max_cost_microusd: Option<u64>,
    #[serde(default)]
    allow_unknown_cost: Option<bool>,
}

const MAX_BODY_BYTES: usize = 1024 * 1024;
const MAX_HEADER_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone)]
pub struct ServerOptions {
    pub listen: String,
    pub allow_remote: bool,
    pub tls_cert: Option<PathBuf>,
    pub tls_key: Option<PathBuf>,
    pub auth_config: Option<PathBuf>,
    pub state_dir: Option<PathBuf>,
    pub max_connections: usize,
    pub io_timeout_seconds: u64,
    pub json_output: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AnalyzeBody {
    qasm: String,
    #[serde(default)]
    parameters: BTreeMap<String, f64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SubmitBody {
    qasm: String,
    #[serde(default)]
    shots: Option<u64>,
    #[serde(default)]
    seed: Option<u64>,
    #[serde(default)]
    backend: Option<String>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    max_shots: Option<u64>,
    #[serde(default)]
    max_memory_bytes: Option<u64>,
    #[serde(default)]
    max_wall_seconds: Option<u64>,
    #[serde(default)]
    max_provider_cost_microusd: Option<u64>,
    #[serde(default)]
    parameters: BTreeMap<String, f64>,
    #[serde(default)]
    backend_options: BTreeMap<String, String>,
    #[serde(default)]
    allow_approximation: bool,
    #[serde(default)]
    allow_external_engines: bool,
    #[serde(default)]
    measure_all: bool,
    #[serde(default)]
    objective: Option<String>,
    #[serde(default)]
    allocation: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    cost_weight: Option<f64>,
    #[serde(default)]
    time_weight: Option<f64>,
    #[serde(default)]
    quality_weight: Option<f64>,
    #[serde(default)]
    max_abs_error: Option<f64>,
    #[serde(default)]
    min_quality_confidence: Option<f64>,
    #[serde(default)]
    split_shots: Vec<u64>,
    #[serde(default)]
    graph: Option<GraphOptions>,
}

struct Response {
    status: u16,
    body: Value,
}

impl Response {
    fn ok(data: Value) -> Self {
        Self {
            status: 200,
            body: json!({"ok": true, "schema": features::HTTP_ENVELOPE_SCHEMA, "data": data}),
        }
    }

    fn accepted(data: Value) -> Self {
        Self {
            status: 202,
            body: json!({"ok": true, "schema": features::HTTP_ENVELOPE_SCHEMA, "data": data}),
        }
    }

    fn error(status: u16, error: &RuntimeError) -> Self {
        let error_json = serde_json::to_value(error)
            .unwrap_or_else(|_| json!({"code": error.code, "message": error.message}));
        Self {
            status,
            body: json!({"ok": false, "schema": features::HTTP_ENVELOPE_SCHEMA, "error": error_json}),
        }
    }

    fn message(status: u16, message: &str) -> Self {
        let error = RuntimeError::invalid(message.to_string());
        Self::error(status, &error)
    }
}

struct App {
    service: Arc<JobService>,
    auth: Option<Arc<AuthManager>>,
    ownership: Option<Arc<Ownership>>,
    legacy_token_digest: Option<[u8; 32]>,
    tls: bool,
    max_connections: usize,
    io_timeout: Duration,
}

pub fn serve(service: JobService, options: ServerOptions) -> Result<CommandOutput> {
    let addr: SocketAddr = options
        .listen
        .parse()
        .map_err(|_| RuntimeError::invalid("listen address must be IP:PORT"))?;
    let tls_pair = match (&options.tls_cert, &options.tls_key) {
        (Some(cert), Some(key)) => Some((cert.clone(), key.clone())),
        (None, None) => None,
        _ => {
            return Err(RuntimeError::invalid(
                "--tls-cert and --tls-key must be supplied together",
            ))
        }
    };
    let auth = match &options.auth_config {
        Some(path) => Some(Arc::new(AuthManager::load(path)?)),
        None => None,
    };
    if auth.is_some() && tls_pair.is_none() {
        return Err(RuntimeError::security(
            "multi-user auth configuration requires TLS; use the loopback single-user mode or supply --tls-cert/--tls-key",
        ));
    }
    if !addr.ip().is_loopback() {
        if !options.allow_remote {
            return Err(RuntimeError::security(
                "non-loopback HTTP binding requires explicit --allow-remote plus TLS and auth configuration",
            ));
        }
        if tls_pair.is_none() || auth.is_none() {
            return Err(RuntimeError::security(
                "non-loopback HTTP binding is disabled without explicit TLS and multi-user auth configuration",
            ));
        }
    }
    if options.max_connections == 0 || options.max_connections > 4096 {
        return Err(RuntimeError::invalid("max-connections must be in 1..=4096"));
    }
    if options.io_timeout_seconds == 0 || options.io_timeout_seconds > 3600 {
        return Err(RuntimeError::invalid(
            "io-timeout-seconds must be in 1..=3600",
        ));
    }
    let ownership = if auth.is_some() {
        let state_dir = options
            .state_dir
            .clone()
            .unwrap_or_else(|| PathBuf::from(".qrt").join("server"));
        Some(Arc::new(Ownership::open(&state_dir)?))
    } else {
        None
    };
    let tls_config = match tls_pair {
        Some((cert, key)) => Some(load_tls_config(&cert, &key)?),
        None => None,
    };
    let legacy_token_digest = if auth.is_none() {
        std::env::var("QRT_SERVER_TOKEN")
            .ok()
            .filter(|token| !token.is_empty())
            .map(|token| token_digest_bytes(&token))
    } else {
        None
    };

    let listener = TcpListener::bind(addr)?;
    let scheme = if tls_config.is_some() {
        "https"
    } else {
        "http"
    };
    if options.json_output {
        println!(
            "{}",
            serde_json::to_string(&json!({
                "ok": true,
                "schema": features::CLI_ENVELOPE_SCHEMA,
                "data": {
                    "listening": format!("{scheme}://{addr}"),
                    "workers": service.config().workers,
                    "mode": if auth.is_some() { "multi-user-tls" } else { "loopback-single-user" }
                }
            }))?
        );
    } else {
        println!("QRT service listening on {scheme}://{addr}");
        if auth.is_some() {
            println!("mode: multi-user TLS with tenant quotas and replay protection");
        } else {
            println!("mode: loopback single-user (explicit bounded alternative)");
        }
        println!("endpoints: /healthz /v1/version /v1/features /v1/backends /v1/analyze /v1/plan /v1/split/run /v1/jobs /v1/providers");
    }
    let app = Arc::new(App {
        service: Arc::new(service),
        auth,
        ownership,
        legacy_token_digest,
        tls: tls_config.is_some(),
        max_connections: options.max_connections,
        io_timeout: Duration::from_secs(options.io_timeout_seconds),
    });
    let active = Arc::new(AtomicUsize::new(0));
    loop {
        let (stream, peer) = match listener.accept() {
            Ok(pair) => pair,
            Err(e) => {
                eprintln!("qrt: accept error: {e}");
                continue;
            }
        };
        if active.load(Ordering::Relaxed) >= app.max_connections {
            let mut stream = stream;
            let _ = write_response(&mut stream, &Response::message(429, "too many connections"));
            continue;
        }
        active.fetch_add(1, Ordering::Relaxed);
        let app = app.clone();
        let active = active.clone();
        let tls_config = tls_config.clone();
        std::thread::spawn(move || {
            let _guard = ActiveGuard(active);
            let _ = stream.set_read_timeout(Some(app.io_timeout));
            let _ = stream.set_write_timeout(Some(app.io_timeout));
            match tls_config {
                Some(config) => match rustls::ServerConnection::new(config) {
                    Ok(connection) => {
                        let mut tls_stream = rustls::StreamOwned::new(connection, stream);
                        let _ = handle_connection(&mut tls_stream, peer, &app);
                    }
                    Err(error) => {
                        eprintln!("qrt: TLS session setup failed: {error}");
                    }
                },
                None => {
                    let mut stream = stream;
                    let _ = handle_connection(&mut stream, peer, &app);
                }
            }
        });
    }
}

struct ActiveGuard(Arc<AtomicUsize>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn load_tls_config(cert: &Path, key: &Path) -> Result<Arc<rustls::ServerConfig>> {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
    let cert_bytes = std::fs::read(cert)?;
    let mut cert_reader = BufReader::new(cert_bytes.as_slice());
    let certs = rustls_pemfile::certs(&mut cert_reader)
        .map_err(|e| RuntimeError::invalid(format!("invalid TLS certificate PEM: {e}")))?;
    if certs.is_empty() {
        return Err(RuntimeError::invalid(
            "TLS certificate file contains no certificate",
        ));
    }
    let chain: Vec<rustls::pki_types::CertificateDer<'static>> = certs
        .into_iter()
        .map(rustls::pki_types::CertificateDer::from)
        .collect();
    let key_bytes = std::fs::read(key)?;
    let mut key_reader = BufReader::new(key_bytes.as_slice());
    let mut private_key: Option<rustls::pki_types::PrivateKeyDer<'static>> = None;
    loop {
        match rustls_pemfile::read_one(&mut key_reader)
            .map_err(|e| RuntimeError::invalid(format!("invalid TLS private key PEM: {e}")))?
        {
            Some(rustls_pemfile::Item::PKCS8Key(key)) => {
                private_key = Some(rustls::pki_types::PrivateKeyDer::Pkcs8(
                    rustls::pki_types::PrivatePkcs8KeyDer::from(key),
                ));
                break;
            }
            Some(rustls_pemfile::Item::RSAKey(key)) => {
                private_key = Some(rustls::pki_types::PrivateKeyDer::Pkcs1(
                    rustls::pki_types::PrivatePkcs1KeyDer::from(key),
                ));
                break;
            }
            Some(rustls_pemfile::Item::ECKey(key)) => {
                private_key = Some(rustls::pki_types::PrivateKeyDer::Sec1(
                    rustls::pki_types::PrivateSec1KeyDer::from(key),
                ));
                break;
            }
            Some(_) => continue,
            None => break,
        }
    }
    let private_key = private_key
        .ok_or_else(|| RuntimeError::invalid("TLS key file contains no supported private key"))?;
    let mut config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(chain, private_key)
        .map_err(|e| RuntimeError::invalid(format!("TLS certificate/key setup failed: {e}")))?;
    config.send_tls13_tickets = 0;
    Ok(Arc::new(config))
}

fn handle_connection<S: Read + Write>(stream: &mut S, peer: SocketAddr, app: &App) -> Result<()> {
    let response = {
        let mut reader = BufReader::new(&mut *stream);
        match read_request(&mut reader) {
            Ok((method, path, headers, body)) => route(app, &method, &path, &headers, &body),
            Err(e) => Response::error(http_status(e.kind), &e),
        }
    };
    if app.auth.is_some() {
        log_request(&response, peer, app.tls);
    }
    write_response(stream, &response)
}

fn log_request(response: &Response, _peer: SocketAddr, tls: bool) {
    let event = json!({
        "event": "http_request",
        "transport": if tls { "tls" } else { "plaintext-loopback" },
        "status": response.status,
        "ok": response.body.get("ok").and_then(Value::as_bool).unwrap_or(false),
        "error_code": response.body.get("error").and_then(|e| e.get("code")).and_then(Value::as_str),
    });
    println!("{}", event);
}

type HttpRequest = (String, String, BTreeMap<String, String>, Vec<u8>);

fn read_request<R: Read>(reader: &mut BufReader<R>) -> Result<HttpRequest> {
    let mut request_line = String::new();
    reader
        .read_line(&mut request_line)
        .map_err(|e| RuntimeError::invalid(format!("malformed HTTP request: {e}")))?;
    if request_line.len() > 4096 {
        return Err(RuntimeError::invalid("request line too long"));
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    let path = parts.next().unwrap_or("").to_string();
    let version = parts.next().unwrap_or("");
    if method.is_empty() || path.is_empty() || !version.starts_with("HTTP/1.") {
        return Err(RuntimeError::invalid("invalid HTTP request line"));
    }
    if !method
        .chars()
        .all(|c| c.is_ascii_uppercase() || c == '-' || c == '_')
    {
        return Err(RuntimeError::invalid("invalid HTTP method"));
    }
    let mut headers = BTreeMap::new();
    let mut header_bytes = 0usize;
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .map_err(|e| RuntimeError::invalid(format!("malformed HTTP headers: {e}")))?;
        if read == 0 {
            return Err(RuntimeError::invalid("unexpected end of headers"));
        }
        header_bytes += read;
        if header_bytes > MAX_HEADER_BYTES {
            return Err(RuntimeError::invalid("HTTP headers too large"));
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            return Err(RuntimeError::invalid("folded HTTP headers are rejected"));
        }
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            if name.is_empty()
                || !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            {
                return Err(RuntimeError::invalid("invalid HTTP header name"));
            }
            if headers
                .insert(name.clone(), value.trim().to_string())
                .is_some()
            {
                return Err(RuntimeError::invalid(format!(
                    "duplicate HTTP header '{name}' is rejected"
                )));
            }
        } else {
            return Err(RuntimeError::invalid("malformed HTTP header line"));
        }
    }
    if headers.contains_key("transfer-encoding") {
        return Err(RuntimeError::invalid(
            "Transfer-Encoding is not supported; send Content-Length",
        ));
    }
    let content_length = match headers.get("content-length") {
        Some(value) => value
            .parse::<usize>()
            .map_err(|_| RuntimeError::invalid("invalid Content-Length"))?,
        None => 0,
    };
    if content_length > MAX_BODY_BYTES {
        return Err(RuntimeError::budget("HTTP body exceeds the 1 MiB limit"));
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader
            .read_exact(&mut body)
            .map_err(|e| RuntimeError::invalid(format!("truncated HTTP body: {e}")))?;
    }
    Ok((method, path, headers, body))
}

fn write_response<W: Write>(stream: &mut W, response: &Response) -> Result<()> {
    let body = serde_json::to_vec(&response.body)?;
    let status_text = match response.status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Error",
    };
    let header = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        response.status,
        status_text,
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(&body)?;
    stream.flush()?;
    Ok(())
}

fn http_status(kind: ErrorKind) -> u16 {
    match kind {
        ErrorKind::InvalidInput => 400,
        ErrorKind::Unsupported => 422,
        ErrorKind::Budget => 413,
        ErrorKind::Security => 403,
        ErrorKind::BackendUnavailable => 503,
        ErrorKind::Storage | ErrorKind::Io => 500,
        ErrorKind::Timeout => 504,
        ErrorKind::Cancelled => 409,
        ErrorKind::UnknownSubmission => 502,
        ErrorKind::Internal => 500,
    }
}

fn error_status(error: &RuntimeError) -> u16 {
    if error.details.contains_key("replay") {
        return 409;
    }
    if error.details.contains_key("quota") {
        return 429;
    }
    match error.kind {
        ErrorKind::Security
            if error.message.contains("token") || error.message.contains("Authorization") =>
        {
            401
        }
        ErrorKind::Security => 403,
        ErrorKind::Budget => 429,
        _ => http_status(error.kind),
    }
}

struct Authenticated {
    principal: Option<Principal>,
}

fn authenticate(
    app: &App,
    headers: &BTreeMap<String, String>,
    now_unix: u64,
) -> Result<Authenticated> {
    if let Some(auth) = &app.auth {
        let principal =
            auth.authenticate(headers.get("authorization").map(String::as_str), now_unix)?;
        auth.verify_replay(
            &principal,
            headers.get("x-qrt-timestamp").map(String::as_str),
            headers.get("x-qrt-nonce").map(String::as_str),
            now_unix,
        )?;
        return Ok(Authenticated {
            principal: Some(principal),
        });
    }
    if let Some(expected) = &app.legacy_token_digest {
        let raw = headers
            .get("authorization")
            .ok_or_else(|| RuntimeError::security("missing or invalid bearer token"))?;
        let token = raw
            .strip_prefix("Bearer ")
            .ok_or_else(|| RuntimeError::security("missing or invalid bearer token"))?;
        let digest = token_digest_bytes(token);
        let equal: bool = expected.ct_eq(&digest).into();
        if !equal {
            return Err(RuntimeError::security("missing or invalid bearer token"));
        }
    }
    Ok(Authenticated { principal: None })
}

fn role_allows(principal: &Principal, path: &str) -> bool {
    match (&principal.role, path.starts_with("/v1/worker/")) {
        (Role::User, true) => false,
        (Role::Worker, false) => path == "/healthz" || path == "/v1/version",
        _ => true,
    }
}

fn route(
    app: &App,
    method: &str,
    raw_path: &str,
    headers: &BTreeMap<String, String>,
    body: &[u8],
) -> Response {
    let path = raw_path.split('?').next().unwrap_or(raw_path);
    let now_unix = qrt_engine::now_unix();
    let authenticated = match authenticate(app, headers, now_unix) {
        Ok(value) => value,
        Err(error) => return Response::error(error_status(&error), &error),
    };
    if let Some(principal) = &authenticated.principal {
        if !role_allows(principal, path) {
            return Response::message(403, "role is not allowed to access this endpoint");
        }
        let body_limit = principal.quota.max_body_bytes.min(MAX_BODY_BYTES as u64);
        if body.len() as u64 > body_limit {
            return Response::message(413, "request body exceeds the tenant body limit");
        }
    }
    match (method, path) {
        ("GET", "/healthz") => Response::ok(json!({
            "status": "ok",
            "mode": if app.auth.is_some() { "multi-user-tls" } else { "loopback-single-user" },
            "tls": app.tls
        })),
        ("GET", "/v1/version") => Response::ok(features::version_report()),
        ("GET", "/v1/features") => Response::ok(features::feature_report(app.service.runtime())),
        ("GET", "/v1/backends") => {
            let backends = app.service.runtime().backends();
            Response::ok(json!({
                "backends": backends,
                "optional": qrt_engine::discover_optional()
            }))
        }
        ("POST", "/v1/analyze") => match parse_body::<AnalyzeBody>(body) {
            Ok(request) => match analyze(app.service.runtime(), &request) {
                Ok(value) => Response::ok(value),
                Err(e) => Response::error(http_status(e.kind), &e),
            },
            Err(e) => Response::error(400, &e),
        },
        ("POST", "/v1/plan") => match parse_body::<SubmitBody>(body) {
            Ok(request) => match plan(
                app.service.runtime(),
                &request,
                authenticated.principal.as_ref(),
            ) {
                Ok(value) => Response::ok(value),
                Err(e) => Response::error(error_status(&e), &e),
            },
            Err(e) => Response::error(400, &e),
        },
        ("GET", "/v1/worker/status") => {
            if !matches!(
                authenticated.principal.as_ref().map(|p| p.role),
                Some(Role::Worker) | Some(Role::Admin)
            ) {
                return Response::message(403, "worker credentials are required");
            }
            match app.service.queue_depth() {
                Ok(depth) => Response::ok(json!({
                    "status": "ok",
                    "role": "worker",
                    "queue_depth": depth,
                    "workers": app.service.config().workers,
                })),
                Err(e) => Response::error(500, &e),
            }
        }
        ("GET", "/v1/providers") => match provider_api::provider_statuses(None) {
            Ok(statuses) => Response::ok(json!({"providers": statuses})),
            Err(e) => Response::error(http_status(e.kind), &e),
        },
        ("POST", "/v1/providers/plan") => match parse_body::<ProviderBody>(body) {
            Ok(request) => match provider_work(&request, false) {
                Ok(value) => Response::ok(value),
                Err(e) => Response::error(http_status(e.kind), &e),
            },
            Err(e) => Response::error(400, &e),
        },
        ("POST", "/v1/providers/run-offline") => match parse_body::<ProviderBody>(body) {
            Ok(request) => match provider_work(&request, true) {
                Ok(value) => Response::ok(value),
                Err(e) => Response::error(http_status(e.kind), &e),
            },
            Err(e) => Response::error(400, &e),
        },
        ("POST", "/v1/split/run") => match parse_body::<SubmitBody>(body) {
            Ok(request) => match split_run(
                app.service.runtime(),
                &request,
                authenticated.principal.as_ref(),
            ) {
                Ok(value) => Response::ok(value),
                Err(e) => Response::error(error_status(&e), &e),
            },
            Err(e) => Response::error(400, &e),
        },
        ("POST", "/v1/jobs") => match parse_body::<SubmitBody>(body) {
            Ok(request) => {
                match submit(app, &request, authenticated.principal.as_ref(), now_unix) {
                    Ok(id) => Response::accepted(json!({"job_id": id})),
                    Err(e) => Response::error(error_status(&e), &e),
                }
            }
            Err(e) => Response::error(400, &e),
        },
        ("GET", "/v1/jobs") => match list_jobs(app, authenticated.principal.as_ref()) {
            Ok(jobs) => Response::ok(json!(jobs)),
            Err(e) => Response::error(500, &e),
        },
        _ => {
            if let Some(rest) = path.strip_prefix("/v1/providers/jobs/") {
                let segments: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
                if segments.len() != 2 {
                    return Response::message(404, "unknown endpoint");
                }
                let id = segments[0];
                if qrt_core::JobId::parse(id).is_err() {
                    return Response::message(400, "invalid job id");
                }
                match ensure_owner(app, id, authenticated.principal.as_ref()) {
                    Ok(true) => {}
                    Ok(false) => return Response::message(404, "job not found"),
                    Err(e) => return Response::error(error_status(&e), &e),
                }
                return match (method, segments[1]) {
                    ("POST" | "GET", "reconcile") | ("GET", "poll") => {
                        match app.service.runtime().reconcile_job(id) {
                            Ok(report) => Response::ok(json!(report)),
                            Err(e) => Response::error(http_status(e.kind), &e),
                        }
                    }
                    ("GET", "result") => match app.service.runtime().reconcile_job(id) {
                        Ok(report) => match app.service.get(id) {
                            Ok(record) => Response::ok(json!({"reconcile": report, "job": record})),
                            Err(e) => Response::error(404, &e),
                        },
                        Err(e) => Response::error(http_status(e.kind), &e),
                    },
                    ("POST", "cancel") => match app.service.runtime().cancel_provider_job(id) {
                        Ok(report) => Response::ok(json!(report)),
                        Err(e) => Response::error(http_status(e.kind), &e),
                    },
                    ("GET" | "POST", _) => Response::message(404, "unknown endpoint"),
                    _ => Response::message(405, "method not allowed"),
                };
            }
            if method == "GET" {
                if let Some(id) = path.strip_prefix("/v1/providers/") {
                    if let Some(provider_id) = id.strip_suffix("/discover") {
                        if provider_id.is_empty() || provider_id.contains('/') {
                            return Response::message(404, "unknown endpoint");
                        }
                        return match provider_api::discover_provider(provider_id, None, None) {
                            Ok(snapshot) => Response::ok(json!(snapshot)),
                            Err(e) => Response::error(http_status(e.kind), &e),
                        };
                    }
                    if id.contains('/') || id.is_empty() {
                        return Response::message(404, "unknown endpoint");
                    }
                    return match provider_api::provider_status(id, None) {
                        Ok(status) => Response::ok(json!(status)),
                        Err(e) => Response::error(http_status(e.kind), &e),
                    };
                }
            }
            if let Some(rest) = path.strip_prefix("/v1/jobs/") {
                let segments: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
                if segments.is_empty() {
                    return Response::message(404, "not found");
                }
                let id = segments[0];
                if qrt_core::JobId::parse(id).is_err() {
                    return Response::message(400, "invalid job id");
                }
                match ensure_owner(app, id, authenticated.principal.as_ref()) {
                    Ok(true) => {}
                    Ok(false) => return Response::message(404, "job not found"),
                    Err(e) => return Response::error(error_status(&e), &e),
                }
                match (method, segments.len()) {
                    ("GET", 1) => match app.service.get(id) {
                        Ok(record) => Response::ok(json!(record)),
                        Err(e) => Response::error(404, &e),
                    },
                    ("GET", 2) if segments[1] == "qea" => {
                        let tenant = authenticated
                            .principal
                            .as_ref()
                            .map(|principal| principal.tenant.as_str())
                            .unwrap_or("local");
                        match app.service.runtime().qea_job(id, tenant) {
                            Ok(qea) => Response::ok(json!(qea)),
                            Err(_) => match app.service.runtime().qea_graph(id) {
                                Ok(qea) => Response::ok(json!(qea)),
                                Err(e) => Response::error(http_status(e.kind), &e),
                            },
                        }
                    }
                    ("GET", 2) if segments[1] == "result" => match app.service.get(id) {
                        Ok(record) => match record.result {
                            Some(outcome) => Response::ok(json!(outcome)),
                            None => match app.service.runtime().graph_execution(id) {
                                Ok(Some(execution)) => Response::ok(json!(execution)),
                                Ok(None) => Response::accepted(json!({
                                    "job_id": id,
                                    "state": record.state,
                                    "message": "result not available"
                                })),
                                Err(e) => Response::error(http_status(e.kind), &e),
                            },
                        },
                        Err(e) => Response::error(404, &e),
                    },
                    ("POST", 2) if segments[1] == "cancel" => match app.service.cancel(id) {
                        Ok(state) => Response::ok(json!({"job_id": id, "state": state})),
                        Err(e) => Response::error(http_status(e.kind), &e),
                    },
                    ("GET", _) | ("POST", _) => Response::message(404, "unknown endpoint"),
                    _ => Response::message(405, "method not allowed"),
                }
            } else {
                Response::message(404, "unknown endpoint")
            }
        }
    }
}

fn ensure_owner(app: &App, job_id: &str, principal: Option<&Principal>) -> Result<bool> {
    if let (Some(ownership), Some(principal)) = (&app.ownership, principal) {
        if principal.role == Role::Admin {
            return Ok(true);
        }
        let owner = ownership.owner(job_id)?;
        if owner.as_deref() != Some(principal.tenant.as_str()) {
            // Do not disclose whether another tenant's job exists.
            return Ok(false);
        }
    }
    Ok(true)
}

fn list_jobs(app: &App, principal: Option<&Principal>) -> Result<Vec<qrt_engine::JobSummary>> {
    let all = app.service.list(1000)?;
    match (&app.ownership, principal) {
        (Some(ownership), Some(principal)) if principal.role != Role::Admin => {
            let owned: std::collections::BTreeSet<String> = ownership
                .tenant_jobs(&principal.tenant)?
                .into_iter()
                .collect();
            Ok(all
                .into_iter()
                .filter(|summary| owned.contains(&summary.id))
                .collect())
        }
        _ => Ok(all),
    }
}

fn active_jobs(app: &App, tenant: &str) -> Result<u64> {
    let ownership = app
        .ownership
        .as_ref()
        .ok_or_else(|| RuntimeError::internal("ownership map is not configured"))?;
    let mut active = 0u64;
    for id in ownership.tenant_jobs(tenant)? {
        if let Ok(record) = app.service.get(&id) {
            if !record.state.is_terminal() {
                active += 1;
            }
        }
    }
    Ok(active)
}

fn quota_for(principal: Option<&Principal>) -> Option<Quota> {
    principal.map(|principal| principal.quota.clone())
}

fn parse_body<T: for<'de> Deserialize<'de>>(body: &[u8]) -> Result<T> {
    if body.is_empty() {
        return Err(RuntimeError::invalid("request body is required"));
    }
    Ok(serde_json::from_slice(body)?)
}

fn analyze(runtime: &QrtRuntime, request: &AnalyzeBody) -> Result<Value> {
    let limits = Limits::default();
    if request.qasm.len() > limits.max_source_bytes {
        return Err(RuntimeError::budget(
            "QASM source exceeds the source size limit",
        ));
    }
    let mut circuit = qrt_core::qasm::parse_qasm_with_limits(&request.qasm, &limits)?;
    if !request.parameters.is_empty() {
        circuit = circuit.bind(&request.parameters)?;
    }
    let analysis = runtime.analyze(&circuit)?;
    Ok(json!({
        "input_hash": qrt_core::hash_circuit(&circuit),
        "analysis": analysis
    }))
}

fn build_request(body: &SubmitBody, quota: Option<&Quota>) -> Result<(Circuit, ExecutionRequest)> {
    let limits = Limits::default();
    if body.qasm.len() > limits.max_source_bytes {
        return Err(RuntimeError::budget(
            "QASM source exceeds the source size limit",
        ));
    }
    let mut circuit = qrt_core::qasm::parse_qasm_with_limits(&body.qasm, &limits)?;
    if body.measure_all {
        circuit.measure_all()?;
    }
    let mode = match body.mode.as_deref().unwrap_or("simulation") {
        "simulation" => ExecutionModePolicy::Simulation,
        "hardware" => ExecutionModePolicy::Hardware,
        "either" => ExecutionModePolicy::Either,
        other => return Err(RuntimeError::invalid(format!("unknown mode '{other}'"))),
    };
    let backend = match body.backend.as_deref().unwrap_or("auto") {
        "auto" => BackendSelection::Auto,
        id => BackendSelection::Id { id: id.to_string() },
    };
    let shots = body.shots.unwrap_or(1024);
    let max_shots = match (body.max_shots, quota) {
        (Some(requested), Some(quota)) => Some(requested.min(quota.max_shots)),
        (Some(requested), None) => Some(requested),
        (None, Some(quota)) => Some(quota.max_shots),
        (None, None) => None,
    };
    let max_memory_bytes = match (body.max_memory_bytes, quota) {
        (Some(requested), Some(quota)) => Some(requested.min(quota.max_memory_bytes)),
        (Some(requested), None) => Some(requested),
        (None, Some(quota)) => Some(quota.max_memory_bytes),
        (None, None) => None,
    };
    if let Some(quota) = quota {
        if shots > quota.max_shots {
            return Err(
                RuntimeError::budget("requested shots exceed the tenant quota")
                    .with_detail("quota", "max_shots"),
            );
        }
    }
    if let Some(requested) = body.max_memory_bytes {
        if let Some(quota) = quota {
            if requested > quota.max_memory_bytes {
                return Err(
                    RuntimeError::budget("requested memory exceeds the tenant quota")
                        .with_detail("quota", "max_memory_bytes"),
                );
            }
        }
    }
    let objective = match body.objective.as_deref() {
        Some(value) => PlanObjective::parse(value)?,
        None => PlanObjective::Balanced,
    };
    let allocation = match body.allocation.as_deref() {
        Some(value) => AllocationPolicy::parse(value)?,
        None => AllocationPolicy::Single,
    };
    let scope = match body.scope.as_deref() {
        Some(value) => ExecutionScope::parse(value)?,
        None => ExecutionScope::Any,
    };
    let custom_weights = match (body.cost_weight, body.time_weight, body.quality_weight) {
        (None, None, None) => None,
        (cost, time, quality) => Some(ObjectiveWeights::new(
            cost.unwrap_or(0.0),
            time.unwrap_or(0.0),
            quality.unwrap_or(0.0),
        )?),
    };
    let policy = ExecutionPolicy {
        schema_version: POLICY_SCHEMA_VERSION,
        mode,
        backend_allowlist: Vec::new(),
        max_wall_seconds: body.max_wall_seconds,
        max_memory_bytes,
        max_shots,
        max_provider_cost_microusd: Some(body.max_provider_cost_microusd.unwrap_or(0)),
        allow_approximation: body.allow_approximation,
        allow_external_engines: body.allow_external_engines,
        objective,
        custom_weights,
        allocation,
        scope,
        max_abs_error: body.max_abs_error,
        min_quality_confidence: body.min_quality_confidence,
    };
    policy.validate()?;
    let mut req = ExecutionRequest::new(DesiredResult::Counts { shots });
    req.policy = policy;
    req.seed = body.seed;
    req.backend = backend;
    req.bindings = body.parameters.clone();
    req.backend_options = body.backend_options.clone();
    if let Some(graph) = &body.graph {
        graph.validate()?;
        req.graph = graph.clone();
    }
    Ok((circuit, req))
}

fn plan(runtime: &QrtRuntime, body: &SubmitBody, principal: Option<&Principal>) -> Result<Value> {
    let quota = quota_for(principal);
    let (circuit, request) = build_request(body, quota.as_ref())?;
    if !matches!(request.policy.allocation, AllocationPolicy::Single) {
        if !body.split_shots.is_empty() {
            let plan = runtime.plan_split(&circuit, &request, &body.split_shots)?;
            return Ok(json!({
                "split_plan": plan,
                "plan_hash": plan.hash()?,
                "parent_id": plan.parent_id,
                "allocation": plan.identity.target.backend_id,
                "children": plan.children,
            }));
        }
        let graph = runtime.plan_graph(&circuit, &request)?;
        let graph_hash = graph.hash()?;
        return Ok(json!({
            "graph": graph,
            "graph_hash": graph_hash,
            "plan_hash": graph_hash,
            "allocation": graph.mode,
            "mode": graph.mode,
            "nodes": graph.nodes,
            "decision_trace": graph.decision_trace,
            "distinct_targets": graph.distinct_resource_keys(),
        }));
    }
    let prepared = runtime.prepare_job(&circuit, &request)?;
    Ok(json!({
        "plan": prepared.plan,
        "plan_hash": prepared.plan_hash,
        "compiled_hash": prepared.plan.compiled_hash,
        "explanation": prepared.plan.decision_reason,
        "decision_trace": prepared.plan.decision_trace,
        "frontier": prepared.plan.frontier,
        "baseline_backend": prepared.plan.baseline_backend,
        "baseline_reason": prepared.plan.baseline_reason,
        "objective": prepared.plan.objective,
        "allocation": prepared.plan.allocation,
        "scope": prepared.plan.scope,
        "manual_selection": prepared.plan.manual_selection
    }))
}

fn split_run(
    runtime: &QrtRuntime,
    body: &SubmitBody,
    principal: Option<&Principal>,
) -> Result<Value> {
    let quota = quota_for(principal);
    let (circuit, request) = build_request(body, quota.as_ref())?;
    if matches!(request.policy.allocation, AllocationPolicy::Single) {
        return Err(RuntimeError::invalid(
            "split execution requires allocation split or noise_aware_split",
        ));
    }
    if body.split_shots.is_empty() {
        return Err(RuntimeError::invalid(
            "split execution requires split_shots with the exact requested total",
        ));
    }
    let execution = runtime.run_split(&circuit, &request, &body.split_shots)?;
    let tenant = principal
        .map(|principal| principal.tenant.as_str())
        .unwrap_or("local");
    let qea_children = runtime.qea_split(&execution, tenant)?;
    let mut value = serde_json::to_value(&execution).map_err(RuntimeError::from)?;
    value["qea_children"] = serde_json::to_value(qea_children).map_err(RuntimeError::from)?;
    Ok(value)
}

fn submit(
    app: &App,
    body: &SubmitBody,
    principal: Option<&Principal>,
    now_unix: u64,
) -> Result<String> {
    let quota = quota_for(principal);
    if let (Some(auth), Some(principal)) = (&app.auth, principal) {
        auth.check_rate(principal, now_unix)?;
        if active_jobs(app, &principal.tenant)? >= principal.quota.max_concurrent_jobs {
            return Err(
                RuntimeError::budget("tenant concurrent job quota is exhausted")
                    .with_detail("quota", "max_concurrent_jobs"),
            );
        }
        if active_jobs(app, &principal.tenant)? >= principal.quota.max_queued_jobs {
            return Err(RuntimeError::budget("tenant queue quota is exhausted")
                .with_detail("quota", "max_queued_jobs"));
        }
    }
    let (circuit, mut request) = build_request(body, quota.as_ref())?;
    if let Some(principal) = principal {
        if let Some(claimed) = request.backend_options.get("provider_tenant") {
            if claimed != &principal.tenant {
                return Err(RuntimeError::security(
                    "request tenant does not match the authenticated principal",
                )
                .with_detail("provider_code", "TENANT_MISMATCH"));
            }
        }
        request
            .backend_options
            .insert("provider_tenant".to_string(), principal.tenant.clone());
    }
    let id = if matches!(request.policy.allocation, AllocationPolicy::Single) {
        app.service.submit(&circuit, &request)?
    } else {
        let (id, _execution) = app.service.runtime().submit_graph(&circuit, &request)?;
        id
    };
    if let (Some(auth), Some(principal), Some(ownership)) = (&app.auth, principal, &app.ownership) {
        if let Err(error) = ownership.record(&id.to_string(), &principal.tenant, now_unix) {
            let _ = app.service.cancel(&id.to_string());
            return Err(error);
        }
        auth.record_submission(&principal.tenant, now_unix)?;
    }
    Ok(id.to_string())
}

fn provider_work(body: &ProviderBody, offline: bool) -> Result<Value> {
    let limits = Limits::default();
    if body.qasm.len() > limits.max_source_bytes {
        return Err(RuntimeError::budget(
            "QASM source exceeds the source size limit",
        ));
    }
    let circuit = qrt_core::qasm::parse_qasm_with_limits(&body.qasm, &limits)?;
    let explicit_config = body.config.as_deref().map(std::path::Path::new);
    let config_path = provider_api::resolve_config_path(explicit_config)?.ok_or_else(|| {
        RuntimeError::backend_unavailable(
            "provider configuration is missing; create .qrt/providers.json or pass config",
        )
        .with_detail("provider_code", "NOT_CONFIGURED")
    })?;
    let options = ProviderRunOptions {
        fixture: body.fixture.as_ref().map(std::path::PathBuf::from),
        max_cost_microusd: Some(body.max_cost_microusd.unwrap_or(0)),
        allow_unknown_cost: body.allow_unknown_cost.unwrap_or(true),
        max_quote_age_seconds: None,
    };
    if offline {
        let run = provider_api::run_offline_provider(
            &config_path,
            &body.provider,
            &circuit,
            body.shots.unwrap_or(1024),
            body.seed.unwrap_or(0),
            &options,
        )?;
        Ok(json!({
            "provider": run.provider,
            "device": run.device,
            "device_kind": run.device_kind,
            "offline_result": run.data,
            "outcome": run.outcome
        }))
    } else {
        provider_api::plan_provider(
            &config_path,
            &body.provider,
            &circuit,
            body.shots.unwrap_or(1024),
            body.seed.unwrap_or(0),
            &options,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_parsing_rejects_unknown_fields() {
        let body = br#"{"qasm":"OPENQASM 3.0;","shots":10,"mystery":true}"#;
        assert!(parse_body::<SubmitBody>(body).is_err());
    }

    #[test]
    fn request_builder_validates_modes() {
        let body = SubmitBody {
            qasm: "OPENQASM 3.0;".to_string(),
            shots: Some(10),
            seed: None,
            backend: None,
            mode: Some("telepathy".to_string()),
            max_shots: None,
            max_memory_bytes: None,
            max_wall_seconds: None,
            max_provider_cost_microusd: None,
            parameters: BTreeMap::new(),
            backend_options: BTreeMap::new(),
            allow_approximation: false,
            allow_external_engines: false,
            measure_all: false,
            objective: None,
            allocation: None,
            scope: None,
            cost_weight: None,
            time_weight: None,
            quality_weight: None,
            max_abs_error: None,
            min_quality_confidence: None,
            split_shots: Vec::new(),
            graph: None,
        };
        assert!(build_request(&body, None).is_err());
    }

    #[test]
    fn tenant_quota_is_enforced_before_execution() {
        let body = SubmitBody {
            qasm: "OPENQASM 3.0;".to_string(),
            shots: Some(10),
            seed: None,
            backend: None,
            mode: None,
            max_shots: None,
            max_memory_bytes: Some(4),
            max_wall_seconds: None,
            max_provider_cost_microusd: None,
            parameters: BTreeMap::new(),
            backend_options: BTreeMap::new(),
            allow_approximation: false,
            allow_external_engines: false,
            measure_all: false,
            objective: None,
            allocation: None,
            scope: None,
            cost_weight: None,
            time_weight: None,
            quality_weight: None,
            max_abs_error: None,
            min_quality_confidence: None,
            split_shots: Vec::new(),
            graph: None,
        };
        let quota = Quota {
            max_memory_bytes: 2,
            ..Quota::default()
        };
        let error = build_request(&body, Some(&quota)).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Budget);
    }

    #[test]
    fn http_status_mapping_is_safe() {
        assert_eq!(http_status(ErrorKind::InvalidInput), 400);
        assert_eq!(http_status(ErrorKind::Cancelled), 409);
        assert_eq!(http_status(ErrorKind::UnknownSubmission), 502);
        assert_eq!(http_status(ErrorKind::Internal), 500);
    }
}
