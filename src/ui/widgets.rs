//! Small shared pieces: the panel frame and the segment clock.

use ratatui::layout::Alignment;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders};

use crate::ui::theme::Theme;

/// Letter-spaced title, hairline border a shade above the surface, status on
/// the bottom edge. The focused panel's title takes the accent.
pub fn frame<'a>(title: &str, status: &str, t: &Theme, focused: bool) -> Block<'a> {
    let spaced: String = title.to_uppercase().chars().map(|c| format!("{c} ")).collect();
    let title_style = if focused { Style::new().fg(t.accent).add_modifier(Modifier::BOLD) } else { Style::new().fg(t.dim) };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .border_style(Style::new().fg(if focused { t.primary } else { t.faint }))
        .title(Line::from(Span::styled(format!(" {} ", spaced.trim_end()), title_style)));
    if status.is_empty() {
        return block;
    }
    block.title_bottom(Line::from(Span::styled(format!(" {status} "), Style::new().fg(t.dim))).alignment(Alignment::Right))
}

/// Three-row segment digits, the most control-panel-looking thing a terminal
/// can draw.
pub fn segment_clock(text: &str) -> [String; 3] {
    let glyph = |c: char| -> [&'static str; 3] {
        match c {
            '0' => ["╭─╮", "│ │", "╰─╯"],
            '1' => ["╶╮ ", " │ ", "╶┴╴"],
            '2' => ["╶─╮", "┌─┘", "╰─╴"],
            '3' => ["╶─╮", " ─┤", "╶─╯"],
            '4' => ["╷ ╷", "╰─┤", "  ╵"],
            '5' => ["╭─╴", "╰─╮", "╶─╯"],
            '6' => ["╭─╴", "├─╮", "╰─╯"],
            '7' => ["╶─┐", "  │", "  ╵"],
            '8' => ["╭─╮", "├─┤", "╰─╯"],
            '9' => ["╭─╮", "╰─┤", "╶─╯"],
            ':' => [" ", ":", " "],
            _ => ["   ", "   ", "   "],
        }
    };
    let mut rows = [String::new(), String::new(), String::new()];
    for c in text.chars() {
        let g = glyph(c);
        for r in 0..3 {
            rows[r].push_str(g[r]);
            rows[r].push(' ');
        }
    }
    rows
}
