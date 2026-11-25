mod network;
mod ui;

use std::{collections::VecDeque, error::Error};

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
            KeyCode::Esc => return Action::Quit,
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
        self.status = reason.into();
    }
}

enum Action {
    None,
    Authenticate,
    Logout,
    Quit,
}

#[tokio::main]
async fn main() -> AppResult<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!(
            "Usage: cargo run -- [http://127.0.0.1:3000]\n\nCtrl-R switches login/register • Tab changes field • Enter submits\nChat: Enter sends • PgUp/PgDn scroll • End latest • Ctrl-L logs out • Esc/Ctrl-C quits"
        );
        return Ok(());
    }
    let server = args
        .first()
        .map(String::as_str)
        .unwrap_or("http://127.0.0.1:3000");
    let server = network::server_url(server)?;
    let mut app = App {
        username: String::new(),
        server: server.to_string(),
        mode: Screen::Login,
        field: Field::Username,
        password: String::new(),
        confirm: String::new(),
        loading: false,
        input: String::new(),
        messages: VecDeque::new(),
        status: "Log in to join the chat.".into(),
        connected: false,
        scroll: 0,
    };
    let (auth_tx, mut auth_rx) = mpsc::channel(1);
    let (mut incoming_tx, mut incoming) = mpsc::channel(128);
    let mut outgoing: Option<mpsc::Sender<String>> = None;
    let mut socket_task: Option<JoinHandle<()>> = None;
    let mut logout_tx: Option<watch::Sender<bool>> = None;
    let mut terminal = ratatui::init();
    let result = async {
        let mut events = EventStream::new();
        loop {
            terminal.draw(|frame| ui::draw(frame, &mut app))?;
            tokio::select! {
                event = events.next() => match event {
                    Some(Ok(Event::Key(key))) => match app.key(key, outgoing.as_ref()) {
                        Action::Quit => break,
                        Action::Logout => {
                            if let Some(tx) = logout_tx.take() { let _ = tx.send(true); }
                            socket_task.take();
                            outgoing = None;
                            (incoming_tx, incoming) = mpsc::channel(128);
                            app.logout("Logged out. Log in to reconnect.");
                        }
                        Action::Authenticate => {
                            let tx = auth_tx.clone();
                            let server = server.clone();
                            let username = app.username.trim().to_string();
                            app.username = username.clone();
                            let password = std::mem::take(&mut app.password);
                            app.confirm.clear();
                            let mode = if app.mode == Screen::Register { network::AuthMode::Register } else { network::AuthMode::Login };
                            tokio::spawn(async move {
                                let result = network::authenticate(&server, mode, &username, &password).await;
                                let _ = tx.send(result).await;
                            });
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
                            app.mode = Screen::Chat;
                            app.status = "Connecting…".into();
                            let (tx, rx) = mpsc::channel(32);
                            let (stop_tx, stop_rx) = watch::channel(false);
                            socket_task = Some(tokio::spawn(network::run(server.clone(), session, rx, incoming_tx.clone(), stop_rx)));
                            outgoing = Some(tx);
                            logout_tx = Some(stop_tx);
                        }
                        Some(Err(error)) => app.status = error,
                        None => app.status = "Authentication interrupted. Try again.".into(),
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
                        if let Some(tx) = logout_tx.take() { let _ = tx.send(true); }
                        socket_task.take();
                        outgoing = None;
                        (incoming_tx, incoming) = mpsc::channel(128);
                        app.logout("Session expired. Please log in again.");
                    }
                    None => break,
                    _ => {}
                },
            }
        }
        Ok::<(), Box<dyn Error + Send + Sync>>(())
    }
    .await;
    if let Some(tx) = logout_tx {
        let _ = tx.send(true);
    }
    if let Some(task) = socket_task {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(1), task).await;
    }
    ratatui::restore();
    result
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
}
