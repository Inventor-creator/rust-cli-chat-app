# Axum terminal chat

Ratatui frontend for `../axum-proj`. Message history sits above a fixed bottom
chatbox. Messages are shown when broadcast back by the server.

Start the server in one terminal:

```sh
cd axum-proj
SECRET=local-development-secret cargo run
```

Start a client in another terminal (repeat with a different name to chat):

```sh
cd rust-client-socket
cargo run -- alice
# Optional server URL:
cargo run -- bob http://127.0.0.1:3000
```

Use Enter to send, Backspace to edit, PgUp/PgDn to scroll, End to return to the
latest message, and Esc or Ctrl-C to exit. The client reconnects every three
seconds when offline and keeps unsent drafts. History is in memory only (2,000
messages); the server does not persist or replay messages.

The client uses `GET /auth/{username}` and sends the returned raw JWT in the
WebSocket `Authorization` header at `/get_socket/`. Set `SECRET` explicitly on
the server: its existing token generator has a fallback but validation requires
the environment variable. Authentication currently accepts any username; this
is a development chat, not a production identity system. Use HTTPS for remote
servers.
