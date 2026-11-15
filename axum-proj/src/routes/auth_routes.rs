use axum::http::{HeaderMap, StatusCode};
use axum::{Router, extract::Path, extract::State, routing::get};
use std::env;

use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};

use super::super::auth::token_handle;
use super::super::structs::claims::Claims;

#[derive(Clone)]
struct AuthTest {
    secret: String,
}

pub fn build_auth_router() -> Router {
    dotenvy::dotenv().ok();
    let sec = match env::var("SECRET") {
        Ok(some_str) => some_str,
        _ => "HIIIII".to_string(),
    };

    Router::new()
        .route("/{name}", get(get_token))
        .route("/test_token", get(val_token))
        .with_state(AuthTest { secret: sec })
}

async fn get_token(
    State(state): State<AuthTest>,
    Path(username): Path<String>,
) -> Result<String, StatusCode> {
    let claims = Claims {
        sub: username,
        exp: jsonwebtoken::get_current_timestamp() + 3600,
        iss: "chat-server".into(),
    };

    let encode_key = EncodingKey::from_secret(state.secret.as_bytes())
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let token = encode(&Header::new(Algorithm::HS256), &claims, &encode_key)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(token)
}

async fn val_token(headers: HeaderMap) -> String {
    if let Some(token) = headers.get("authorization") {
        if let Ok(token_val) = token.to_str() {
            println!("{}", token_val);
            if token_handle::valdiate_token(token_val.to_string()) {
                println!("token is riyal");
            }
        }
    } else {
        return String::from("get a fiucking token");
    }
    String::new()
}
