use axum::Router;
use axum_proj::routes::rooms::build_room_router;
use std::env;
use std::error::Error;
use std::net::SocketAddr;

use axum_proj::routes::auth_routes::build_auth_router;
use axum_proj::routes::root::build_router_root;
use axum_proj::routes::socket::socket_router;

use axum_proj::structs::appstate::AppState;
use dotenvy;
use sqlx::PgPool;
use std::{collections::HashMap, sync::Arc};
use tokio::sync::RwLock;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let db: PgPool = connect_db().await.ok().unwrap();

    let app = Router::new()
        .nest("/trial", build_router_root())
        .nest("/get_socket", socket_router())
        .nest("/auth", build_auth_router())
        .nest("/router", build_room_router())
        .with_state(AppState {
            db,
            rooms: Arc::new(RwLock::new(HashMap::new())),
        });

    let addr = SocketAddr::from(([127, 0, 0, 1], 3000));

    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
    axum::serve(listener, app).await.unwrap();

    Ok(())
}

async fn connect_db() -> Result<PgPool, sqlx::Error> {
    dotenvy::dotenv().ok();
    let db_url = env::var("DATABASE_URL").expect("db url not set");

    let pool = PgPool::connect(&db_url).await?;

    Ok(pool)
}
