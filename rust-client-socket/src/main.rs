mod network;
mod ui;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    error::Error,
    time::Duration,
};

use crossterm::event::{Event, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use futures_util::StreamExt;
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
};

type AppResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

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
    room_search: String,
    searching_rooms: bool,
    room: Option<network::Room>,
    input: String,
    messages: VecDeque<String>,
    status: String,
    connected: bool,
    scroll: usize,
    viewport: Viewport,
    room_messages: HashMap<uuid::Uuid, VecDeque<String>>,
    history: HashMap<uuid::Uuid, HistoryState>,
    menu: Option<Menu>,
}

struct HistoryState {
    cursor: Option<uuid::Uuid>,
    page: i64,
    exhausted: bool,
    loading: bool,
    requested: bool,
    error: Option<String>,
    seen: HashSet<uuid::Uuid>,
    unread: usize,
}

impl Default for HistoryState {
    fn default() -> Self {
        Self {
            cursor: None,
            page: 0,
            exhausted: false,
            loading: false,
            requested: true,
            error: None,
            seen: HashSet::new(),
            unread: 0,
        }
    }
}

struct HistoryLoad {
    room_id: uuid::Uuid,
    task: JoinHandle<Result<Vec<network::HistoryMessage>, network::RoomsError>>,
}

#[derive(Default)]
struct Viewport {
    width: usize,
    height: usize,
    max_scroll: usize,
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
    fn unread(&self) -> usize {
        self.room
            .as_ref()
            .and_then(|room| self.history.get(&room.id))
            .map_or(0, |history| history.unread)
    }

    fn clear_unread(&mut self) {
        if let Some(history) = self
            .room
            .as_ref()
            .and_then(|room| self.history.get_mut(&room.id))
        {
            history.unread = 0;
        }
    }

    fn receive_live(&mut self, message: String) {
        if self.mode != Screen::Chat || self.room.is_none() {
            return;
        }
        let was_at_bottom = self.scroll == 0;
        // The current live protocol has no message IDs. Do not deduplicate by
        // text: two identical messages may both be legitimate sends.
        let own = message.starts_with(&format!("{}: ", self.username));
        let is_chat = message.split_once(": ").is_some();
        if was_at_bottom {
            self.clear_unread();
        } else if !own && is_chat {
            let room_id = self.room.as_ref().expect("active room").id;
            let history = self.history.entry(room_id).or_default();
            history.unread = history.unread.saturating_add(1);
        }
        self.push(message);
    }

    fn scroll_down(&mut self, lines: usize) {
        self.scroll = self.scroll.saturating_sub(lines);
        if self.scroll == 0 {
            self.clear_unread();
        }
    }

    fn push(&mut self, message: String) {
        // scroll is the rendered-line distance from the bottom. Add the new
        // message's height only while reading scrollback to keep its anchor.
        if self.scroll > 0 {
            self.scroll = self.scroll.saturating_add(
                ui::message_lines(&message, &self.username, self.viewport.width.max(1)).len(),
            );
        }
        self.messages.push_back(message);
    }

    fn key(&mut self, key: KeyEvent, outgoing: Option<&mpsc::Sender<String>>) -> Action {
        if key.kind != KeyEventKind::Press {
            return Action::None;
        }
        if menu_shortcut(key) {
            if self.menu.is_some() {
                self.menu = None;
            } else {
                self.menu = Some(Menu {
                    entries: self.commands(),
                    selected: 0,
                });
            }
            return Action::None;
        }
        if matches!(key.code, KeyCode::Char('c')) && key.modifiers.contains(KeyModifiers::CONTROL) {
            return Action::Quit;
        }
        if self.menu.is_some() {
            return self.menu_key(key);
        }
        if self.mode == Screen::Rooms {
            if self.searching_rooms {
                match key.code {
                    KeyCode::Esc | KeyCode::Enter => self.searching_rooms = false,
                    KeyCode::Backspace => {
                        self.room_search.pop();
                        self.selected = 0;
                    }
                    KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        return self.activate(Action::ClearSearch);
                    }
                    KeyCode::Char(c)
                        if !key
                            .modifiers
                            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                            && !c.is_control() =>
                    {
                        self.room_search.push(c);
                        self.selected = 0;
                    }
                    _ => {}
                }
                return Action::None;
            }
            return match key.code {
                KeyCode::Esc => Action::Quit,
                KeyCode::Char('l') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    Action::Logout
                }
                KeyCode::Char('r' | 'R') if !self.rooms_loading => Action::FetchRooms,
                KeyCode::Char('/') => self.activate(Action::SearchRooms),
                KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.activate(Action::ClearSearch)
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    self.selected = self.selected.saturating_sub(1);
                    Action::None
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.selected =
                        (self.selected + 1).min(self.visible_rooms().len().saturating_sub(1));
                    Action::None
                }
                KeyCode::Enter if !self.rooms_loading && self.selected_room().is_some() => {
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
                    return self.activate(Action::SwitchAuth);
                }
                KeyCode::Backspace => {
                    self.active_field().pop();
                }
                KeyCode::Enter => return self.activate(Action::Authenticate),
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
            KeyCode::Char('u' | 'U') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return self.activate(Action::ScrollUp);
            }
            KeyCode::Char('d' | 'D') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return self.activate(Action::ScrollDown);
            }
            KeyCode::PageUp => self.scroll_up(5),
            KeyCode::PageDown => self.scroll_down(5),
            KeyCode::End => self.scroll_down(usize::MAX),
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

    fn visible_rooms(&self) -> Vec<usize> {
        let search = self.room_search.to_lowercase();
        self.rooms
            .iter()
            .enumerate()
            .filter(|(_, room)| room.name.to_lowercase().contains(&search))
            .map(|(index, _)| index)
            .collect()
    }

    fn selected_room(&self) -> Option<&network::Room> {
        let index = *self.visible_rooms().get(self.selected)?;
        self.rooms.get(index)
    }

    fn commands(&self) -> Vec<MenuEntry> {
        let mut entries = match self.mode {
            Screen::Login => {
                let mut commands = Vec::new();
                if !self.loading {
                    commands.push(MenuEntry::new("Log in", "Enter", Action::Authenticate));
                    commands.push(MenuEntry::new("Register", "Ctrl-R", Action::SwitchAuth));
                }
                commands
            }
            Screen::Register => {
                let mut commands = Vec::new();
                if !self.loading {
                    commands.push(MenuEntry::new("Register", "Enter", Action::Authenticate));
                    commands.push(MenuEntry::new(
                        "Back to login",
                        "Ctrl-R",
                        Action::SwitchAuth,
                    ));
                }
                commands
            }
            Screen::Rooms => {
                let mut commands = vec![if self.searching_rooms {
                    MenuEntry::new("Finish search", "Enter / Esc", Action::FinishSearch)
                } else {
                    MenuEntry::new("Search for chatroom", "/", Action::SearchRooms)
                }];
                if !self.room_search.is_empty() {
                    commands.push(MenuEntry::new(
                        "Clear search",
                        "Ctrl-U",
                        Action::ClearSearch,
                    ));
                }
                if !self.rooms_loading {
                    if self.selected_room().is_some() {
                        commands.push(MenuEntry::new(
                            "Open selected room",
                            "Enter",
                            Action::SelectRoom,
                        ));
                    }
                    commands.push(MenuEntry::new("Refresh chatrooms", "R", Action::FetchRooms));
                }
                commands.push(MenuEntry::new("Log out", "Ctrl-L", Action::Logout));
                commands
            }
            Screen::Chat => {
                let mut commands = vec![MenuEntry::new("Back to chatrooms", "Esc", Action::Back)];
                if !self.connected {
                    commands.push(MenuEntry::new(
                        "Retry connection",
                        "Ctrl-R",
                        Action::RetrySocket,
                    ));
                }
                commands.push(MenuEntry::new("Log out", "Ctrl-L", Action::Logout));
                commands.push(MenuEntry::new("Scroll up", "Ctrl+U", Action::ScrollUp));
                commands.push(MenuEntry::new("Scroll down", "Ctrl+D", Action::ScrollDown));
                commands
            }
        };
        entries.push(MenuEntry::new("Quit", "Ctrl-C", Action::Quit));
        entries
    }

    fn menu_key(&mut self, key: KeyEvent) -> Action {
        let menu = self.menu.as_mut().expect("menu is open");
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => menu.selected = menu.selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                menu.selected = (menu.selected + 1).min(menu.entries.len().saturating_sub(1));
            }
            KeyCode::Esc => self.menu = None,
            KeyCode::Enter => {
                let action = menu.entries.get(menu.selected).map(|entry| entry.action);
                if let Some(action) = action
                    && self.commands().iter().any(|entry| entry.action == action)
                {
                    self.menu = None;
                    return self.activate(action);
                }
            }
            _ => {}
        }
        Action::None
    }

    fn activate(&mut self, action: Action) -> Action {
        match action {
            Action::ScrollUp if self.mode == Screen::Chat => {
                self.scroll_up((self.viewport.height / 2).max(1));
                Action::None
            }
            Action::ScrollDown if self.mode == Screen::Chat => {
                self.scroll_down((self.viewport.height / 2).max(1));
                Action::None
            }
            Action::Authenticate
                if !self.loading && matches!(self.mode, Screen::Login | Screen::Register) =>
            {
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
                Action::None
            }
            Action::SwitchAuth
                if !self.loading && matches!(self.mode, Screen::Login | Screen::Register) =>
            {
                self.mode = if self.mode == Screen::Login {
                    Screen::Register
                } else {
                    Screen::Login
                };
                self.field = Field::Username;
                self.password.clear();
                self.confirm.clear();
                self.status.clear();
                Action::None
            }
            Action::SearchRooms if self.mode == Screen::Rooms => {
                self.searching_rooms = true;
                Action::None
            }
            Action::FinishSearch if self.mode == Screen::Rooms && self.searching_rooms => {
                self.searching_rooms = false;
                Action::None
            }
            Action::ClearSearch if self.mode == Screen::Rooms && !self.room_search.is_empty() => {
                self.room_search.clear();
                self.searching_rooms = false;
                self.selected = 0;
                Action::None
            }
            Action::FetchRooms if self.mode == Screen::Rooms && self.rooms_loading => Action::None,
            Action::SelectRoom
                if self.mode == Screen::Rooms
                    && (self.rooms_loading || self.selected_room().is_none()) =>
            {
                Action::None
            }
            Action::RetrySocket if self.mode != Screen::Chat || self.connected => Action::None,
            Action::Back if self.mode != Screen::Chat => Action::None,
            Action::Logout if !matches!(self.mode, Screen::Rooms | Screen::Chat) => Action::None,
            Action::Quit
            | Action::Back
            | Action::Logout
            | Action::FetchRooms
            | Action::SelectRoom
            | Action::RetrySocket => action,
            _ => Action::None,
        }
    }

    fn active_field(&mut self) -> &mut String {
        match self.field {
            Field::Username => &mut self.username,
            Field::Password => &mut self.password,
            Field::Confirm => &mut self.confirm,
        }
    }

    fn scroll_up(&mut self, lines: usize) {
        self.scroll = self
            .scroll
            .saturating_add(lines)
            .min(self.viewport.max_scroll);
        if self.scroll == self.viewport.max_scroll
            && let Some(room) = &self.room
        {
            let history = self.history.entry(room.id).or_default();
            if !history.loading && !history.exhausted {
                history.requested = true;
            }
        }
    }

    fn merge_history(&mut self, room_id: uuid::Uuid, messages: Vec<network::HistoryMessage>) {
        if self.mode != Screen::Chat || self.room.as_ref().map(|r| r.id) != Some(room_id) {
            return;
        }
        if messages
            .iter()
            .any(|message| message.chatroom_id != room_id)
        {
            let history = self.history.entry(room_id).or_default();
            history.loading = false;
            history.error = Some("History response contains another room's messages".into());
            return;
        }
        let history = self.history.entry(room_id).or_default();
        let next_cursor = messages.last().map(|message| message.id);
        history.exhausted = messages.len() < 50 || next_cursor == history.cursor;
        if next_cursor.is_some() {
            history.cursor = next_cursor;
        }
        history.page += 1;
        history.loading = false;
        history.requested = false;
        history.error = None;
        // Server order is newest-first. Repeated push_front gives chronological
        // order, before live messages that arrived during the HTTP request.
        // Distance from bottom stays unchanged: prepending preserves the viewport.
        for message in messages {
            if history.seen.insert(message.id) {
                let text = format!("{}: {}", message.username, message.content);
                self.messages
                    .push_front(text.chars().filter(|c| !c.is_control()).collect());
            }
        }
    }

    fn open_selected_room(&mut self) {
        self.room = self.selected_room().cloned();
        self.messages = self
            .room
            .as_ref()
            .and_then(|room| self.room_messages.remove(&room.id))
            .unwrap_or_default();
        self.mode = Screen::Chat;
        self.menu = None;
        self.searching_rooms = false;
        self.input.clear();
        self.scroll = 0;
        self.clear_unread();
        self.viewport = Viewport::default();
    }

    fn logout(&mut self, reason: &str) {
        self.mode = Screen::Login;
        self.field = Field::Username;
        self.username.clear();
        self.password.clear();
        self.confirm.clear();
        self.input.clear();
        self.messages.clear();
        self.room_messages.clear();
        self.history.clear();
        self.viewport = Viewport::default();
        self.scroll = 0;
        self.connected = false;
        self.loading = false;
        self.session = None;
        self.rooms.clear();
        self.selected = 0;
        self.rooms_loading = false;
        self.rooms_error = false;
        self.room_search.clear();
        self.searching_rooms = false;
        self.room = None;
        self.menu = None;
        self.status = reason.into();
    }

    fn enter_rooms(&mut self) {
        self.clear_unread();
        self.mode = Screen::Rooms;
        if let Some(room) = self.room.take() {
            self.room_messages
                .insert(room.id, std::mem::take(&mut self.messages));
        }
        self.input.clear();
        self.messages.clear();
        self.scroll = 0;
        self.connected = false;
        self.menu = None;
        self.status = "Select a room or press R to refresh.".into();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    None,
    Authenticate,
    SwitchAuth,
    SearchRooms,
    FinishSearch,
    ClearSearch,
    FetchRooms,
    SelectRoom,
    RetrySocket,
    ScrollUp,
    ScrollDown,
    Back,
    Logout,
    Quit,
}

#[derive(Clone)]
struct MenuEntry {
    label: &'static str,
    shortcut: &'static str,
    action: Action,
}

impl MenuEntry {
    fn new(label: &'static str, shortcut: &'static str, action: Action) -> Self {
        Self {
            label,
            shortcut,
            action,
        }
    }
}

struct Menu {
    entries: Vec<MenuEntry>,
    selected: usize,
}

fn menu_shortcut(key: KeyEvent) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('p' | 'P' | ':' | ';'))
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
            "Usage: rust-server-socket [http://127.0.0.1:3000]\n\nSet SERVER_URL in .env in the current directory, or in the environment.\nAn explicit URL argument takes precedence.\n\nCtrl+: or Ctrl-P opens the action menu on every screen.\nCtrl-R switches login/register • Tab changes field • Enter submits\nRooms: ↑/↓ select • Enter open • / search • R refresh • Ctrl-L logout\nChat: Enter sends • PgUp/PgDn scroll • End latest • Esc rooms • Ctrl-R retry • Ctrl-L logout"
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
        room_search: String::new(),
        searching_rooms: false,
        room: None,
        input: String::new(),
        messages: VecDeque::new(),
        status: "Log in to join the chat.".into(),
        connected: false,
        scroll: 0,
        viewport: Viewport::default(),
        room_messages: HashMap::new(),
        history: HashMap::new(),
        menu: None,
    };
    let (auth_tx, mut auth_rx) = mpsc::channel(1);
    let (rooms_tx, mut rooms_rx) = mpsc::channel(1);
    let mut rooms_task: Option<JoinHandle<()>> = None;
    let (mut incoming_tx, mut incoming) = mpsc::channel(128);
    let mut socket: Option<SocketConnection> = None;
    let mut history_load: Option<HistoryLoad> = None;
    let mut terminal = ratatui::init();
    let result = async {
        let mut events = EventStream::new();
        loop {
            let active_room = (app.mode == Screen::Chat).then(|| app.room.as_ref().map(|r| r.id)).flatten();
            if history_load.as_ref().is_some_and(|load| Some(load.room_id) != active_room) {
                let load = history_load.take().expect("pending history");
                load.task.abort();
                if let Some(history) = app.history.get_mut(&load.room_id) {
                    history.loading = false;
                    history.requested = true;
                }
            }
            if history_load.is_none()
                && let (Some(room_id), Some(session)) = (active_room, app.session.as_ref())
            {
                let history = app.history.entry(room_id).or_default();
                if history.requested && !history.exhausted && !history.loading {
                    history.loading = true;
                    history.requested = false;
                    history.error = None;
                    let (client, server, session) = (client.clone(), server.clone(), session.clone());
                    let (cursor, page) = (history.cursor, history.page);
                    history_load = Some(HistoryLoad {
                        room_id,
                        task: tokio::spawn(async move {
                            network::fetch_history(&client, &server, &session, room_id, cursor, page).await
                        }),
                    });
                }
            }
            terminal.draw(|frame| ui::draw(frame, &mut app))?;
            let time_left = app.session.as_ref().map(|session| {
                network::remaining(session.expires_at).unwrap_or_default()
            });
            tokio::select! {
                result = async { (&mut history_load.as_mut().expect("history request").task).await }, if history_load.is_some() => {
                    let load = history_load.take().expect("completed history");
                    match result {
                        Ok(Ok(messages)) => app.merge_history(load.room_id, messages),
                        Ok(Err(network::RoomsError::Expired)) => {
                            close_socket(&mut socket).await;
                            (incoming_tx, incoming) = mpsc::channel(128);
                            app.logout("Session expired. Please log in again.");
                        }
                        result => {
                            let history = app.history.entry(load.room_id).or_default();
                            history.loading = false;
                            history.error = Some(match result {
                                Ok(Err(network::RoomsError::Failed(error))) => error,
                                _ => "History load interrupted • Ctrl+U at top to retry".into(),
                            });
                        }
                    }
                }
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
                            app.open_selected_room();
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
                        Action::None | Action::SwitchAuth | Action::SearchRooms | Action::FinishSearch | Action::ClearSearch | Action::ScrollUp | Action::ScrollDown => {}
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
                            app.menu = None;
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
                            app.selected = app.selected.min(app.visible_rooms().len().saturating_sub(1));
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
                    Some(network::Update::Message(text)) if app.mode == Screen::Chat => app.receive_live(text),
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
    if let Some(load) = history_load {
        load.task.abort();
    }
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
            room_search: String::new(),
            searching_rooms: false,
            room: None,
            input: String::new(),
            messages: VecDeque::new(),
            status: String::new(),
            connected: false,
            scroll: 0,
            viewport: Viewport::default(),
            room_messages: HashMap::new(),
            history: HashMap::new(),
            menu: None,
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

    fn open_menu(app: &mut App) {
        assert_eq!(
            app.key(press(KeyCode::Char('p'), KeyModifiers::CONTROL), None),
            Action::None
        );
        assert!(app.menu.is_some());
    }

    #[test]
    fn login_and_registration_menu_use_existing_validation_and_navigation() {
        let mut app = auth_app();
        open_menu(&mut app);
        assert_eq!(
            app.key(press(KeyCode::Enter, KeyModifiers::NONE), None),
            Action::None
        );
        assert_eq!(app.status, "Enter a username.");
        assert!(app.menu.is_none());
        app.username = "alice".into();
        app.password = "secret".into();
        open_menu(&mut app);
        app.key(press(KeyCode::Down, KeyModifiers::NONE), None);
        assert_eq!(
            app.key(press(KeyCode::Enter, KeyModifiers::NONE), None),
            Action::None
        );
        assert_eq!(app.mode, Screen::Register);
        app.password = "secret".into();
        app.confirm = "different".into();
        open_menu(&mut app);
        assert_eq!(
            app.key(press(KeyCode::Enter, KeyModifiers::NONE), None),
            Action::None
        );
        assert_eq!(app.status, "Passwords do not match.");
        open_menu(&mut app);
        app.key(press(KeyCode::Down, KeyModifiers::NONE), None);
        app.key(press(KeyCode::Enter, KeyModifiers::NONE), None);
        assert_eq!(app.mode, Screen::Login);
        app.password = "secret".into();
        open_menu(&mut app);
        assert_eq!(
            app.key(press(KeyCode::Enter, KeyModifiers::NONE), None),
            Action::Authenticate
        );
        assert!(app.loading);
        // Enter was consumed by the popup; a second submission is not possible while loading.
        assert_eq!(
            app.key(press(KeyCode::Enter, KeyModifiers::NONE), None),
            Action::None
        );
    }

    #[test]
    fn room_search_filters_locally_and_menu_reopens_same_room() {
        let mut app = auth_app();
        app.mode = Screen::Rooms;
        app.rooms = vec![
            network::Room {
                id: uuid::Uuid::nil(),
                name: "Friends".into(),
            },
            network::Room {
                id: uuid::Uuid::max(),
                name: "Study group".into(),
            },
        ];
        open_menu(&mut app);
        assert_eq!(
            app.key(press(KeyCode::Enter, KeyModifiers::NONE), None),
            Action::None
        );
        assert!(app.searching_rooms);
        for c in "study".chars() {
            app.key(press(KeyCode::Char(c), KeyModifiers::NONE), None);
        }
        assert_eq!(app.visible_rooms(), vec![1]);
        app.key(press(KeyCode::Enter, KeyModifiers::NONE), None);
        open_menu(&mut app);
        assert!(
            app.commands()
                .iter()
                .any(|entry| entry.action == Action::ClearSearch)
        );
        // The selected room refers to the filtered item, not the first unfiltered room.
        let chosen = app.selected_room().unwrap().clone();
        app.menu = None;
        app.room = Some(chosen.clone());
        app.mode = Screen::Chat;
        open_menu(&mut app);
        assert_eq!(
            app.key(press(KeyCode::Enter, KeyModifiers::NONE), None),
            Action::Back
        );
        app.enter_rooms();
        assert_eq!(app.selected_room(), Some(&chosen));
        assert_eq!(
            app.key(press(KeyCode::Enter, KeyModifiers::NONE), None),
            Action::SelectRoom
        );
        open_menu(&mut app);
        app.key(press(KeyCode::Down, KeyModifiers::NONE), None); // Clear search
        app.key(press(KeyCode::Enter, KeyModifiers::NONE), None);
        assert!(app.room_search.is_empty());
        assert_eq!(app.visible_rooms(), vec![0, 1]);
        assert_eq!(app.rooms.len(), 2);
    }

    #[test]
    fn menu_preserves_draft_and_receives_messages_and_rechecks_availability() {
        let mut app = auth_app();
        app.mode = Screen::Chat;
        app.room = Some(network::Room {
            id: uuid::Uuid::nil(),
            name: "Friends".into(),
        });
        app.input = "draft".into();
        open_menu(&mut app);
        app.push("bob: new message".into()); // event loop still processes WebSocket updates
        assert_eq!(
            app.key(press(KeyCode::Char('x'), KeyModifiers::NONE), None),
            Action::None
        );
        assert_eq!(app.input, "draft");
        app.key(press(KeyCode::Esc, KeyModifiers::NONE), None);
        assert_eq!(app.mode, Screen::Chat);
        assert_eq!(app.messages.len(), 1);
        app.key(press(KeyCode::Char('!'), KeyModifiers::NONE), None);
        assert_eq!(app.input, "draft!");
        open_menu(&mut app);
        app.key(press(KeyCode::Down, KeyModifiers::NONE), None); // Retry connection
        app.connected = true; // status changes while menu is open
        assert_eq!(
            app.key(press(KeyCode::Enter, KeyModifiers::NONE), None),
            Action::None
        );
        assert!(app.menu.is_some()); // unavailable command neither runs nor selects a replacement
        app.key(press(KeyCode::Char('p'), KeyModifiers::CONTROL), None);
        assert!(app.menu.is_none());
        assert_eq!(app.input, "draft!");
        // Plain colon must remain normal text.
        app.key(press(KeyCode::Char(':'), KeyModifiers::SHIFT), None);
        assert_eq!(app.input, "draft!:");
        open_menu(&mut app);
        app.key(
            press(
                KeyCode::Char(':'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            ),
            None,
        );
        assert!(app.menu.is_none());
    }

    #[test]
    fn half_page_scrolling_and_menu_use_same_action_without_changing_draft() {
        let mut app = auth_app();
        app.mode = Screen::Chat;
        app.connected = true;
        app.viewport.height = 12;
        app.viewport.max_scroll = 40;
        app.input = "unfinished message".into();
        app.key(press(KeyCode::Char('u'), KeyModifiers::CONTROL), None);
        assert_eq!(app.scroll, 6);
        open_menu(&mut app);
        let menu = app.menu.as_mut().unwrap();
        menu.selected = menu
            .entries
            .iter()
            .position(|entry| entry.action == Action::ScrollUp)
            .unwrap();
        app.key(press(KeyCode::Enter, KeyModifiers::NONE), None);
        assert_eq!(app.scroll, 12);
        assert!(app.menu.is_none());
        app.key(press(KeyCode::Char('d'), KeyModifiers::CONTROL), None);
        assert_eq!(app.scroll, 6);
        app.key(press(KeyCode::Char('d'), KeyModifiers::CONTROL), None);
        assert_eq!(app.scroll, 0);
        assert_eq!(app.input, "unfinished message");
        app.push("bob: live".into());
        assert_eq!(app.scroll, 0);
    }

    #[test]
    fn revisiting_rooms_keeps_transcripts_separate_and_logout_clears_them() {
        let mut app = auth_app();
        app.mode = Screen::Rooms;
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
        app.open_selected_room();
        app.push("alice: room one".into());
        app.enter_rooms();
        app.selected = 1;
        app.open_selected_room();
        assert!(app.messages.is_empty());
        app.push("bob: room two".into());
        app.enter_rooms();
        app.selected = 0;
        app.open_selected_room();
        assert_eq!(
            app.messages,
            VecDeque::from(["alice: room one".to_string()])
        );
        assert_eq!(app.scroll, 0);
        app.enter_rooms();
        app.logout("Logged out");
        assert!(app.room_messages.is_empty());
    }

    fn history_message(room_id: uuid::Uuid, id: u128, content: &str) -> network::HistoryMessage {
        network::HistoryMessage {
            id: uuid::Uuid::from_u128(id),
            chatroom_id: room_id,
            username: "bob".into(),
            content: content.into(),
        }
    }

    #[test]
    fn history_uses_username_orders_chronologically_and_keeps_live_messages() {
        let mut app = auth_app();
        let id = uuid::Uuid::nil();
        app.room = Some(network::Room {
            id,
            name: "Friends".into(),
        });
        app.mode = Screen::Chat;
        app.push("alice: received during load".into());
        app.merge_history(
            id,
            vec![
                history_message(id, 2, "newer"),
                history_message(id, 1, "older"),
            ],
        );
        assert_eq!(
            app.messages,
            VecDeque::from([
                "bob: older".to_string(),
                "bob: newer".to_string(),
                "alice: received during load".to_string()
            ])
        );
        assert_eq!(app.history[&id].cursor, Some(uuid::Uuid::from_u128(1)));
        assert!(app.history[&id].exhausted);
        app.merge_history(
            id,
            vec![
                history_message(id, 2, "newer"),
                history_message(id, 1, "older"),
            ],
        );
        assert_eq!(app.messages.len(), 3);
        app.enter_rooms();
        let other = uuid::Uuid::max();
        app.room = Some(network::Room {
            id: other,
            name: "Other".into(),
        });
        app.mode = Screen::Chat;
        app.merge_history(id, vec![history_message(id, 3, "stale")]);
        assert!(app.messages.is_empty());
    }

    #[test]
    fn older_page_preserves_rendered_view_and_cursor_then_exhausts() {
        use ratatui::{Terminal, backend::TestBackend};
        let mut app = auth_app();
        let id = uuid::Uuid::nil();
        app.room = Some(network::Room {
            id,
            name: "Friends".into(),
        });
        app.mode = Screen::Chat;
        app.input = "keep my draft".into();
        let page = (51..=100)
            .rev()
            .map(|n| history_message(id, n, &format!("message {n}")))
            .collect();
        app.merge_history(id, page);
        assert!(!app.history[&id].exhausted);
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| ui::draw(frame, &mut app)).unwrap();
        app.scroll_up(usize::MAX);
        terminal.draw(|frame| ui::draw(frame, &mut app)).unwrap();
        let view = |terminal: &Terminal<TestBackend>| {
            let buffer = terminal.backend().buffer();
            (4..19)
                .flat_map(|y| (1..79).map(move |x| buffer[(x, y)].symbol().to_owned()))
                .collect::<String>()
        };
        let before = view(&terminal);
        let offset = app.scroll;
        let older = (1..=50)
            .rev()
            .map(|n| history_message(id, n, &format!("message {n}")))
            .collect();
        app.merge_history(id, older);
        terminal.draw(|frame| ui::draw(frame, &mut app)).unwrap();
        assert_eq!(view(&terminal), before);
        assert_eq!(app.scroll, offset);
        assert_eq!(app.input, "keep my draft");
        assert_eq!(app.history[&id].cursor, Some(uuid::Uuid::from_u128(1)));
        assert_eq!(app.history[&id].page, 2);
        app.push("alice: live while reading".into());
        terminal.draw(|frame| ui::draw(frame, &mut app)).unwrap();
        assert_eq!(view(&terminal), before);
        app.merge_history(id, Vec::new());
        assert!(app.history[&id].exhausted);
        assert_eq!(app.history[&id].cursor, Some(uuid::Uuid::from_u128(1)));
    }

    #[test]
    fn unread_keeps_viewport_until_scrolling_to_bottom_and_then_follows() {
        use ratatui::{Terminal, backend::TestBackend};
        let mut app = auth_app();
        app.username = "alice".into();
        app.mode = Screen::Chat;
        let id = uuid::Uuid::nil();
        app.room = Some(network::Room {
            id,
            name: "Friends".into(),
        });
        app.input = "unfinished draft".into();
        for n in 1..=60 {
            app.push(format!("bob: message {n}"));
        }
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
        app.key(press(KeyCode::Char('u'), KeyModifiers::CONTROL), None);
        terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
        let row = |terminal: &Terminal<TestBackend>, y| {
            (1..79)
                .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                .collect::<String>()
        };
        let top_before = row(&terminal, 4);
        app.receive_live("bob: first new message".into());
        terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
        assert_eq!(row(&terminal, 4), top_before);
        assert!(row(&terminal, 19).contains("↓ 1 unread message"));
        app.receive_live("carol: second new message".into());
        terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
        assert_eq!(row(&terminal, 4), top_before);
        assert!(row(&terminal, 19).contains("↓ 2 unread messages"));
        app.key(press(KeyCode::Char('d'), KeyModifiers::CONTROL), None);
        terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
        assert!(app.scroll > 0);
        assert_eq!(app.unread(), 2);
        assert!(row(&terminal, 19).contains("↓ 2 unread messages"));
        app.key(press(KeyCode::Char('d'), KeyModifiers::CONTROL), None);
        terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
        assert_eq!(app.scroll, 0);
        assert_eq!(app.unread(), 0);
        assert!(!row(&terminal, 19).contains("unread"));
        app.receive_live("bob: follow this message".into());
        terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
        assert_eq!(app.scroll, 0);
        assert_eq!(app.unread(), 0);
        assert!(row(&terminal, 18).contains("follow this message"));
        assert_eq!(app.input, "unfinished draft");
    }

    #[test]
    fn history_own_messages_and_room_navigation_do_not_leak_unread() {
        let mut app = auth_app();
        app.username = "alice".into();
        let id = uuid::Uuid::nil();
        app.room = Some(network::Room {
            id,
            name: "One".into(),
        });
        app.mode = Screen::Chat;
        app.scroll = 10;
        app.viewport.width = 78;
        app.receive_live("bob: unread".into());
        assert_eq!(app.unread(), 1);
        app.receive_live("alice: my message".into());
        assert_eq!(app.unread(), 1);
        app.merge_history(id, vec![history_message(id, 1, "older")]);
        app.merge_history(id, vec![history_message(id, 1, "older")]);
        assert_eq!(app.unread(), 1);
        app.scroll_down(5);
        assert_eq!(app.unread(), 1);
        app.key(press(KeyCode::End, KeyModifiers::NONE), None);
        assert_eq!(app.unread(), 0);
        app.scroll = 1;
        app.receive_live("bob: new".into());
        app.key(press(KeyCode::PageDown, KeyModifiers::NONE), None);
        assert_eq!(app.unread(), 0);
        app.scroll = 1;
        app.receive_live("bob: another".into());
        app.enter_rooms();
        assert_eq!(app.unread(), 0);
        app.receive_live("bob: inactive".into());
        let other = uuid::Uuid::max();
        app.rooms = vec![network::Room {
            id: other,
            name: "Two".into(),
        }];
        app.open_selected_room();
        assert_eq!(app.unread(), 0);
        assert_eq!(app.history[&id].unread, 0);
        assert!(app.messages.is_empty());
    }
}
