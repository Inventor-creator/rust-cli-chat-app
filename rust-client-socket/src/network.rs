use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::{SinkExt, StreamExt};
use reqwest::{Client, Method, StatusCode, Url};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Message, client::IntoClientRequest, http::HeaderValue},
};

use crate::AppResult;
use uuid::Uuid;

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
    id: Uuid,
}

#[derive(Clone)]
pub struct Session {
    pub token: String,
    pub expires_at: u64,
    pub user_id: Uuid,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Room {
    pub id: Uuid,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct HistoryMessage {
    pub id: Uuid,
    pub chatroom_id: Uuid,
    pub username: String,
    pub content: String,
}

#[derive(Serialize)]
struct HistoryRequest {
    which_page: i64,
    chatroom_id: Uuid,
    user_id: Uuid,
    cursor: Option<Uuid>,
}

pub async fn fetch_history(
    client: &Client,
    server: &Url,
    session: &Session,
    room_id: Uuid,
    cursor: Option<Uuid>,
    page: i64,
) -> Result<Vec<HistoryMessage>, RoomsError> {
    if remaining(session.expires_at).is_none() {
        return Err(RoomsError::Expired);
    }
    let url = endpoint_url(server, "/router/get_msgs_page")
        .map_err(|_| RoomsError::Failed("Invalid history URL".into()))?;
    let response = client
        .request(Method::GET, url)
        .header("Authorization", &session.token)
        .json(&HistoryRequest {
            which_page: page,
            chatroom_id: room_id,
            user_id: session.user_id,
            cursor,
        })
        .send()
        .await
        .map_err(|_| {
            RoomsError::Failed("History connection failed • Ctrl+U at top to retry".into())
        })?;
    if response.status() == StatusCode::UNAUTHORIZED {
        return Err(RoomsError::Expired);
    }
    if !response.status().is_success() {
        return Err(RoomsError::Failed(format!(
            "History failed (HTTP {}) • Ctrl+U at top to retry",
            response.status()
        )));
    }
    let messages = response.json::<Vec<HistoryMessage>>().await.map_err(|_| {
        RoomsError::Failed("Invalid history response • Ctrl+U at top to retry".into())
    })?;
    if messages.iter().any(|msg| msg.chatroom_id != room_id) {
        return Err(RoomsError::Failed(
            "History response contains another room's messages".into(),
        ));
    }
    Ok(messages)
}

#[derive(Serialize)]
struct GetRooms {
    user_id: Uuid,
}

#[derive(Debug)]
pub enum RoomsError {
    Expired,
    Failed(String),
}

pub fn server_url(value: &str) -> AppResult<Url> {
    let mut url = Url::parse(value.trim_end_matches('/'))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(
            "Server must be an http:// or https:// base URL without a query or fragment".into(),
        );
    }
    let path = url.path().trim_end_matches('/').to_owned();
    url.set_path(&path);
    Ok(url)
}

fn endpoint_url(server: &Url, path: &str) -> AppResult<Url> {
    // Url::join with an absolute path would discard a configured base path.
    // URL origins serialize with "/", so remove it before appending the endpoint.
    Ok(Url::parse(&format!(
        "{}{path}",
        server.as_str().trim_end_matches('/')
    ))?)
}

fn websocket_url(server: &Url, room_id: Uuid) -> AppResult<Url> {
    let mut url = endpoint_url(server, &format!("/router/connect_to_room/{room_id}"))?;
    url.set_scheme(if server.scheme() == "https" {
        "wss"
    } else {
        "ws"
    })
    .map_err(|_| "Invalid WebSocket URL")?;
    Ok(url)
}

fn claims(token: &str) -> AppResult<TokenClaims> {
    let payload = token.split('.').nth(1).ok_or("Invalid token from server")?;
    let bytes = URL_SAFE_NO_PAD.decode(payload)?;
    Ok(serde_json::from_slice(&bytes)?)
}

pub fn remaining(expires_at: u64) -> Option<Duration> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    (expires_at > now).then(|| Duration::from_secs(expires_at - now))
}

pub async fn authenticate(
    client: &Client,
    server: &Url,
    mode: AuthMode,
    username: &str,
    password: &str,
) -> Result<Session, String> {
    let path = match mode {
        AuthMode::Login => "/auth/login",
        AuthMode::Register => "/auth/register",
    };
    let url = endpoint_url(server, path).map_err(|_| "Invalid server URL".to_string())?;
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
    let claims = claims(&token).map_err(|_| "Invalid token from server".to_string())?;
    if remaining(claims.exp).is_none() {
        return Err("Session expired. Please log in again.".into());
    }
    Ok(Session {
        token,
        expires_at: claims.exp,
        user_id: claims.id,
    })
}

pub async fn fetch_rooms(
    client: &Client,
    server: &Url,
    session: &Session,
) -> Result<Vec<Room>, RoomsError> {
    if remaining(session.expires_at).is_none() {
        return Err(RoomsError::Expired);
    }
    let url = endpoint_url(server, "/router/get_rooms")
        .map_err(|_| RoomsError::Failed("Invalid server URL".into()))?;
    // The backend currently requires a JSON body on GET and selects by user_id.
    let response = client
        .request(Method::GET, url)
        .header("Authorization", &session.token)
        .json(&GetRooms {
            user_id: session.user_id,
        })
        .send()
        .await
        .map_err(|_| RoomsError::Failed("Cannot reach server. Press R to retry.".into()))?;
    match response.status() {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Err(RoomsError::Expired),
        status if !status.is_success() => {
            return Err(RoomsError::Failed(format!(
                "Could not load rooms (HTTP {status}). Press R to retry."
            )));
        }
        _ => {}
    }
    response
        .json::<Vec<Room>>()
        .await
        .map_err(|_| RoomsError::Failed("Invalid room list from server. Press R to retry.".into()))
}

pub async fn run(
    server: Url,
    session: Session,
    room: Room,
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
            result = connection(&server, &session.token, room.id, &mut outgoing, &updates, &mut logout) => result,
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
                if error == "Access denied to this room" || error == "Room not found" {
                    let _ = updates
                        .send(Update::Status {
                            connected: false,
                            text: format!("{error} • Ctrl-R retry or Esc back"),
                        })
                        .await;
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
    room_id: Uuid,
    outgoing: &mut mpsc::Receiver<String>,
    updates: &mpsc::Sender<Update>,
    logout: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    let socket_url = websocket_url(server, room_id).map_err(|e| e.to_string())?;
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
                    tokio_tungstenite::tungstenite::Error::Http(response)
                        if response.status() == StatusCode::FORBIDDEN => "Access denied to this room".into(),
                    tokio_tungstenite::tungstenite::Error::Http(response)
                        if response.status() == StatusCode::NOT_FOUND => "Room not found".into(),
                    _ => format!("WebSocket connection failed: {error}"),
                })?
        }
        _ = logout.changed() => return Ok(()),
    };
    updates
        .send(Update::Status {
            connected: true,
            text: "Connected".into(),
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
    use tokio_tungstenite::accept_hdr_async;

    #[test]
    fn expiry_uses_only_exp_claim() {
        let payload = URL_SAFE_NO_PAD
            .encode(br#"{"exp":4102444800,"id":"00000000-0000-0000-0000-000000000001"}"#);
        assert_eq!(
            claims(&format!("header.{payload}.signature")).unwrap().exp,
            4102444800
        );
        assert!(claims("invalid").is_err());
        assert!(remaining(1).is_none());
    }

    #[test]
    fn endpoints_have_one_separator_and_no_trailing_slash() {
        let id = Uuid::nil();
        for base in ["http://localhost:4000", "http://localhost:4000///"] {
            let server = server_url(base).unwrap();
            assert_eq!(
                endpoint_url(&server, "/auth/login").unwrap().as_str(),
                "http://localhost:4000/auth/login"
            );
            assert_eq!(
                endpoint_url(&server, "/auth/register").unwrap().as_str(),
                "http://localhost:4000/auth/register"
            );
            assert_eq!(
                websocket_url(&server, id).unwrap().as_str(),
                "ws://localhost:4000/router/connect_to_room/00000000-0000-0000-0000-000000000000"
            );
            assert_eq!(
                endpoint_url(&server, "/router/get_rooms").unwrap().as_str(),
                "http://localhost:4000/router/get_rooms"
            );
        }
        let server = server_url("https://example.test/chat///").unwrap();
        assert_eq!(
            endpoint_url(&server, "/auth/login").unwrap().as_str(),
            "https://example.test/chat/auth/login"
        );
        assert_eq!(
            websocket_url(&server, id).unwrap().as_str(),
            "wss://example.test/chat/router/connect_to_room/00000000-0000-0000-0000-000000000000"
        );
        assert!(server_url("https://example.test/?foo=bar").is_err());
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
        let payload = URL_SAFE_NO_PAD
            .encode(br#"{"exp":4102444800,"id":"00000000-0000-0000-0000-000000000001"}"#);
        let token = format!("header.{payload}.signature");
        let url = mock_auth("200 OK", &token, "/auth/login").await;
        let client = Client::new();
        let session = authenticate(&client, &url, AuthMode::Login, "alice", "secret")
            .await
            .unwrap();
        assert_eq!(session.token, token);
        assert_eq!(
            session.user_id.to_string(),
            "00000000-0000-0000-0000-000000000001"
        );
    }

    #[tokio::test]
    async fn auth_errors_are_clear() {
        let url = mock_auth("401 Unauthorized", "wrong pass ban", "/auth/login").await;
        let client = Client::new();
        assert_eq!(
            authenticate(&client, &url, AuthMode::Login, "alice", "secret")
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
            authenticate(&client, &url, AuthMode::Register, "alice", "secret")
                .await
                .err()
                .unwrap()
                .contains("already exists")
        );
    }

    fn test_session() -> Session {
        Session {
            token: "raw-test-token".into(),
            expires_at: 4102444800,
            user_id: Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap(),
        }
    }

    async fn mock_room_list(status: &str, body: &str) -> Url {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let status = status.to_string();
        let body = body.to_string();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            loop {
                let mut chunk = [0; 1024];
                let n = stream.read(&mut chunk).await.unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..n]);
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
            assert!(text.starts_with("GET /router/get_rooms HTTP/1.1"));
            assert!(
                text.to_ascii_lowercase()
                    .contains("authorization: raw-test-token\r\n")
            );
            assert!(text.contains(r#"{"user_id":"00000000-0000-0000-0000-000000000001"}"#));
            stream.write_all(format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ).as_bytes()).await.unwrap();
        });
        url
    }

    #[tokio::test]
    async fn fetch_rooms_handles_list_empty_and_invalid_session() {
        let client = Client::new();
        let session = test_session();
        let url = mock_room_list(
            "200 OK",
            r#"[{"id":"00000000-0000-0000-0000-000000000002","name":"Friends"}]"#,
        )
        .await;
        let rooms = fetch_rooms(&client, &url, &session).await.unwrap();
        assert_eq!(rooms.len(), 1);
        assert_eq!(rooms[0].name, "Friends");
        let url = mock_room_list("200 OK", "[]").await;
        assert!(
            fetch_rooms(&client, &url, &session)
                .await
                .unwrap()
                .is_empty()
        );
        let url = mock_room_list("401 Unauthorized", "").await;
        assert!(matches!(
            fetch_rooms(&client, &url, &session).await,
            Err(RoomsError::Expired)
        ));
        let expired = Session {
            expires_at: 1,
            ..session
        };
        assert!(matches!(
            fetch_rooms(&client, &url, &expired).await,
            Err(RoomsError::Expired)
        ));
    }

    #[tokio::test]
    #[allow(clippy::result_large_err)] // tungstenite's handshake callback has a fixed HTTP response error type.
    async fn room_socket_sends_receives_and_closes_before_next_room() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = server_url(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let first = Uuid::parse_str("00000000-0000-0000-0000-000000000002").unwrap();
        let second = Uuid::parse_str("00000000-0000-0000-0000-000000000003").unwrap();
        let server_task = tokio::spawn(async move {
            for id in [first, second] {
                let (stream, _) = listener.accept().await.unwrap();
                let mut socket = accept_hdr_async(
                    stream,
                    |request: &tokio_tungstenite::tungstenite::handshake::server::Request,
                     response| {
                        assert_eq!(
                            request.uri().path(),
                            format!("/router/connect_to_room/{id}")
                        );
                        assert_eq!(
                            request.headers().get("authorization").unwrap(),
                            "raw-test-token"
                        );
                        Ok(response)
                    },
                )
                .await
                .unwrap();
                if let Some(Ok(Message::Text(text))) = socket.next().await {
                    socket
                        .send(Message::Text(format!("alice: {text}").into()))
                        .await
                        .unwrap();
                }
                assert!(matches!(
                    socket.next().await,
                    Some(Ok(Message::Close(_))) | None
                ));
            }
        });
        for id in [first, second] {
            let (send, rx) = mpsc::channel(4);
            let (updates, mut received) = mpsc::channel(4);
            let (stop, stopped) = watch::channel(false);
            let task = tokio::spawn(run(
                server.clone(),
                test_session(),
                Room {
                    id,
                    name: id.to_string(),
                },
                rx,
                updates,
                stopped,
            ));
            assert!(matches!(
                tokio::time::timeout(Duration::from_secs(3), received.recv())
                    .await
                    .unwrap(),
                Some(Update::Status {
                    connected: true,
                    ..
                })
            ));
            send.send("hello".into()).await.unwrap();
            assert!(
                matches!(tokio::time::timeout(Duration::from_secs(3), received.recv()).await.unwrap(), Some(Update::Message(text)) if text == "alice: hello")
            );
            stop.send(true).unwrap();
            tokio::time::timeout(Duration::from_secs(3), task)
                .await
                .unwrap()
                .unwrap();
            assert!(received.try_recv().is_err());
        }
        tokio::time::timeout(Duration::from_secs(3), server_task)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn rejected_room_connections_do_not_enter_chat() {
        for (status, expected) in [
            ("401 Unauthorized", "expired"),
            ("403 Forbidden", "Access denied"),
            ("404 Not Found", "Room not found"),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let server = server_url(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
            tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buffer = [0; 2048];
                let _ = stream.read(&mut buffer).await.unwrap();
                stream
                    .write_all(
                        format!(
                            "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
            });
            let (sender, outgoing) = mpsc::channel(1);
            let (updates, mut received) = mpsc::channel(4);
            let (_stop, stopped) = watch::channel(false);
            let task = tokio::spawn(run(
                server,
                test_session(),
                Room {
                    id: Uuid::nil(),
                    name: "Test".into(),
                },
                outgoing,
                updates,
                stopped,
            ));
            let update = tokio::time::timeout(Duration::from_secs(3), received.recv())
                .await
                .unwrap();
            if status.starts_with("401") {
                assert!(matches!(update, Some(Update::Expired)));
            } else {
                assert!(
                    matches!(update, Some(Update::Status { connected: false, text }) if text.contains(expected))
                );
            }
            tokio::time::timeout(Duration::from_secs(3), task)
                .await
                .unwrap()
                .unwrap();
            drop(sender);
        }
    }

    #[tokio::test]
    async fn connection_failure_can_be_cancelled_without_retrying() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = server_url(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        drop(listener);
        let (_outgoing_tx, outgoing) = mpsc::channel(1);
        let (updates, mut received) = mpsc::channel(4);
        let (stop, stopped) = watch::channel(false);
        let task = tokio::spawn(run(
            server,
            test_session(),
            Room {
                id: Uuid::nil(),
                name: "Test".into(),
            },
            outgoing,
            updates,
            stopped,
        ));
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(3), received.recv())
                .await
                .unwrap(),
            Some(Update::Status { connected: false, text }) if text.contains("retrying")
        ));
        stop.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn history_request_uses_get_raw_token_and_nullable_message_cursor() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = server_url(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let room_id = Uuid::from_u128(10);
        let session = test_session();
        let user_id = session.user_id;
        let server_task = tokio::spawn(async move {
            for cursor in [None, Some(Uuid::from_u128(9))] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                loop {
                    let mut chunk = [0; 2048];
                    let n = stream.read(&mut chunk).await.unwrap();
                    assert!(n > 0);
                    request.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&request);
                    if let Some((headers, body)) = text.split_once("\r\n\r\n") {
                        let size: usize = headers
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length: ")
                                    .and_then(|value| value.parse().ok())
                            })
                            .unwrap_or(0);
                        if body.len() >= size {
                            break;
                        }
                    }
                }
                let text = String::from_utf8(request).unwrap();
                let (headers, body) = text.split_once("\r\n\r\n").unwrap();
                assert!(headers.starts_with("GET /router/get_msgs_page HTTP/1.1"));
                assert!(
                    headers
                        .to_ascii_lowercase()
                        .contains("authorization: raw-test-token")
                );
                let body: serde_json::Value = serde_json::from_str(body).unwrap();
                assert_eq!(body["chatroom_id"], room_id.to_string());
                assert_eq!(body["user_id"], user_id.to_string());
                assert_eq!(body["cursor"], serde_json::to_value(cursor).unwrap());
                let response = format!(
                    r#"[{{"id":"{}","chatroom_id":"{room_id}","user_id":"{user_id}","username":"bob","content":"hello"}}]"#,
                    Uuid::from_u128(9)
                );
                stream.write_all(format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()
                ).as_bytes()).await.unwrap();
            }
        });
        let client = Client::new();
        for (page, cursor) in [(0, None), (1, Some(Uuid::from_u128(9)))] {
            let result = fetch_history(&client, &server, &session, room_id, cursor, page)
                .await
                .unwrap();
            assert_eq!(result[0].username, "bob");
            assert_eq!(result[0].content, "hello");
        }
        server_task.await.unwrap();
    }
}
