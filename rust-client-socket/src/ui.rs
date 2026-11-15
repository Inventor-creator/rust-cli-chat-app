use ratatui::{
    Frame,
    layout::{Constraint, Layout},
    style::{Color, Style, Stylize},
    text::Line,
    widgets::{Block, Borders, Paragraph, Wrap},
};

use crate::App;

pub fn draw(frame: &mut Frame, app: &mut App) {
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
            format!("{}  ", app.username).white(),
            app.status.as_str().fg(color),
        ]))
        .block(Block::default().borders(Borders::BOTTOM)),
        areas[0],
    );
    let width = areas[1].width.saturating_sub(2).max(1) as usize;
    let mut lines = Vec::new();
    for message in &app.messages {
        // Pre-wrap so scrolling counts rendered lines, including wide Unicode.
        let mut line = String::new();
        let mut used = 0;
        for c in message.chars() {
            let char_width = ratatui::text::Span::raw(c.to_string()).width();
            if used + char_width > width && !line.is_empty() {
                lines.push(Line::from(std::mem::take(&mut line)));
                used = 0;
            }
            line.push(c);
            used += char_width;
        }
        lines.push(Line::from(line));
    }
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
            vec![Line::from("No messages yet. Say hello below.").dark_gray()]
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
            " PgUp/PgDn scroll • End latest • Esc quit | {}",
            app.server
        ))
        .dark_gray(),
        areas[3],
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
}
