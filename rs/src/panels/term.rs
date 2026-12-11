//! An embedded terminal: a real shell on a pseudo-terminal, drawn through a
//! VT100 parser into the pane. It does not start until asked for, and not at
//! all in observe mode. From a stick it is a plain shell (no rc files from
//! the host) whose history is kept on the stick, not in the host's home.

use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

use crate::ui::theme::Theme;

pub struct Term {
    parser: Arc<Mutex<vt100::Parser>>,
    writer: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    exited: Arc<AtomicBool>,
    size: (u16, u16),
    pub cwd: PathBuf,
    pub shell: String,
    scroll: usize,
}

fn nz(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n.max(1)).unwrap()
}

/// The command to run: the user's login shell normally; from a stick, the
/// same shell with the host's startup files skipped and history on the stick.
pub fn shell_command(cwd: &Path, stick_state: Option<&Path>) -> (CommandBuilder, String) {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| if cfg!(windows) { "cmd.exe".into() } else { "/bin/sh".into() });
    let name = Path::new(&shell).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut cmd = CommandBuilder::new(&shell);
    match stick_state {
        Some(state) => {
            match name.as_str() {
                "zsh" => cmd.arg("-f"),
                "bash" => cmd.args(["--norc", "--noprofile"]),
                "fish" => cmd.arg("--no-config"),
                _ => {}
            }
            cmd.env("HISTFILE", state.join("shell_history"));
            cmd.env("HISTSIZE", "5000");
            cmd.env("SAVEHIST", "5000");
        }
        None => {
            if !cfg!(windows) {
                cmd.arg("-l");
            }
        }
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("HUD_TERMINAL", "1");
    cmd.cwd(cwd);
    (cmd, shell)
}

impl Term {
    pub fn spawn(cwd: &Path, stick_state: Option<&Path>, rows: u16, cols: u16) -> anyhow::Result<Term> {
        let pty = native_pty_system();
        let pair = pty.openpty(PtySize { rows: rows.max(1), cols: cols.max(1), pixel_width: 0, pixel_height: 0 })?;
        let (cmd, shell) = shell_command(cwd, stick_state);
        let child = pair.slave.spawn_command(cmd)?;
        drop(pair.slave);
        let parser = Arc::new(Mutex::new(vt100::Parser::new(nz(rows), nz(cols), 2000)));
        let exited = Arc::new(AtomicBool::new(false));
        let mut reader = pair.master.try_clone_reader()?;
        let (p, e) = (parser.clone(), exited.clone());
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => p.lock().unwrap().process(&buf[..n]),
                }
            }
            e.store(true, Ordering::SeqCst);
        });
        let writer = pair.master.take_writer()?;
        Ok(Term { parser, writer, master: pair.master, child, exited, size: (rows, cols), cwd: cwd.to_path_buf(), shell, scroll: 0 })
    }

    pub fn exited(&self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        if (rows, cols) == self.size || rows == 0 || cols == 0 {
            return;
        }
        self.size = (rows, cols);
        let _ = self.master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 });
        self.parser.lock().unwrap().screen_mut().set_size(nz(rows), nz(cols));
    }

    pub fn write(&mut self, bytes: &[u8]) {
        self.scroll = 0;
        self.parser.lock().unwrap().screen_mut().set_scrollback(0);
        let _ = self.writer.write_all(bytes);
        let _ = self.writer.flush();
    }

    /// Shift+PageUp/PageDown scroll back through output.
    pub fn scroll_by(&mut self, d: i32) {
        let mut p = self.parser.lock().unwrap();
        self.scroll = (self.scroll as i32 + d).max(0) as usize;
        p.screen_mut().set_scrollback(self.scroll);
        self.scroll = p.screen().scrollback();
    }

    pub fn on_key(&mut self, k: KeyEvent) {
        if k.modifiers.contains(KeyModifiers::SHIFT) {
            match k.code {
                KeyCode::PageUp => return self.scroll_by(self.size.0 as i32 / 2),
                KeyCode::PageDown => return self.scroll_by(-(self.size.0 as i32 / 2)),
                _ => {}
            }
        }
        if let Some(b) = key_bytes(k) {
            self.write(&b);
        }
    }

    pub fn paste(&mut self, text: &str) {
        self.write(b"\x1b[200~");
        self.write(text.as_bytes());
        self.write(b"\x1b[201~");
    }

    pub fn render(&mut self, area: Rect, buf: &mut Buffer, t: &Theme, focused: bool) {
        self.resize(area.height, area.width);
        let p = self.parser.lock().unwrap();
        let screen = p.screen();
        let map = |c: vt100::Color, default: Color| match c {
            vt100::Color::Default => default,
            vt100::Color::Idx(i) => Color::Indexed(i),
            vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
        };
        for row in 0..area.height {
            for col in 0..area.width {
                let Some(cell) = screen.cell(row, col) else { continue };
                if cell.is_wide_continuation() {
                    continue;
                }
                let (mut fg, mut bg) = (map(cell.fgcolor(), t.fg), map(cell.bgcolor(), t.bg));
                if cell.inverse() {
                    std::mem::swap(&mut fg, &mut bg);
                }
                let mut style = Style::new().fg(fg).bg(bg);
                if cell.bold() {
                    style = style.add_modifier(Modifier::BOLD);
                }
                if cell.dim() {
                    style = style.add_modifier(Modifier::DIM);
                }
                if cell.italic() {
                    style = style.add_modifier(Modifier::ITALIC);
                }
                if cell.underline() {
                    style = style.add_modifier(Modifier::UNDERLINED);
                }
                let s = cell.contents();
                let c = &mut buf[(area.x + col, area.y + row)];
                c.set_symbol(if s.is_empty() { " " } else { s });
                c.set_style(style);
            }
        }
        if focused && !screen.hide_cursor() && self.scroll == 0 {
            let (r, c) = screen.cursor_position();
            if r < area.height && c < area.width {
                buf[(area.x + c, area.y + r)].set_style(Style::new().bg(t.accent).fg(t.bg));
            }
        }
    }

    pub fn status(&self) -> String {
        let name = Path::new(&self.shell).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if self.exited() {
            format!("{name} exited · enter for a new one")
        } else if self.scroll > 0 {
            format!("{name} · scrolled back {} lines", self.scroll)
        } else {
            format!("{name} · {}x{}", self.size.1, self.size.0)
        }
    }
}

impl Drop for Term {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

/// Translate a key into the bytes a terminal would send.
pub fn key_bytes(k: KeyEvent) -> Option<Vec<u8>> {
    let alt = k.modifiers.contains(KeyModifiers::ALT);
    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
    let mut out: Vec<u8> = match k.code {
        KeyCode::Char(c) if ctrl => {
            let c = c.to_ascii_lowercase();
            match c {
                'a'..='z' => vec![c as u8 - b'a' + 1],
                ' ' | '@' | '2' => vec![0],
                '[' | '3' => vec![0x1b],
                '\\' | '4' => vec![0x1c],
                ']' | '5' => vec![0x1d],
                '^' | '6' => vec![0x1e],
                '_' | '7' | '/' => vec![0x1f],
                _ => return None,
            }
        }
        KeyCode::Char(c) => c.to_string().into_bytes(),
        KeyCode::Enter => vec![b'\r'],
        KeyCode::Backspace => vec![0x7f],
        KeyCode::Tab => vec![b'\t'],
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Esc => vec![0x1b],
        KeyCode::Up => b"\x1b[A".to_vec(),
        KeyCode::Down => b"\x1b[B".to_vec(),
        KeyCode::Right => b"\x1b[C".to_vec(),
        KeyCode::Left => b"\x1b[D".to_vec(),
        KeyCode::Home => b"\x1b[H".to_vec(),
        KeyCode::End => b"\x1b[F".to_vec(),
        KeyCode::PageUp => b"\x1b[5~".to_vec(),
        KeyCode::PageDown => b"\x1b[6~".to_vec(),
        KeyCode::Delete => b"\x1b[3~".to_vec(),
        KeyCode::Insert => b"\x1b[2~".to_vec(),
        _ => return None,
    };
    if alt {
        out.insert(0, 0x1b);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_become_terminal_bytes() {
        let k = |c, m| key_bytes(KeyEvent::new(c, m)).unwrap();
        assert_eq!(k(KeyCode::Char('c'), KeyModifiers::CONTROL), vec![3]);
        assert_eq!(k(KeyCode::Char('x'), KeyModifiers::ALT), vec![0x1b, b'x']);
        assert_eq!(k(KeyCode::Up, KeyModifiers::NONE), b"\x1b[A");
        assert_eq!(k(KeyCode::Enter, KeyModifiers::NONE), b"\r");
    }

    #[test]
    fn stick_shell_skips_host_rc_and_keeps_history_on_the_stick() {
        let (cmd, _) = shell_command(Path::new("/tmp"), Some(Path::new("/Volumes/HUD/hud-data/state")));
        let argv: Vec<String> = cmd.get_argv().iter().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(!argv.contains(&"-l".to_string()));
        assert_eq!(cmd.get_env("HISTFILE").unwrap(), "/Volumes/HUD/hud-data/state/shell_history");
    }

    #[test]
    fn a_shell_runs_and_its_output_is_parsed() {
        let d = tempfile::tempdir().unwrap();
        let mut t = Term::spawn(d.path(), Some(d.path()), 10, 60).unwrap();
        t.write(b"echo hud-$((40+2))\r");
        let start = std::time::Instant::now();
        loop {
            let text = t.parser.lock().unwrap().screen().contents();
            if text.contains("hud-42") {
                break;
            }
            assert!(start.elapsed().as_secs() < 5, "no output: {text:?}");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        t.write(b"exit\r");
    }
}
