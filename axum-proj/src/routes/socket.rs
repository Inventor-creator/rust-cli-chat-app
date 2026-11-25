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

use crate::structs::db_structs::users::User;

use super::super::auth::token_handle;
use super::super::structs::appstate::AppState;

pub fn socket_router() -> Router<AppState> {
    Router::new().route("/", get(ws_handler))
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

async fn temp(state: &AppState) {
    let temp = sqlx::query_as!(User, "SELECT id , username FROM Users;")
        .fetch_all(&state.db)
        .await;

    let val = match temp {
        Ok(t) => t,
        _ => Vec::new(),
    };

    for i in val {
        println!("{} {}", i.id, i.username);
    }
}

async fn handle_socket(mut socket: WebSocket, state: AppState, username: String) {
    // while let Some(Ok(msg)) = socket.recv().await {
    //     if let Message::Text(text) = msg {
    //         // Echo the message back
    //         let _ = socket.send(Message::Text(text)).await;
    //     }

    // }
    let mut rx = state.tx.subscribe();

    temp(&state).await;

    loop {
        tokio::select! {
            //get from client to server
            incoming = socket.recv() => {
                // Handle message from this client
                match incoming {
                    Some(Ok(Message::Text(msg))) => {
                        let _ = state.tx.send(format!("{}: {}", username, msg));
                    }
                    None | Some(Ok(Message::Close(_))) | Some(Err(_)) => break,
                    _ => {}
                }
            }

            //from server to the client
            outgoing = rx.recv() => {
                // Send broadcast message to this client
                match outgoing {
                    Ok(text) => {
                        if socket.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                }
            }


        }
    }
}
