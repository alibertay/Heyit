//! Minimal local HTTP service with versioned endpoints, strict body limits,
//! loopback-only binding and no remote mode. This is a single-user local service,
//! not a multi-tenant production server; TLS/remote worker mode remains disabled.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};

use qrt_core::{Circuit, ErrorKind, Limits, Result, RuntimeError};
use qrt_engine::request::{
    BackendSelection, DesiredResult, ExecutionModePolicy, ExecutionPolicy, ExecutionRequest,
};
use qrt_engine::{JobService, QrtRuntime};

use crate::CommandOutput;

const MAX_BODY_BYTES: usize = 1024 * 1024;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_CONNECTIONS: usize = 32;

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
    measure_all: bool,
}

struct Response {
    status: u16,
    body: Value,
}

impl Response {
    fn ok(data: Value) -> Self {
        Self {
            status: 200,
            body: json!({"ok": true, "schema": "qrt-server/1", "data": data}),
        }
    }

    fn accepted(data: Value) -> Self {
        Self {
            status: 202,
            body: json!({"ok": true, "schema": "qrt-server/1", "data": data}),
        }
    }

    fn error(status: u16, error: &RuntimeError) -> Self {
        let error_json = serde_json::to_value(error)
            .unwrap_or_else(|_| json!({"code": error.code, "message": error.message}));
        Self {
            status,
            body: json!({"ok": false, "schema": "qrt-server/1", "error": error_json}),
        }
    }

    fn message(status: u16, message: &str) -> Self {
        let error = RuntimeError::invalid(message.to_string());
        Self::error(status, &error)
    }
}

pub fn serve(
    service: JobService,
    listen: &str,
    allow_remote: bool,
    json_output: bool,
) -> Result<CommandOutput> {
    let addr: SocketAddr = listen
        .parse()
        .map_err(|_| RuntimeError::invalid("listen address must be IP:PORT"))?;
    if allow_remote || !addr.ip().is_loopback() {
        return Err(RuntimeError::security(
            "non-loopback HTTP binding is disabled: remote mode requires TLS and authentication and is deferred",
        ));
    }
    if std::env::var_os("QRT_SERVER_TOKEN").is_some() {
        // A token can be configured for local defence in depth; the value is
        // never logged. Remote binding would still be refused above.
    }
    let listener = TcpListener::bind(addr)?;
    if json_output {
        println!(
            "{}",
            serde_json::to_string(&json!({
                "ok": true,
                "schema": "qrt-cli/1",
                "data": {"listening": format!("http://{addr}"), "workers": service.config().workers}
            }))?
        );
    } else {
        println!("QRT local service listening on http://{addr}");
        println!("endpoints: /healthz /v1/backends /v1/analyze /v1/plan /v1/jobs");
    }
    let service = Arc::new(service);
    let active = Arc::new(AtomicUsize::new(0));
    loop {
        let (stream, peer) = match listener.accept() {
            Ok(pair) => pair,
            Err(e) => {
                eprintln!("qrt: accept error: {e}");
                continue;
            }
        };
        if active.load(Ordering::Relaxed) >= MAX_CONNECTIONS {
            let mut stream = stream;
            let _ = write_response(&mut stream, &Response::message(429, "too many connections"));
            continue;
        }
        active.fetch_add(1, Ordering::Relaxed);
        let service = service.clone();
        let active = active.clone();
        std::thread::spawn(move || {
            let _guard = ActiveGuard(active);
            let _ = handle_connection(stream, peer, service);
        });
    }
}

struct ActiveGuard(Arc<AtomicUsize>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn handle_connection(
    mut stream: TcpStream,
    _peer: SocketAddr,
    service: Arc<JobService>,
) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    let response = match read_request(&mut stream) {
        Ok((method, path, headers, body)) => route(&service, &method, &path, &headers, &body),
        Err(e) => Response::error(http_status(e.kind), &e),
    };
    write_response(&mut stream, &response)
}

type HttpRequest = (String, String, BTreeMap<String, String>, Vec<u8>);

fn read_request(stream: &mut TcpStream) -> Result<HttpRequest> {
    let mut reader = BufReader::new(stream.try_clone()?);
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
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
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

fn write_response(stream: &mut TcpStream, response: &Response) -> Result<()> {
    let body = serde_json::to_vec(&response.body)?;
    let status_text = match response.status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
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

fn route(
    service: &JobService,
    method: &str,
    raw_path: &str,
    headers: &BTreeMap<String, String>,
    body: &[u8],
) -> Response {
    let path = raw_path.split('?').next().unwrap_or(raw_path);
    if let Some(expected) = std::env::var("QRT_SERVER_TOKEN")
        .ok()
        .filter(|t| !t.is_empty())
    {
        let authorized = headers
            .get("authorization")
            .map(|value| value == &format!("Bearer {expected}"))
            .unwrap_or(false);
        if !authorized {
            return Response::message(401, "missing or invalid bearer token");
        }
    }
    match (method, path) {
        ("GET", "/healthz") => Response::ok(json!({"status": "ok"})),
        ("GET", "/v1/backends") => {
            let backends = service.runtime().backends();
            Response::ok(json!({
                "backends": backends,
                "optional": qrt_engine::discover_optional()
            }))
        }
        ("POST", "/v1/analyze") => match parse_body::<AnalyzeBody>(body) {
            Ok(request) => match analyze(service.runtime(), &request) {
                Ok(value) => Response::ok(value),
                Err(e) => Response::error(http_status(e.kind), &e),
            },
            Err(e) => Response::error(400, &e),
        },
        ("POST", "/v1/plan") => match parse_body::<SubmitBody>(body) {
            Ok(request) => match plan(service.runtime(), &request) {
                Ok(value) => Response::ok(value),
                Err(e) => Response::error(http_status(e.kind), &e),
            },
            Err(e) => Response::error(400, &e),
        },
        ("POST", "/v1/jobs") => match parse_body::<SubmitBody>(body) {
            Ok(request) => match submit(service, &request) {
                Ok(id) => Response::accepted(json!({"job_id": id})),
                Err(e) => Response::error(http_status(e.kind), &e),
            },
            Err(e) => Response::error(400, &e),
        },
        ("GET", "/v1/jobs") => match service.list(100) {
            Ok(jobs) => Response::ok(json!(jobs)),
            Err(e) => Response::error(500, &e),
        },
        _ => {
            if let Some(rest) = path.strip_prefix("/v1/jobs/") {
                let segments: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
                if segments.is_empty() {
                    return Response::message(404, "not found");
                }
                let id = segments[0];
                if qrt_core::JobId::parse(id).is_err() {
                    return Response::message(400, "invalid job id");
                }
                match (method, segments.len()) {
                    ("GET", 1) => match service.get(id) {
                        Ok(record) => Response::ok(json!(record)),
                        Err(e) => Response::error(404, &e),
                    },
                    ("GET", 2) if segments[1] == "result" => match service.get(id) {
                        Ok(record) => match record.result {
                            Some(outcome) => Response::ok(json!(outcome)),
                            None => Response::accepted(json!({
                                "job_id": id,
                                "state": record.state,
                                "message": "result not available"
                            })),
                        },
                        Err(e) => Response::error(404, &e),
                    },
                    ("POST", 2) if segments[1] == "cancel" => match service.cancel(id) {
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

fn build_request(body: &SubmitBody) -> Result<(Circuit, ExecutionRequest)> {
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
    let policy = ExecutionPolicy {
        mode,
        backend_allowlist: Vec::new(),
        max_wall_seconds: body.max_wall_seconds,
        max_memory_bytes: body.max_memory_bytes,
        max_shots: body.max_shots,
        max_provider_cost_microusd: Some(body.max_provider_cost_microusd.unwrap_or(0)),
        allow_approximation: body.allow_approximation,
        objective: qrt_engine::request::PlanObjective::MinTime,
    };
    let mut req = ExecutionRequest::new(DesiredResult::Counts {
        shots: body.shots.unwrap_or(1024),
    });
    req.policy = policy;
    req.seed = body.seed;
    req.backend = backend;
    req.bindings = body.parameters.clone();
    req.backend_options = body.backend_options.clone();
    Ok((circuit, req))
}

fn plan(runtime: &QrtRuntime, body: &SubmitBody) -> Result<Value> {
    let (circuit, request) = build_request(body)?;
    let prepared = runtime.prepare_job(&circuit, &request)?;
    Ok(json!({
        "plan": prepared.plan,
        "plan_hash": prepared.plan_hash,
        "compiled_hash": prepared.plan.compiled_hash
    }))
}

fn submit(service: &JobService, body: &SubmitBody) -> Result<String> {
    let (circuit, request) = build_request(body)?;
    let id = service.submit(&circuit, &request)?;
    Ok(id.to_string())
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
            measure_all: false,
        };
        assert!(build_request(&body).is_err());
    }

    #[test]
    fn http_status_mapping_is_safe() {
        assert_eq!(http_status(ErrorKind::InvalidInput), 400);
        assert_eq!(http_status(ErrorKind::Cancelled), 409);
        assert_eq!(http_status(ErrorKind::UnknownSubmission), 502);
        assert_eq!(http_status(ErrorKind::Internal), 500);
    }
}
