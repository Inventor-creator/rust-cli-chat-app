# Axum terminal chat

Ratatui frontend for `../axum-proj`. Message history sits above a fixed bottom
chatbox. Messages are shown when broadcast back by the server.

Start the server in one terminal:

```sh
cd axum-proj
SECRET=local-development-secret cargo run
```

Start a client in another terminal (repeat to chat with another account):

```sh
cd rust-client-socket
cargo run
# Optional server URL:
0.0.1:3000
```

Log in with an existing account, or press Ctrl-R to switch to registration.
Tab moves between fields; Enter submits. Registration requires a matching
password confirmation. A successful login or registration opens the chat.
In chat, use Enter to send, Backspace to edit, PgUp/PgDn to scroll, End to
return to the latest message, Ctrl-L to log out, and Esc or Ctrl-C to exit.
The client reconnects every three seconds when offline and keeps unsent
drafts. An expired session returns to login. History is in memory only (2,000
messages); the server does not persist or replay messages.

The client posts JSON `{ "username": "...", "password": "..." }` to
`/auth/login` or `/auth/register`. Both return a plain-text raw JWT (valid for
one hour), which the client sends in the WebSocket `Authorization` header at
`/get_socket/`. The token and password remain in process memory only, and
logging out closes the socket and clears authentication state. The backend
requires `DATABASE_URL` (PostgreSQL with `users` and `users_passes` tables)
and `SECRET` in `axum-proj/.env` or the environment. Set `SECRET` explicitly:
token validation requires it. Use HTTPS for remote servers.
