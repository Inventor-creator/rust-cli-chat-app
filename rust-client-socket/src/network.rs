use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::{SinkExt, StreamExt};
use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Message, client::IntoClientRequest, http::HeaderValue},
};

use crate::AppResult;

pub enum Update {
    Status { connected: bool, text: String },
    Message(String),
    Expired,
}

#[derive(Clone, Copy)]
pub enum AuthMode {
    Login,
    Register,
}

#[derive(Serialize)]
struct Credentials<'a> {
    username: &'a str,
    password: &'a str,
}

#[derive(Deserialize)]
struct TokenClaims {
    exp: u64,
}

pub struct Session {
    pub token: String,
    pub expires_at: u64,
}

pub fn server_url(value: &str) -> AppResult<Url> {
    let url = Url::parse(value)?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err("Server must be an http:// or https:// URL".into());
    }
    Ok(url)
}

fn expiry(token: &str) -> AppResult<u64> {
    let payload = token.split('.').nth(1).ok_or("Invalid token from server")?;
    let bytes = URL_SAFE_NO_PAD.decode(payload)?;
    let claims: TokenClaims = serde_json::from_slice(&bytes)?;
    Ok(claims.exp)
}

fn remaining(expires_at: u64) -> Option<Duration> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    (expires_at > now).then(|| Duration::from_secs(expires_at - now))
}

pub async fn authenticate(
    server: &Url,
    mode: AuthMode,
    username: &str,
    password: &str,
) -> Result<Session, String> {
    let path = match mode {
        AuthMode::Login => "/auth/login",
        AuthMode::Register => "/auth/register",
    };
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| "Could not set up connection".to_string())?;
    let url = server
        .join(path)
        .map_err(|_| "Invalid server URL".to_string())?;
    let response = client
        .post(url)
        .json(&Credentials { username, password })
        .send()
        .await
        .map_err(|_| "Cannot reach server. Check the address and try again.".to_string())?;
    if !response.status().is_success() {
        return Err(match (mode, response.status()) {
            (AuthMode::Login, StatusCode::UNAUTHORIZED) => "Invalid username or password.".into(),
            (AuthMode::Register, StatusCode::BAD_REQUEST) => {
                "Username already exists. Try logging in or choose another.".into()
            }
            (_, StatusCode::UNPROCESSABLE_ENTITY) => "Invalid username or password format.".into(),
            (_, status) if status.is_server_error() => "Server error. Please try again.".into(),
            (_, status) => format!("Authentication failed (HTTP {status})."),
        });
    }
    // The backend returns a plain-text raw JWT, not JSON or a Bearer token.
    let token = response
        .text()
        .await
        .map_err(|_| "Invalid server response".to_string())?;
    let token = token.trim().to_string();
    let expires_at = expiry(&token).map_err(|_| "Invalid token from server".to_string())?;
    if remaining(expires_at).is_none() {
        return Err("Session expired. Please log in again.".into());
    }
    Ok(Session { token, expires_at })
}

pub async fn run(
    server: Url,
    session: Session,
    mut outgoing: mpsc::Receiver<String>,
    updates: mpsc::Sender<Update>,
    mut logout: watch::Receiver<bool>,
) {
    loop {
        if *logout.borrow() {
            break;
        }
        let Some(time_left) = remaining(session.expires_at) else {
            let _ = updates.send(Update::Expired).await;
            break;
        };
        let result = tokio::select! {
            result = connection(&server, &session.token, &mut outgoing, &updates, &mut logout) => result,
            _ = tokio::time::sleep(time_left) => {
                let _ = updates.send(Update::Expired).await;
                break;
            }
        };
        if *logout.borrow() {
            break;
        }
        let text = match result {
            Ok(()) => "Server disconnected".into(),
            Err(error) => {
                if error == "Session expired" {
                    let _ = updates.send(Update::Expired).await;
                    break;
                }
                error
            }
        };
        if updates
            .send(Update::Status {
                connected: false,
                text: format!("{text} — retrying in 3s"),
            })
            .await
            .is_err()
        {
            break;
        }
        // Do not replay queued messages into a new connection.
        while outgoing.try_recv().is_ok() {}
        tokio::select! {
            _ = logout.changed() => break,
            _ = tokio::time::sleep(Duration::from_secs(3)) => {}
        }
    }
}

async fn connection(
    server: &Url,
    token: &str,
    outgoing: &mut mpsc::Receiver<String>,
    updates: &mpsc::Sender<Update>,
    logout: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    let mut socket_url = server.join("/get_socket").map_err(|e| e.to_string())?;
    socket_url
        .set_scheme(if server.scheme() == "https" {
            "wss"
        } else {
            "ws"
        })
        .map_err(|_| "Invalid WebSocket URL".to_string())?;
    let mut request = socket_url
        .as_str()
        .into_client_request()
        .map_err(|e| e.to_string())?;
    // Native tokio-tungstenite can set this header; browser WebSocket APIs cannot.
    request.headers_mut().insert(
        "Authorization",
        HeaderValue::from_str(token).map_err(|e| e.to_string())?,
    );
    let (mut socket, _) = tokio::select! {
        result = tokio::time::timeout(Duration::from_secs(10), connect_async(request)) => {
            result.map_err(|_| "Connection timed out".to_string())?
                .map_err(|error| match &error {
                    tokio_tungstenite::tungstenite::Error::Http(response)
                        if response.status() == StatusCode::UNAUTHORIZED => "Session expired".into(),
                    _ => format!("WebSocket connection failed: {error}"),
                })?
        }
        _ = logout.changed() => return Ok(()),
    };
    updates
        .send(Update::Status {
            connected: true,
            text: "Connected • shared room".into(),
        })
        .await
        .map_err(|e| e.to_string())?;
    loop {
        tokio::select! {
            _ = logout.changed() => {
                let _ = socket.close(None).await;
                return Ok(());
            }
            message = outgoing.recv() => match message {
                Some(text) => socket.send(Message::Text(text.into())).await.map_err(|e| e.to_string())?,
                None => {
                    let _ = socket.close(None).await;
                    return Ok(());
                }
            },
            message = socket.next() => match message {
                Some(Ok(Message::Text(text))) => {
                    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
                    updates.send(Update::Message(clean)).await.map_err(|e| e.to_string())?;
                }
                Some(Ok(Message::Ping(data))) => socket.send(Message::Pong(data)).await.map_err(|e| e.to_string())?,
                Some(Ok(Message::Close(_))) | None => return Ok(()),
                Some(Err(error)) => return Err(error.to_string()),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn expiry_uses_only_exp_claim() {
        let payload = URL_SAFE_NO_PAD.encode(br#"{"exp":4102444800,"id":"not-a-username"}"#);
        assert_eq!(
            expiry(&format!("header.{payload}.signature")).unwrap(),
            4102444800
        );
        assert!(expiry("invalid").is_err());
        assert!(remaining(1).is_none());
    }

    async fn mock_auth(status: &str, body: &str, expected_path: &str) -> Url {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let status = status.to_string();
        let body = body.to_string();
        let expected_path = expected_path.to_string();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 1024];
            loop {
                let n = stream.read(&mut buffer).await.unwrap();
                request.extend_from_slice(&buffer[..n]);
                let text = String::from_utf8_lossy(&request);
                if let Some((headers, payload)) = text.split_once("\r\n\r\n") {
                    let size: usize = headers
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length: ")
                                .and_then(|value| value.parse().ok())
                        })
                        .unwrap_or(0);
                    if payload.len() >= size {
                        break;
                    }
                }
            }
            let text = String::from_utf8(request).unwrap();
            assert!(text.starts_with(&format!("POST {expected_path} HTTP/1.1")));
            assert!(text.contains(r#"{"username":"alice","password":"secret"}"#));
            stream.write_all(format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ).as_bytes()).await.unwrap();
        });
        url
    }

    #[tokio::test]
    async fn login_uses_json_and_plain_text_token() {
        let payload = URL_SAFE_NO_PAD.encode(br#"{"exp":4102444800}"#);
        let token = format!("header.{payload}.signature");
        let url = mock_auth("200 OK", &token, "/auth/login").await;
        let session = authenticate(&url, AuthMode::Login, "alice", "secret")
            .await
            .unwrap();
        assert_eq!(session.token, token);
    }

    #[tokio::test]
    async fn auth_errors_are_clear() {
        let url = mock_auth("401 Unauthorized", "wrong pass ban", "/auth/login").await;
        assert_eq!(
            authenticate(&url, AuthMode::Login, "alice", "secret")
                .await
                .err()
                .unwrap(),
            "Invalid username or password."
        );
        let url = mock_auth(
            "400 Bad Request",
            "account already created",
            "/auth/register",
        )
        .await;
        assert!(
            authenticate(&url, AuthMode::Register, "alice", "secret")
                .await
                .err()
                .unwrap()
                .contains("already exists")
        );
    }
}
