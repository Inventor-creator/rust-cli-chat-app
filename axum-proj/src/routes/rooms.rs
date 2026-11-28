use super::socket::ws_handler;
use crate::structs::appstate::AppState;
use crate::structs::rooms::{GetRooms, Rooms, UserRoom};
use axum::Router;
use axum::extract::{Json, State};
use axum::http::StatusCode;
use axum::routing::get;
use sqlx::PgPool;
use sqlx::types::Uuid;

pub fn build_room_router() -> Router<AppState> {
    Router::new()
        .route("/get_rooms", get(get_rooms))
        .route("/connect_to_room/{room_id}", get(ws_handler))
}

async fn get_rooms(
    State(appstate): State<AppState>,
    Json(rooms): Json<GetRooms>,
) -> Result<Json<Vec<Rooms>>, StatusCode> {
    let u_id = rooms.user_id;
    let rooms = sqlx::query_as!(
        Rooms,
        r#"
        SELECT cc.id, COALESCE(cc.name, 'Unnamed room') AS "name!"
        FROM chatroom_user c
        INNER JOIN chatroom cc ON c.chatroom_id = cc.id
        WHERE c.user_id = $1
        "#,
        u_id
    )
    .fetch_all(&appstate.db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(rooms))
}

pub async fn is_member(room_id: &Uuid, user_id: &Uuid, db: &PgPool) -> bool {
    let result = sqlx::query_as!(
        UserRoom,
        "SELECT * FROM chatroom_user WHERE user_id = $1 AND chatroom_id = $2",
        user_id,
        room_id
    )
    .fetch_one(db)
    .await;

    result.is_ok()
}
