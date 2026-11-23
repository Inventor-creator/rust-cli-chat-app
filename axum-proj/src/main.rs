use axum::Router;
use std::env;
use std::error::Error;
use std::net::SocketAddr;

use axum_proj::routes::auth_routes::build_auth_router;
use axum_proj::routes::root::build_router_root;
use axum_proj::routes::socket::socket_router;

use axum_proj::structs::appstate::AppState;
use dotenvy;
use tokio::sync::broadcast;

use sqlx::PgPool;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let (tx, _) = broadcast::channel::<String>(100);

    let db: PgPool = connect_db().await.ok().unwrap();

    let app = Router::new()
        .nest("/trial", build_router_root())
        .nest("/get_socket", socket_router())
        .nest("/auth", build_auth_router())
        .with_state(AppState { tx, db });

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
