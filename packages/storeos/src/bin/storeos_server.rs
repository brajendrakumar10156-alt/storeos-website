//! Self-Hosted Native VPS HTTP/1.1 Server (`Pillar B/C`: SQLite/WAL + `build_router`
//! + Background Outbox/Cron Ticker) using offline stdlib TCP sockets with zero extra crates.
#![forbid(unsafe_code)]

use axum::body::{to_bytes, Body};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use storeos_kernel::types::SecretString;
use storeos_orchestrator::crons::scheduler::{run_cron_tick, CronJob};
use storeos_orchestrator::gateway::GatewayConfig;
use storeos_orchestrator::state::AppState;
use tower_service::Service;

const MAX_HEADER_LINES: usize = 64;
const MAX_READ_BODY_BYTES: usize = 2 * 1024 * 1024;
const MAX_WRITE_BODY_BYTES: usize = 4 * 1024 * 1024;

fn current_epoch_ms() -> i64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_u128, |d| d.as_millis());
    i64::try_from(millis).unwrap_or(i64::MAX)
}

fn read_required_secret(env_key: &str, dev_fallback: &str) -> Result<SecretString, String> {
    if let Ok(val) = std::env::var(env_key) {
        let trimmed = val.trim();
        if trimmed.len() >= 16 {
            return Ok(SecretString::new(trimmed.to_string()));
        }
    }
    let dev_mode = std::env::var("STOREOS_DEV_MODE")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    if dev_mode {
        Ok(SecretString::new(dev_fallback.to_string()))
    } else {
        Err(format!(
            "Missing or short {env_key} (>= 16 chars required unless STOREOS_DEV_MODE=1)"
        ))
    }
}

fn parse_http1_request(stream: &mut TcpStream) -> Result<Option<Request<Body>>, String> {
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
    let mut request_line = String::new();
    let n = reader.read_line(&mut request_line).map_err(|e| e.to_string())?;
    if n == 0 {
        return Ok(None);
    }

    let trimmed = request_line.trim_end_matches(['\r', '\n']);
    let mut parts = trimmed.split_whitespace();
    let Some(method_str) = parts.next() else {
        return Err("Missing HTTP method".to_string());
    };
    let Some(target) = parts.next() else {
        return Err("Missing request target".to_string());
    };

    let method = Method::from_bytes(method_str.as_bytes()).map_err(|e| e.to_string())?;
    let mut builder = Request::builder().method(method).uri(target);
    let mut content_len: usize = 0;

    for _ in 0..MAX_HEADER_LINES {
        let mut line = String::new();
        let read_n = reader.read_line(&mut line).map_err(|e| e.to_string())?;
        if read_n == 0 {
            break;
        }
        let clean = line.trim_end_matches(['\r', '\n']);
        if clean.is_empty() {
            break;
        }
        if let Some((k, v)) = clean.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("content-length") {
                content_len = val
                    .parse::<usize>()
                    .map_err(|_| "Invalid Content-Length header".to_string())?;
                if content_len > MAX_READ_BODY_BYTES {
                    return Err("Payload exceeds transport ceiling".to_string());
                }
            }
            if let (Ok(hn), Ok(hv)) = (
                HeaderName::from_bytes(key.as_bytes()),
                HeaderValue::from_str(val),
            ) {
                builder = builder.header(hn, hv);
            }
        }
    }

    let mut body_buf = vec![0_u8; content_len];
    if content_len > 0 {
        reader
            .read_exact(&mut body_buf)
            .map_err(|e| format!("Failed reading request body: {e}"))?;
    }

    builder
        .body(Body::from(body_buf))
        .map(Some)
        .map_err(|e| e.to_string())
}

fn write_http1_response(
    stream: &mut TcpStream,
    status: StatusCode,
    headers: &HeaderMap,
    body_bytes: &[u8],
) -> Result<(), String> {
    let reason = status.canonical_reason().unwrap_or("OK");
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        status.as_u16(),
        reason,
        body_bytes.len()
    );
    for (name, val) in headers {
        let k = name.as_str();
        if k.eq_ignore_ascii_case("content-length") || k.eq_ignore_ascii_case("connection") {
            continue;
        }
        if let Ok(v) = val.to_str() {
            head.push_str(k);
            head.push_str(": ");
            head.push_str(v);
            head.push_str("\r\n");
        }
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).map_err(|e| e.to_string())?;
    stream.write_all(body_bytes).map_err(|e| e.to_string())?;
    stream.flush().map_err(|e| e.to_string())
}

fn handle_client(
    mut stream: TcpStream,
    router: &mut storeos_orchestrator::gateway::edge_guard::GatewayService<axum::Router>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let parsed = match parse_http1_request(&mut stream) {
        Ok(Some(req)) => req,
        Ok(None) => return,
        Err(_) => {
            let empty = HeaderMap::new();
            let _ = write_http1_response(
                &mut stream,
                StatusCode::BAD_REQUEST,
                &empty,
                br#"{"ok":false,"error":{"code":"BAD_HTTP_REQUEST","message":"Malformed HTTP/1.1 request"}}"#,
            );
            return;
        }
    };

    let (status, headers, body_bytes) = futures::executor::block_on(async {
        let resp = match router.call(parsed).await {
            Ok(r) => r,
            Err(never) => match never {},
        };
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = to_bytes(resp.into_body(), MAX_WRITE_BODY_BYTES)
            .await
            .unwrap_or_default();
        (status, headers, bytes)
    });

    let _ = write_http1_response(&mut stream, status, &headers, &body_bytes);
}

fn main() -> Result<(), String> {
    let bind_addr =
        std::env::var("STOREOS_BIND_ADDR").unwrap_or_else(|_| "127.0.0.1:8787".to_string());
    let store_db =
        std::env::var("STOREOS_STORE_DB").unwrap_or_else(|_| "./storeos_store.db".to_string());
    let billing_db =
        std::env::var("STOREOS_BILLING_DB").unwrap_or_else(|_| "./storeos_billing.db".to_string());
    let mail_db =
        std::env::var("STOREOS_MAIL_DB").unwrap_or_else(|_| "./storeos_mail.db".to_string());

    let jwt_secret = read_required_secret("STOREOS_JWT_SECRET", "storeos_dev_jwt_secret_32bytes!")?;
    let webhook_secret =
        read_required_secret("STOREOS_WEBHOOK_SECRET", "storeos_dev_webhook_secret_32b!")?;

    let state = futures::executor::block_on(AppState::with_sqlite_paths(
        &store_db,
        &billing_db,
        &mail_db,
        current_epoch_ms(),
        jwt_secret,
        webhook_secret,
    ))
    .map_err(|e| format!("Failed booting StoreOS AppState: {e}"))?;

    let stop_flag = Arc::new(AtomicBool::new(false));
    let cron_stop = Arc::clone(&stop_flag);
    let cron_state = state.clone();
    std::thread::spawn(move || {
        while !cron_stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_secs(120));
            if cron_stop.load(Ordering::Relaxed) {
                break;
            }
            let now = current_epoch_ms();
            cron_state.set_clock_ms(now);
            let _ = futures::executor::block_on(cron_state.try_run_local(move |env| {
                Box::pin(async move { run_cron_tick(&env, CronJob::Every2Mins, now).await })
            }));
        }
    });

    let mut router = storeos_orchestrator::build_router(state, GatewayConfig::default());
    let listener = TcpListener::bind(&bind_addr)
        .map_err(|e| format!("Failed binding {bind_addr}: {e}"))?;

    let status_line = format!("storeos-server listening on http://{bind_addr}\n");
    let _ = std::io::stdout().write_all(status_line.as_bytes());
    let _ = std::io::stdout().flush();

    for stream_res in listener.incoming() {
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }
        if let Ok(stream) = stream_res {
            handle_client(stream, &mut router);
        }
    }

    stop_flag.store(true, Ordering::Relaxed);
    Ok(())
}
