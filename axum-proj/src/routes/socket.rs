use axum::http::{HeaderMap, StatusCode};
use axum::{
    Router,
    extract::{
        State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    response::Response,
    routing::get,
};

use super::super::auth::token_handle;
use tokio::sync::broadcast;

#[derive(Clone)]
struct AppState {
    tx: broadcast::Sender<String>,
}

pub fn socket_router() -> Router {
    let (tx, _) = broadcast::channel::<String>(100);

    Router::new()
        .route("/", get(ws_handler))
        .with_state(AppState { tx })
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let token = headers
        .get("Authorization")
        .and_then(|value| value.to_str().ok())
        .ok_or(StatusCode::NOT_FOUND)?;

    if !token_handle::valdiate_token(token.to_string()) {
        return Err(StatusCode::UNAUTHORIZED);
    }

    let username: String = token_handle::get_username_from_token(token.to_string());

    Ok(ws.on_upgrade(move |socket| handle_socket(socket, state, username)))
}

async fn handle_socket(mut socket: WebSocket, state: AppState, username: String) {
    // while let Some(Ok(msg)) = socket.recv().await {
    //     if let Message::Text(text) = msg {
    //         // Echo the message back
    //         let _ = socket.send(Message::Text(text)).await;
    //     }

    // }
    let mut rx = state.tx.subscribe();

    loop {
        tokio::select! {
            //get from client to server
            incoming = socket.recv() => {
                // Handle message from this client
                if let Some(Ok(Message::Text(msg))) = incoming{
                    println!("{}" , msg.clone().to_string());



                    let _ = state.tx.send( format!("{}: {}", username , msg.to_string() ));
                }
            }

            //from server to the client
            outgoing = rx.recv() => {
                // Send broadcast message to this client
                if let Ok(text) = outgoing {
                    let _ = socket
                        .send(Message::Text(text.into()))
                        .await;
                }
            }


        }
    }
}
