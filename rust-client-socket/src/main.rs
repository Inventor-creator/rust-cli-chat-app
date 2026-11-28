mod network;
mod ui;

use std::{collections::VecDeque, error::Error, time::Duration};

use crossterm::event::{Event, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use futures_util::StreamExt;
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
};

type AppResult<T> = Result<T, Box<dyn Error + Send + Sync>>;
const HISTORY_LIMIT: usize = 2_000;

struct App {
    username: String,
    server: String,
    mode: Screen,
    field: Field,
    password: String,
    confirm: String,
    loading: bool,
    session: Option<network::Session>,
    rooms: Vec<network::Room>,
    selected: usize,
    rooms_loading: bool,
    rooms_error: bool,
    room: Option<network::Room>,
    input: String,
    messages: VecDeque<String>,
    status: String,
    connected: bool,
    scroll: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Screen {
    Login,
    Register,
    Rooms,
    Chat,
}

#[derive(Clone, Copy)]
enum Field {
    Username,
    Password,
    Confirm,
}

impl App {
    fn push(&mut self, message: String) {
        if self.messages.len() == HISTORY_LIMIT {
            self.messages.pop_front();
        }
        self.messages.push_back(message);
    }

    fn key(&mut self, key: KeyEvent, outgoing: Option<&mpsc::Sender<String>>) -> Action {
        if key.kind != KeyEventKind::Press {
            return Action::None;
        }
        if matches!(key.code, KeyCode::Char('c')) && key.modifiers.contains(KeyModifiers::CONTROL) {
            return Action::Quit;
        }
        if self.mode == Screen::Rooms {
            return match key.code {
                KeyCode::Esc => Action::Quit,
                KeyCode::Char('l') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    Action::Logout
                }
                KeyCode::Char('r' | 'R') if !self.rooms_loading => Action::FetchRooms,
                KeyCode::Up | KeyCode::Char('k') => {
                    self.selected = self.selected.saturating_sub(1);
                    Action::None
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.selected = (self.selected + 1).min(self.rooms.len().saturating_sub(1));
                    Action::None
                }
                KeyCode::Enter
                    if !self.rooms_loading && self.rooms.get(self.selected).is_some() =>
                {
                    Action::SelectRoom
                }
                _ => Action::None,
            };
        }
        if self.mode != Screen::Chat {
            if self.loading {
                return Action::None;
            }
            match key.code {
                KeyCode::Esc => return Action::Quit,
                KeyCode::Tab => {
                    self.field = match (self.field, self.mode) {
                        (Field::Username, _) => Field::Password,
                        (Field::Password, Screen::Register) => Field::Confirm,
                        _ => Field::Username,
                    };
                }
                KeyCode::Char('r') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.mode = if self.mode == Screen::Login {
                        Screen::Register
                    } else {
                        Screen::Login
                    };
                    self.field = Field::Username;
                    self.password.clear();
                    self.confirm.clear();
                    self.status.clear();
                }
                KeyCode::Backspace => {
                    self.active_field().pop();
                }
                KeyCode::Enter => {
                    if self.username.trim().is_empty() {
                        self.status = "Enter a username.".into();
                    } else if self.password.is_empty() {
                        self.status = "Enter a password.".into();
                    } else if self.mode == Screen::Register && self.password != self.confirm {
                        self.status = "Passwords do not match.".into();
                    } else {
                        self.loading = true;
                        self.status = "Please wait…".into();
                        return Action::Authenticate;
                    }
                }
                KeyCode::Char(c)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                        && !c.is_control() =>
                {
                    self.active_field().push(c);
                }
                _ => {}
            }
            return Action::None;
        }
        match key.code {
            KeyCode::Esc => return Action::Back,
            KeyCode::Char('r' | 'R')
                if key.modifiers.contains(KeyModifiers::CONTROL) && !self.connected =>
            {
                return Action::RetrySocket;
            }
            KeyCode::Char('l') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return Action::Logout;
            }
            KeyCode::PageUp => self.scroll = self.scroll.saturating_add(5),
            KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(5),
            KeyCode::End => self.scroll = 0,
            KeyCode::Backspace => {
                self.input.pop();
            }
            KeyCode::Enter if !self.input.trim().is_empty() => {
                if self.connected {
                    match outgoing
                        .expect("chat has a sender")
                        .try_send(self.input.clone())
                    {
                        Ok(()) => {
                            self.input.clear();
                            self.scroll = 0;
                        }
                        Err(_) => self.status = "Send queue full; try again shortly".into(),
                    }
                } else {
                    self.status = "Offline — draft kept; reconnecting automatically".into();
                }
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.input.push(c);
            }
            _ => {}
        }
        Action::None
    }

    fn active_field(&mut self) -> &mut String {
        match self.field {
            Field::Username => &mut self.username,
            Field::Password => &mut self.password,
            Field::Confirm => &mut self.confirm,
        }
    }

    fn logout(&mut self, reason: &str) {
        self.mode = Screen::Login;
        self.field = Field::Username;
        self.username.clear();
        self.password.clear();
        self.confirm.clear();
        self.input.clear();
        self.messages.clear();
        self.scroll = 0;
        self.connected = false;
        self.loading = false;
        self.session = None;
        self.rooms.clear();
        self.selected = 0;
        self.rooms_loading = false;
        self.rooms_error = false;
        self.room = None;
        self.status = reason.into();
    }

    fn enter_rooms(&mut self) {
        self.mode = Screen::Rooms;
        self.room = None;
        self.input.clear();
        self.messages.clear();
        self.scroll = 0;
        self.connected = false;
        self.status = "Select a room or press R to refresh.".into();
    }
}

enum Action {
    None,
    Authenticate,
    FetchRooms,
    SelectRoom,
    RetrySocket,
    Back,
    Logout,
    Quit,
}

struct SocketConnection {
    outgoing: mpsc::Sender<String>,
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

async fn close_socket(connection: &mut Option<SocketConnection>) {
    if let Some(mut socket) = connection.take() {
        let _ = socket.stop.send(true);
        if tokio::time::timeout(Duration::from_millis(300), &mut socket.task)
            .await
            .is_err()
        {
            socket.task.abort();
        }
    }
}

fn start_rooms_fetch(
    app: &mut App,
    server: &reqwest::Url,
    client: &reqwest::Client,
    tx: &mpsc::Sender<Result<Vec<network::Room>, network::RoomsError>>,
) -> JoinHandle<()> {
    app.rooms_loading = true;
    app.rooms_error = false;
    app.status = "Loading your chatrooms…".into();
    let session = app
        .session
        .as_ref()
        .expect("authenticated rooms screen")
        .clone();
    let server = server.clone();
    let client = client.clone();
    let tx = tx.clone();
    tokio::spawn(async move {
        let result = network::fetch_rooms(&client, &server, &session).await;
        let _ = tx.send(result).await;
    })
}

fn start_socket(
    app: &mut App,
    server: &reqwest::Url,
    updates: &mpsc::Sender<network::Update>,
) -> SocketConnection {
    let (outgoing, rx) = mpsc::channel(32);
    let (stop, stop_rx) = watch::channel(false);
    let session = app.session.as_ref().expect("authenticated chat").clone();
    let room = app.room.as_ref().expect("selected room").clone();
    let task = tokio::spawn(network::run(
        server.clone(),
        session,
        room,
        rx,
        updates.clone(),
        stop_rx,
    ));
    app.status = "Connecting…".into();
    app.connected = false;
    SocketConnection {
        outgoing,
        stop,
        task,
    }
}

#[tokio::main]
async fn main() -> AppResult<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!(
            "Usage: rust-server-socket [http://127.0.0.1:3000]\n\nSet SERVER_URL in .env in the current directory, or in the environment.\nAn explicit URL argument takes precedence.\n\nCtrl-R switches login/register • Tab changes field • Enter submits\nRooms: ↑/↓ select • Enter open • R refresh • Ctrl-L logout\nChat: Enter sends • PgUp/PgDn scroll • End latest • Esc rooms • Ctrl-R retry • Ctrl-L logout"
        );
        return Ok(());
    }
    // Load only from the process working directory, not the executable's directory
    // or a parent that might contain the backend's .env and signing key.
    match dotenvy::from_path(".env") {
        Ok(_) => {}
        Err(dotenvy::Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    // dotenvy does not replace variables already present in the environment.
    let configured = std::env::var("SERVER_URL").ok();
    let server = network::server_url(server_setting(
        args.first().map(String::as_str),
        configured.as_deref(),
    ))?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()?;
    let mut app = App {
        username: String::new(),
        server: server.as_str().trim_end_matches('/').to_string(),
        mode: Screen::Login,
        field: Field::Username,
        password: String::new(),
        confirm: String::new(),
        loading: false,
        session: None,
        rooms: Vec::new(),
        selected: 0,
        rooms_loading: false,
        rooms_error: false,
        room: None,
        input: String::new(),
        messages: VecDeque::new(),
        status: "Log in to join the chat.".into(),
        connected: false,
        scroll: 0,
    };
    let (auth_tx, mut auth_rx) = mpsc::channel(1);
    let (rooms_tx, mut rooms_rx) = mpsc::channel(1);
    let mut rooms_task: Option<JoinHandle<()>> = None;
    let (mut incoming_tx, mut incoming) = mpsc::channel(128);
    let mut socket: Option<SocketConnection> = None;
    let mut terminal = ratatui::init();
    let result = async {
        let mut events = EventStream::new();
        loop {
            terminal.draw(|frame| ui::draw(frame, &mut app))?;
            let time_left = app.session.as_ref().map(|session| {
                network::remaining(session.expires_at).unwrap_or_default()
            });
            tokio::select! {
                event = events.next() => match event {
                    Some(Ok(Event::Key(key))) => match app.key(key, socket.as_ref().map(|s| &s.outgoing)) {
                        Action::Quit => break,
                        Action::Logout => {
                            close_socket(&mut socket).await;
                            if let Some(task) = rooms_task.take() { task.abort(); }
                            while rooms_rx.try_recv().is_ok() {}
                            (incoming_tx, incoming) = mpsc::channel(128);
                            app.logout("Logged out. Log in again.");
                        }
                        Action::Authenticate => {
                            let tx = auth_tx.clone();
                            let server = server.clone();
                            let client = client.clone();
                            let username = app.username.trim().to_string();
                            app.username = username.clone();
                            let password = std::mem::take(&mut app.password);
                            app.confirm.clear();
                            let mode = if app.mode == Screen::Register { network::AuthMode::Register } else { network::AuthMode::Login };
                            tokio::spawn(async move {
                                let result = network::authenticate(&client, &server, mode, &username, &password).await;
                                let _ = tx.send(result).await;
                            });
                        }
                        Action::FetchRooms => {
                            if let Some(task) = rooms_task.take() { task.abort(); }
                            rooms_task = Some(start_rooms_fetch(&mut app, &server, &client, &rooms_tx));
                        }
                        Action::SelectRoom => {
                            app.room = app.rooms.get(app.selected).cloned();
                            app.mode = Screen::Chat;
                            app.messages.clear();
                            app.input.clear();
                            app.scroll = 0;
                            socket = Some(start_socket(&mut app, &server, &incoming_tx));
                        }
                        Action::RetrySocket => {
                            close_socket(&mut socket).await;
                            (incoming_tx, incoming) = mpsc::channel(128);
                            socket = Some(start_socket(&mut app, &server, &incoming_tx));
                        }
                        Action::Back => {
                            close_socket(&mut socket).await;
                            (incoming_tx, incoming) = mpsc::channel(128);
                            app.enter_rooms();
                        }
                        Action::None => {}
                    },
                    Some(Err(error)) => return Err(error.into()),
                    None => break,
                    _ => {}
                },
                result = auth_rx.recv(), if app.loading => {
                    app.loading = false;
                    match result {
                        Some(Ok(session)) => {
                            app.session = Some(session);
                            app.mode = Screen::Rooms;
                            app.rooms.clear();
                            rooms_task = Some(start_rooms_fetch(&mut app, &server, &client, &rooms_tx));
                        }
                        Some(Err(error)) => app.status = error,
                        None => app.status = "Authentication interrupted. Try again.".into(),
                    }
                }
                result = rooms_rx.recv(), if app.rooms_loading => {
                    rooms_task = None;
                    app.rooms_loading = false;
                    match result {
                        Some(Ok(rooms)) => {
                            app.rooms_error = false;
                            app.rooms = rooms;
                            app.selected = app.selected.min(app.rooms.len().saturating_sub(1));
                            app.status = if app.rooms.is_empty() {
                                "No chatrooms yet. Ask someone to add you, then press R to refresh.".into()
                            } else { format!("{} chatroom(s) • Enter to open", app.rooms.len()) };
                        }
                        Some(Err(network::RoomsError::Expired)) => {
                            app.logout("Session expired or invalid. Please log in again.");
                        }
                        Some(Err(network::RoomsError::Failed(error))) => {
                            app.rooms_error = true;
                            app.status = error;
                        }
                        None => {
                            app.rooms_error = true;
                            app.status = "Room loading stopped. Press R to retry.".into();
                        }
                    }
                }
                event = incoming.recv() => match event {
                    Some(network::Update::Status { connected, text }) => {
                        if app.mode == Screen::Chat {
                            app.connected = connected;
                            app.status = text;
                        }
                    }
                    Some(network::Update::Message(text)) if app.mode == Screen::Chat => app.push(text),
                    Some(network::Update::Expired) if app.mode == Screen::Chat => {
                        close_socket(&mut socket).await;
                        (incoming_tx, incoming) = mpsc::channel(128);
                        app.logout("Session expired. Please log in again.");
                    }
                    None => break,
                    _ => {}
                },
                _ = tokio::time::sleep(time_left.unwrap_or(Duration::MAX)), if time_left.is_some() => {
                    close_socket(&mut socket).await;
                    if let Some(task) = rooms_task.take() { task.abort(); }
                    while rooms_rx.try_recv().is_ok() {}
                    (incoming_tx, incoming) = mpsc::channel(128);
                    app.logout("Session expired. Please log in again.");
                }
            }
        }
        Ok::<(), Box<dyn Error + Send + Sync>>(())
    }
    .await;
    close_socket(&mut socket).await;
    if let Some(task) = rooms_task {
        task.abort();
    }
    ratatui::restore();
    result
}

fn server_setting<'a>(argument: Option<&'a str>, configured: Option<&'a str>) -> &'a str {
    argument.or(configured).unwrap_or("http://127.0.0.1:3000")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auth_app() -> App {
        App {
            username: String::new(),
            server: "http://127.0.0.1:3000".into(),
            mode: Screen::Login,
            field: Field::Username,
            password: String::new(),
            confirm: String::new(),
            loading: false,
            session: None,
            rooms: Vec::new(),
            selected: 0,
            rooms_loading: false,
            rooms_error: false,
            room: None,
            input: String::new(),
            messages: VecDeque::new(),
            status: String::new(),
            connected: false,
            scroll: 0,
        }
    }

    fn press(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn registration_requires_confirmation_and_logout_clears_chat() {
        let mut app = auth_app();
        assert!(matches!(
            app.key(press(KeyCode::Enter, KeyModifiers::NONE), None),
            Action::None
        ));
        assert_eq!(app.status, "Enter a username.");
        app.key(press(KeyCode::Char('r'), KeyModifiers::CONTROL), None);
        app.username = "alice".into();
        app.password = "secret".into();
        app.confirm = "different".into();
        assert!(matches!(
            app.key(press(KeyCode::Enter, KeyModifiers::NONE), None),
            Action::None
        ));
        assert_eq!(app.status, "Passwords do not match.");
        app.confirm = "secret".into();
        assert!(matches!(
            app.key(press(KeyCode::Enter, KeyModifiers::NONE), None),
            Action::Authenticate
        ));
        assert!(app.loading);
        app.mode = Screen::Chat;
        app.messages.push_back("private message".into());
        app.input = "draft".into();
        app.logout("Logged out.");
        assert!(app.messages.is_empty());
        assert!(app.input.is_empty());
        assert!(app.password.is_empty());
        assert_eq!(app.mode, Screen::Login);
    }

    #[test]
    fn command_line_url_overrides_server_url_setting() {
        assert_eq!(
            server_setting(Some("http://localhost:4000"), Some("http://localhost:3000")),
            "http://localhost:4000"
        );
        assert_eq!(
            server_setting(None, Some("http://localhost:3000")),
            "http://localhost:3000"
        );
        assert_eq!(server_setting(None, None), "http://127.0.0.1:3000");
    }

    #[test]
    fn room_navigation_keeps_membership_and_requires_selection() {
        let mut app = auth_app();
        app.mode = Screen::Rooms;
        assert!(matches!(
            app.key(press(KeyCode::Enter, KeyModifiers::NONE), None),
            Action::None
        ));
        app.rooms = vec![
            network::Room {
                id: uuid::Uuid::nil(),
                name: "One".into(),
            },
            network::Room {
                id: uuid::Uuid::max(),
                name: "Two".into(),
            },
        ];
        app.key(press(KeyCode::Down, KeyModifiers::NONE), None);
        assert_eq!(app.selected, 1);
        assert!(matches!(
            app.key(press(KeyCode::Enter, KeyModifiers::NONE), None),
            Action::SelectRoom
        ));
        app.room = app.rooms.get(app.selected).cloned();
        app.mode = Screen::Chat;
        assert!(matches!(
            app.key(press(KeyCode::Esc, KeyModifiers::NONE), None),
            Action::Back
        ));
        app.enter_rooms();
        assert_eq!(app.rooms.len(), 2);
        assert_eq!(app.selected, 1);
        assert!(app.room.is_none());
    }
}
