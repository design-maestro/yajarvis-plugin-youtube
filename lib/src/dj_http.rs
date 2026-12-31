use serde_json::{Value, json};
use std::{future::Future, net::SocketAddr, pin::Pin, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};

pub const DEFAULT_DJ_PORT: u16 = 18471;
const MAX_REQUEST_BYTES: usize = 64 * 1024;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(10);

pub type DjHandler = Arc<
    dyn Fn(String, Value) -> Pin<Box<dyn Future<Output = (u16, Value)> + Send>> + Send + Sync,
>;

pub struct DjServer {
    pub port: u16,
    pub token: String,
    task: JoinHandle<()>,
}

impl DjServer {
    pub fn stop(self) {
        self.task.abort();
    }
}

pub fn constant_time_bearer_eq(auth_header: Option<&str>, expected_token: &str) -> bool {
    if expected_token.is_empty() {
        return false;
    }
    let Some(header) = auth_header else {
        return false;
    };
    let Some(provided) = header.strip_prefix("Bearer ").or_else(|| header.strip_prefix("bearer "))
    else {
        return false;
    };
    let a = ring::digest::digest(&ring::digest::SHA256, provided.trim().as_bytes());
    let b = ring::digest::digest(&ring::digest::SHA256, expected_token.as_bytes());
    let mut diff = 0u8;
    for (&x, &y) in a.as_ref().iter().zip(b.as_ref().iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

pub fn spawn_dj_server(port: u16, token: String, handler: DjHandler) -> DjServer {
    let token_clone = token.clone();
    let task = tokio::spawn(async move {
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let listener = match TcpListener::bind(addr).await {
            Ok(l) => {
                log::info!("YouTube DJ HTTP API запущен на http://{addr}");
                l
            }
            Err(err) => {
                log::warn!("YouTube DJ HTTP API: не удалось занять {addr}: {err}");
                return;
            }
        };
        serve_listener(listener, token_clone, handler).await;
    });
    DjServer { port, token, task }
}

pub(crate) async fn serve_listener(listener: TcpListener, token: String, handler: DjHandler) {
    loop {
        let Ok((stream, _peer)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        let token = token.clone();
        let handler = handler.clone();
        tokio::spawn(async move {
            let _ = handle_connection(stream, &token, handler).await;
        });
    }
}

async fn handle_connection(
    mut stream: TcpStream,
    token: &str,
    handler: DjHandler,
) -> std::io::Result<()> {
    let req = match tokio::time::timeout(IO_TIMEOUT, read_http_request(&mut stream)).await {
        Ok(Ok(req)) => req,
        Ok(Err((status, msg))) => {
            write_json_response(&mut stream, status, &json!({"ok": false, "error": msg})).await?;
            return Ok(());
        }
        Err(_) => {
            write_json_response(
                &mut stream,
                408,
                &json!({"ok": false, "error": "request timeout"}),
            )
            .await?;
            return Ok(());
        }
    };

    if !constant_time_bearer_eq(req.authorization.as_deref(), token) {
        write_json_response(
            &mut stream,
            401,
            &json!({"ok": false, "error": "unauthorized"}),
        )
        .await?;
        return Ok(());
    }

    if req.method != "POST" {
        write_json_response(
            &mut stream,
            405,
            &json!({"ok": false, "error": "method not allowed"}),
        )
        .await?;
        return Ok(());
    }

    let path = req.path.split('?').next().unwrap_or(&req.path);
    if !matches!(path, "/dj/play" | "/dj/tune" | "/dj/info") {
        write_json_response(
            &mut stream,
            404,
            &json!({"ok": false, "error": "not found"}),
        )
        .await?;
        return Ok(());
    }

    let body_json: Value = if req.body.trim().is_empty() {
        json!({})
    } else {
        match serde_json::from_str(&req.body) {
            Ok(v) => v,
            Err(_) => {
                write_json_response(
                    &mut stream,
                    400,
                    &json!({"ok": false, "error": "invalid json"}),
                )
                .await?;
                return Ok(());
            }
        }
    };

    let (status, reply) = handler(path.to_string(), body_json).await;
    write_json_response(&mut stream, status, &reply).await
}

struct ParsedRequest {
    method: String,
    path: String,
    authorization: Option<String>,
    body: String,
}

async fn read_http_request(stream: &mut TcpStream) -> Result<ParsedRequest, (u16, &'static str)> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    let header_end;
    loop {
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|_| (400, "read error"))?;
        if n == 0 {
            return Err((400, "empty request"));
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Err((431, "headers too large"));
        }
    }

    let header_str = std::str::from_utf8(&buf[..header_end]).map_err(|_| (400, "invalid utf-8"))?;
    let mut lines = header_str.split("\r\n");
    let request_line = lines.next().ok_or((400, "missing request line"))?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().ok_or((400, "missing method"))?.to_string();
    let path = parts.next().ok_or((400, "missing path"))?.to_string();

    let mut content_length = 0usize;
    let mut authorization = None;
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, val)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                content_length = val
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| (400, "invalid content-length"))?;
                if content_length > MAX_REQUEST_BYTES {
                    return Err((413, "payload too large"));
                }
            } else if name.eq_ignore_ascii_case("authorization") {
                authorization = Some(val.trim().to_string());
            }
        }
    }

    let mut body_bytes = buf[header_end..].to_vec();
    while body_bytes.len() < content_length {
        let remaining = content_length - body_bytes.len();
        let to_read = remaining.min(chunk.len());
        let n = stream
            .read(&mut chunk[..to_read])
            .await
            .map_err(|_| (400, "body read error"))?;
        if n == 0 {
            return Err((400, "incomplete body"));
        }
        body_bytes.extend_from_slice(&chunk[..n]);
    }
    body_bytes.truncate(content_length);
    let body = String::from_utf8(body_bytes).map_err(|_| (400, "invalid utf-8 body"))?;

    Ok(ParsedRequest {
        method,
        path,
        authorization,
        body,
    })
}

async fn write_json_response(
    stream: &mut TcpStream,
    status: u16,
    body: &Value,
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        _ => "Error",
    };
    let payload = serde_json::to_vec(body).unwrap_or_else(|_| b"{\"ok\":false}".to_vec());
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(&payload).await?;
    stream.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn send_raw(addr: SocketAddr, req: &str) -> (u16, Value) {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(req.as_bytes()).await.unwrap();
        s.flush().await.unwrap();
        let mut resp = Vec::new();
        s.read_to_end(&mut resp).await.unwrap();
        let text = String::from_utf8(resp).unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        let status: u16 = head
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        (status, serde_json::from_str(body).unwrap())
    }

    #[test]
    fn constant_time_auth_checks_bearer_token() {
        assert!(constant_time_bearer_eq(Some("Bearer secret123"), "secret123"));
        assert!(!constant_time_bearer_eq(Some("Bearer wrong"), "secret123"));
        assert!(!constant_time_bearer_eq(Some("Basic secret123"), "secret123"));
        assert!(!constant_time_bearer_eq(None, "secret123"));
        assert!(!constant_time_bearer_eq(Some("Bearer "), ""));
    }

    #[tokio::test]
    async fn dj_http_auth_routing_and_json_contract() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handler: DjHandler = Arc::new(|path, body| {
            Box::pin(async move {
                match path.as_str() {
                    "/dj/play" => (
                        200,
                        json!({
                            "ok": true,
                            "reply": "Включаю супермикс",
                            "mode_echo": body["mode"],
                            "close_dialog": body["keep_talking"] != true
                        }),
                    ),
                    "/dj/tune" => (
                        200,
                        json!({
                            "ok": true,
                            "reply": "Переключил на открытия",
                            "active_chip": body["preset"],
                            "close_dialog": body["keep_talking"] != true
                        }),
                    ),
                    "/dj/info" => (
                        200,
                        json!({
                            "ok": true,
                            "summary": "Сейчас ничего не играет",
                            "cookies_active": false,
                            "cookies_expired": false,
                            "close_dialog": false
                        }),
                    ),
                    _ => (404, json!({"ok": false, "error": "not found"})),
                }
            })
        });
        let server = tokio::spawn(serve_listener(listener, "tok-42".into(), handler));

        // 1. Unauthorized without token
        let (status, body) = send_raw(
            addr,
            "POST /dj/info HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 2\r\n\r\n{}",
        )
        .await;
        assert_eq!(status, 401);
        assert_eq!(body, json!({"ok": false, "error": "unauthorized"}));

        // 2. Wrong method -> 405
        let (status, body) = send_raw(
            addr,
            "GET /dj/info HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer tok-42\r\n\r\n",
        )
        .await;
        assert_eq!(status, 405);
        assert_eq!(body["ok"], false);

        // 3. Unknown path -> 404
        let (status, body) = send_raw(
            addr,
            "POST /dj/unknown HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer tok-42\r\nContent-Length: 2\r\n\r\n{}",
        )
        .await;
        assert_eq!(status, 404);
        assert_eq!(body["ok"], false);

        // 4. Valid POST /dj/play
        let payload = r#"{"mode":"supermix","keep_talking":false}"#;
        let req = format!(
            "POST /dj/play HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer tok-42\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            payload.len(),
            payload
        );
        let (status, body) = send_raw(addr, &req).await;
        assert_eq!(status, 200);
        assert_eq!(body["ok"], true);
        assert_eq!(body["mode_echo"], "supermix");
        assert_eq!(body["close_dialog"], true);

        // 5. Valid POST /dj/info
        let req = "POST /dj/info HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer tok-42\r\nContent-Length: 0\r\n\r\n";
        let (status, body) = send_raw(addr, req).await;
        assert_eq!(status, 200);
        assert_eq!(body["ok"], true);
        assert_eq!(body["close_dialog"], false);

        server.abort();
    }
}
