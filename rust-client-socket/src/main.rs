mod network;
mod ui;

use std::{collections::VecDeque, error::Error};

use crossterm::event::{Event, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use futures_util::StreamExt;
use tokio::sync::mpsc;

type AppResult<T> = Result<T, Box<dyn Error + Send + Sync>>;
const HISTORY_LIMIT: usize = 2_000;

struct App {
    username: String,
    server: String,
    input: String,
    messages: VecDeque<String>,
    status: String,
    connected: bool,
    scroll: u16,
}

impl App {
    fn push(&mut self, message: String) {
        if self.messages.len() == HISTORY_LIMIT {
            self.messages.pop_front();
        }
        self.messages.push_back(message);
    }

    fn key(&mut self, key: KeyEvent, outgoing: &mpsc::Sender<String>) -> bool {
        if key.kind != KeyEventKind::Press {
            return false;
        }
        match key.code {
            KeyCode::Esc => return true,
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return true,
            KeyCode::PageUp => self.scroll = self.scroll.saturating_add(5),
            KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(5),
            KeyCode::End => self.scroll = 0,
            KeyCode::Backspace => {
                self.input.pop();
            }
            KeyCode::Enter if !self.input.trim().is_empty() => {
                if self.connected {
                    match outgoing.try_send(self.input.clone()) {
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
        false
    }
}

#[tokio::main]
async fn main() -> AppResult<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!(
            "Usage: cargo run -- [username] [http://127.0.0.1:3000]\n\nEnter sends • PgUp/PgDn scroll • End latest • Esc/Ctrl-C quits"
        );
        return Ok(());
    }
    let username = args.first().cloned().unwrap_or_else(|| "guest".into());
    if username.trim().is_empty() || username.chars().any(char::is_control) {
        return Err("Username must be nonempty and contain no control characters".into());
    }
    let server = args
        .get(1)
        .map(String::as_str)
        .unwrap_or("http://0.0.0.0:3000");
    let server = network::server_url(server)?;
    let mut app = App {
        username: username.clone(),
        server: server.to_string(),
        input: String::new(),
        messages: VecDeque::new(),
        status: "Connecting…".into(),
        connected: false,
        scroll: 0,
    };
    let (outgoing, outgoing_rx) = mpsc::channel(32);
    let (incoming_tx, mut incoming) = mpsc::channel(128);
    let task = tokio::spawn(network::run(server, username, outgoing_rx, incoming_tx));
    let mut terminal = ratatui::init();
    let result = async {
        let mut events = EventStream::new();
        loop {
            terminal.draw(|frame| ui::draw(frame, &mut app))?;
            tokio::select! {
                event = events.next() => match event {
                    Some(Ok(Event::Key(key))) if app.key(key, &outgoing) => break,
                    Some(Err(error)) => return Err(error.into()),
                    None => break,
                    _ => {}
                },
                event = incoming.recv() => match event {
                    Some(network::Update::Status { connected, text }) => {
                        app.connected = connected;
                        app.status = text;
                    }
                    Some(network::Update::Message(text)) => app.push(text),
                    None => break,
                },
            }
        }
        Ok::<(), Box<dyn Error + Send + Sync>>(())
    }
    .await;
    task.abort();
    ratatui::restore();
    result
}
