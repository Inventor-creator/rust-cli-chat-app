use crate::structs::db_structs::users::{LogPayload, RegPayload};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{
    Router,
    extract::{Json, State},
    routing::get,
};
use bcrypt::{DEFAULT_COST, hash};
use sqlx::PgPool;
use sqlx::types::Uuid;

use std::env;

use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};

use super::super::auth::token_handle;
use super::super::structs::appstate::AppState;
use super::super::structs::claims::Claims;

pub fn build_auth_router() -> Router<AppState> {
    Router::new()
        .route("/register", post(reg))
        .route("/login", post(log))
        .route("/test_token", get(val_token))
}

async fn create_user(
    db: &PgPool,
    username: &String,
    pass: String,
) -> Result<Uuid, Box<dyn std::error::Error + Send + Sync>> {
    let mut tx = db.begin().await?;

    let uuid: Uuid = sqlx::query_scalar("INSERT INTO users (username) VALUES ($1) RETURNING id")
        .bind(username)
        .fetch_one(&mut *tx)
        .await?;

    let hashed_pass = tokio::task::spawn_blocking(move || hash(pass, DEFAULT_COST)).await??;

    sqlx::query("INSERT INTO users_passes(u_id , pass) VALUES ($1 , $2)")
        .bind(&uuid)
        .bind(hashed_pass)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;

    Ok(uuid)
}

async fn reg(
    State(app_state): State<AppState>,
    Json(load): Json<RegPayload>,
) -> Result<String, StatusCode> {
    let uuid = create_user(&app_state.db, &load.username, load.password)
        .await
        .map_err(|_| StatusCode::BAD_REQUEST)?;

    dotenvy::dotenv().ok();
    let sec = match env::var("SECRET") {
        Ok(some_str) => some_str,
        _ => "HIIIII".to_string(),
    };

    let claims = Claims {
        id: uuid,
        sub: load.username,
        exp: jsonwebtoken::get_current_timestamp() + 3600,
        iss: "chat-server".to_string(),
    };

    let encode_key =
        EncodingKey::from_secret(sec.as_bytes()).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let token = encode(&Header::new(Algorithm::HS256), &claims, &encode_key)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(token)
}

async fn login(Json(load): Json<LogPayload>) {}

//essentially never used

async fn val_token(headers: HeaderMap) -> String {
    if let Some(token) = headers.get("authorization") {
        if let Ok(token_val) = token.to_str() {
            if token_handle::valdiate_token(token_val.to_string()) {
                println!("token is riyal");
            }
        }
    } else {
        return String::from("get a fucking token");
    }
    String::from("good token")
}
