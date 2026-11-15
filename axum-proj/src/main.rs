use axum::Router;
mod routes;
use std::net::SocketAddr;

use routes::root::build_router_root;
use routes::socket::socket_router;

#[tokio::main]
async fn main() {
    // build our application with a single route
    let app = Router::new()
        .nest("/trial", build_router_root())
        .nest("/ws", socket_router());

    // run our app with hyper, listening globally on port 3000
    let addr = SocketAddr::from(([127, 0, 0, 1], 3000));

    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
    axum::serve(listener, app).await.unwrap();
}
