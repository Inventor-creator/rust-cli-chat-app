use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout},
    style::{Color, Style, Stylize},
    text::Line,
    widgets::{Block, Borders, Paragraph, Wrap},
};

use crate::{App, Field, Screen};

pub fn draw(frame: &mut Frame, app: &mut App) {
    match app.mode {
        Screen::Login | Screen::Register => return draw_auth(frame, app),
        Screen::Rooms => return draw_rooms(frame, app),
        Screen::Chat => {}
    }
    let areas = Layout::vertical([
        Constraint::Length(3),
        Constraint::Min(1),
        Constraint::Length(3),
        Constraint::Length(1),
    ])
    .split(frame.area());
    let color = if app.connected {
        Color::Green
    } else {
        Color::Yellow
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            " AXUM / CHAT  ".cyan().bold(),
            format!(
                "{} • {}  ",
                app.username,
                app.room.as_ref().map_or("", |room| room.name.as_str())
            )
            .white(),
            app.status.as_str().fg(color),
        ]))
        .block(Block::default().borders(Borders::BOTTOM)),
        areas[0],
    );
    let width = areas[1].width.saturating_sub(2).max(1) as usize;
    let lines: Vec<_> = app
        .messages
        .iter()
        .flat_map(|message| message_lines(message, &app.username, width))
        .collect();
    let height = areas[1].height.saturating_sub(2) as usize;
    let max_scroll = lines.len().saturating_sub(height).min(u16::MAX as usize) as u16;
    app.scroll = app.scroll.min(max_scroll);
    let start = usize::from(max_scroll.saturating_sub(app.scroll));
    let visible: Vec<_> = lines.into_iter().skip(start).take(height).collect();
    let title = if app.scroll == 0 {
        " Messages • live "
    } else {
        " Messages • scrollback "
    };
    frame.render_widget(
        Paragraph::new(if app.messages.is_empty() {
            vec![Line::from("No live messages yet. Say hello below.").dark_gray()]
        } else {
            visible
        })
        .block(
            Block::bordered()
                .title(title)
                .border_style(Style::default().fg(Color::DarkGray)),
        ),
        areas[1],
    );
    let input_width = areas[2].width.saturating_sub(2).max(1) as usize;
    let mut draft = String::new();
    let mut used = 0;
    for c in app.input.chars().rev() {
        let w = ratatui::text::Span::raw(c.to_string()).width();
        if used + w >= input_width {
            break;
        }
        draft.insert(0, c);
        used += w;
    }
    frame.render_widget(
        Paragraph::new(draft).wrap(Wrap { trim: false }).block(
            Block::bordered()
                .title(" Message • Enter to send ")
                .border_style(Style::default().fg(Color::Cyan)),
        ),
        areas[2],
    );
    if areas[2].width > 2 && areas[2].height > 2 {
        frame.set_cursor_position((areas[2].x + 1 + used as u16, areas[2].y + 1));
    }
    frame.render_widget(
        Paragraph::new(format!(
            " PgUp/PgDn scroll • End latest • Esc rooms • Ctrl-R retry • Ctrl-L logout | {}",
            app.server
        ))
        .dark_gray(),
        areas[3],
    );
}

fn draw_rooms(frame: &mut Frame, app: &App) {
    let areas = Layout::vertical([
        Constraint::Length(3),
        Constraint::Min(1),
        Constraint::Length(3),
    ])
    .split(frame.area());
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            " AXUM / CHAT  ".cyan().bold(),
            format!("{} • My chatrooms", app.username).white(),
        ]))
        .block(Block::default().borders(Borders::BOTTOM)),
        areas[0],
    );
    let height = areas[1].height.saturating_sub(2) as usize;
    let start = app.selected.saturating_sub(height.saturating_sub(1));
    let lines: Vec<Line> = if app.rooms_loading {
        vec![Line::from("Loading your chatrooms…").yellow()]
    } else if app.rooms_error && app.rooms.is_empty() {
        vec![Line::from("Could not load chatrooms. Press R to retry.").yellow()]
    } else if app.rooms.is_empty() {
        vec![Line::from("No chatrooms to display. Press R to refresh.").dark_gray()]
    } else {
        app.rooms
            .iter()
            .enumerate()
            .skip(start)
            .take(height)
            .map(|(index, room)| {
                let line = Line::from(format!(
                    "{} {}",
                    if index == app.selected { "›" } else { " " },
                    room.name
                ));
                if index == app.selected {
                    line.cyan().bold()
                } else {
                    line
                }
            })
            .collect()
    };
    frame.render_widget(
        Paragraph::new(lines).block(
            Block::bordered()
                .title(" My chatrooms ")
                .border_style(Style::default().fg(Color::DarkGray)),
        ),
        areas[1],
    );
    frame.render_widget(
        Paragraph::new(format!(
            " {}\n ↑/↓ or J/K select • Enter open • R refresh • Ctrl-L logout • Esc quit",
            app.status
        )),
        areas[2],
    );
}

fn message_lines(message: &str, username: &str, width: usize) -> Vec<Line<'static>> {
    // The server broadcasts "username: message", including to the sender.
    let own = !username.is_empty() && message.starts_with(&format!("{username}: "));
    let alignment = if own {
        Alignment::Right
    } else {
        Alignment::Left
    };
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut used = 0;
    // Pre-wrap so scrollback counts displayed lines, including wide Unicode.
    for c in message.chars() {
        let char_width = ratatui::text::Span::raw(c.to_string()).width();
        if used + char_width > width && !line.is_empty() {
            lines.push(Line::from(std::mem::take(&mut line)).alignment(alignment));
            used = 0;
        }
        line.push(c);
        used += char_width;
    }
    lines.push(Line::from(line).alignment(alignment));
    lines
}

fn draw_auth(frame: &mut Frame, app: &App) {
    let areas = Layout::vertical([
        Constraint::Length(3),
        Constraint::Length(3),
        Constraint::Length(3),
        Constraint::Length(3),
        Constraint::Length(3),
        Constraint::Min(1),
    ])
    .split(frame.area());
    let title = if app.mode == Screen::Login {
        " Log in "
    } else {
        " Register "
    };
    frame.render_widget(
        Paragraph::new(" AXUM / CHAT ".cyan().bold())
            .block(Block::default().borders(Borders::BOTTOM)),
        areas[0],
    );
    frame.render_widget(Paragraph::new(title).bold(), areas[1]);
    let fields = [
        (
            " Username ",
            app.username.clone(),
            Field::Username,
            areas[2],
        ),
        (
            " Password ",
            "*".repeat(app.password.chars().count()),
            Field::Password,
            areas[3],
        ),
        (
            " Confirm password ",
            "*".repeat(app.confirm.chars().count()),
            Field::Confirm,
            areas[4],
        ),
    ];
    for (label, value, field, area) in fields {
        if app.mode == Screen::Login && matches!(field, Field::Confirm) {
            continue;
        }
        let active = std::mem::discriminant(&app.field) == std::mem::discriminant(&field);
        frame.render_widget(
            Paragraph::new(value.clone()).block(Block::bordered().title(label).border_style(
                Style::default().fg(if active { Color::Cyan } else { Color::DarkGray }),
            )),
            area,
        );
        if active && !app.loading && area.width > 2 && area.height > 2 {
            frame.set_cursor_position((
                area.x + 1 + (value.chars().count() as u16).min(area.width - 2),
                area.y + 1,
            ));
        }
    }
    frame.render_widget(
        Paragraph::new(format!(
            "{}\nTab: next field • Enter: submit • Ctrl-R: {} • Esc: quit\n{}",
            app.status,
            if app.mode == Screen::Login {
                "register"
            } else {
                "log in"
            },
            app.server,
        ))
        .fg(if app.loading {
            Color::Yellow
        } else {
            Color::White
        }),
        areas[5],
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};
    use std::collections::VecDeque;

    #[test]
    fn composer_stays_below_history_and_small_terminals_render() {
        for (width, height) in [(80, 24), (20, 8), (1, 1)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
            let mut app = App {
                username: "alice".into(),
                server: "localhost".into(),
                mode: Screen::Chat,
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
                input: "draft".into(),
                messages: VecDeque::from(["alice: hello".into()]),
                status: "Connected".into(),
                connected: true,
                scroll: 0,
            };
            terminal.draw(|f| draw(f, &mut app)).expect("render");
            if width == 80 {
                let buffer = terminal.backend().buffer();
                let row = |y| {
                    (0..width)
                        .map(|x| buffer[(x, y)].symbol())
                        .collect::<String>()
                };
                assert!(row(4).contains("alice: hello"));
                assert!(row(21).contains("draft"));
            }
        }
    }

    #[test]
    fn own_messages_align_right_and_other_messages_align_left() {
        let mut terminal = Terminal::new(TestBackend::new(40, 16)).expect("terminal");
        let mut app = App {
            username: "alice".into(),
            server: "localhost".into(),
            mode: Screen::Chat,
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
            messages: VecDeque::from([
                "alice: hello".into(),
                "bob: hello".into(),
                "alice: 1234567890123456789012345678901234567890".into(),
            ]),
            status: "Connected".into(),
            connected: true,
            scroll: 0,
        };
        terminal.draw(|f| draw(f, &mut app)).expect("render");
        let buffer = terminal.backend().buffer();
        let row = |y| (0..40).map(|x| buffer[(x, y)].symbol()).collect::<String>();
        assert!(row(4).find("alice: hello").unwrap() > 20);
        assert!(row(5).find("bob: hello").unwrap() < 10);
        // Both wrapped lines retain the sender's alignment.
        assert!(row(6).find("alice: 123").unwrap() < 10);
        assert!(row(7).find("890").unwrap() > 1);
    }

    #[test]
    fn room_list_renders_empty_error_and_selection() {
        let mut terminal = Terminal::new(TestBackend::new(80, 18)).expect("terminal");
        let mut app = App {
            username: "alice".into(),
            server: "localhost".into(),
            mode: Screen::Rooms,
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
        };
        let row = |terminal: &Terminal<TestBackend>, y| {
            (0..80)
                .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                .collect::<String>()
        };
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        assert!(row(&terminal, 4).contains("No chatrooms"));
        app.rooms_error = true;
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        assert!(row(&terminal, 4).contains("Could not load"));
        app.rooms_error = false;
        app.rooms.push(crate::network::Room {
            id: uuid::Uuid::nil(),
            name: "Friends".into(),
        });
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        assert!(row(&terminal, 4).contains("Friends"));
    }
}
