use axum::Router;
use std::net::SocketAddr;

use axum_proj::routes::auth_routes::build_auth_router;
use axum_proj::routes::root::build_router_root;
use axum_proj::routes::socket::socket_router;

#[tokio::main]
async fn main() {
    // build our application with a single route

    let app = Router::new()
        .nest("/trial", build_router_root())
        .nest("/get_socket", socket_router())
        .nest("/auth", build_auth_router());

    // run our app with hyper, listening globally on port 3000
    let addr = SocketAddr::from(([127, 0, 0, 1], 3000));

    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
    axum::serve(listener, app).await.unwrap();
}
