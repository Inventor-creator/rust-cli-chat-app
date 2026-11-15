use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reqwest::Url;
use tokio::sync::mpsc;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Message, client::IntoClientRequest, http::HeaderValue},
};

use crate::AppResult;

pub enum Update {
    Status { connected: bool, text: String },
    Message(String),
}

pub fn server_url(value: &str) -> AppResult<Url> {
    let url = Url::parse(value)?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err("Server must be an http:// or https:// URL".into());
    }
    Ok(url)
}

pub async fn run(
    server: Url,
    username: String,
    mut outgoing: mpsc::Receiver<String>,
    updates: mpsc::Sender<Update>,
) {
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
    {
        Ok(client) => client,
        Err(error) => {
            let _ = updates
                .send(Update::Status {
                    connected: false,
                    text: error.to_string(),
                })
                .await;
            return;
        }
    };
    loop {
        let result = session(&client, &server, &username, &mut outgoing, &updates).await;
        let text = match result {
            Ok(()) => "Server disconnected".into(),
            Err(error) => error.to_string(),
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
        // Do not replay queued messages into a new session.
        while outgoing.try_recv().is_ok() {}
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

async fn session(
    client: &reqwest::Client,
    server: &Url,
    username: &str,
    outgoing: &mut mpsc::Receiver<String>,
    updates: &mpsc::Sender<Update>,
) -> AppResult<()> {
    let mut auth = server.join("/auth")?;
    auth.path_segments_mut()
        .map_err(|_| "Invalid auth URL")?
        .push(username);
    let token = client
        .get(auth)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let mut socket_url = server.join("/get_socket")?;
    socket_url
        .set_scheme(if server.scheme() == "https" {
            "wss"
        } else {
            "ws"
        })
        .map_err(|_| "Invalid WebSocket URL")?;
    let mut request = socket_url.as_str().into_client_request()?;
    // This server expects the raw JWT, not a Bearer prefix.
    request
        .headers_mut()
        .insert("Authorization", HeaderValue::from_str(token.trim())?);
    let (mut socket, _) =
        tokio::time::timeout(Duration::from_secs(10), connect_async(request)).await??;
    updates
        .send(Update::Status {
            connected: true,
            text: "Connected • shared room".into(),
        })
        .await?;
    loop {
        tokio::select! {
            message = outgoing.recv() => match message {
                Some(text) => socket.send(Message::Text(text.into())).await?,
                None => {
                    socket.close(None).await?;
                    return Ok(());
                }
            },
            message = socket.next() => match message {
                Some(Ok(Message::Text(text))) => {
                    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
                    updates.send(Update::Message(clean)).await?;
                }
                Some(Ok(Message::Ping(data))) => socket.send(Message::Pong(data)).await?,
                Some(Ok(Message::Close(_))) | None => return Ok(()),
                Some(Err(error)) => return Err(error.into()),
                _ => {}
            }
        }
    }
}
