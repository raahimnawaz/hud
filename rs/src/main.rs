mod app;
mod core;
mod kicad;
mod panels;
mod ui;

use std::io::stdout;
use std::time::{Duration, Instant};

use crossterm::event::{self, DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste, EnableFocusChange, EnableMouseCapture};
use crossterm::execute;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::backend::{CrosstermBackend, TestBackend};
use ratatui::Terminal;

use crate::app::App;
use crate::core::config::Config;
use crate::core::{manifest, portable};

const HELP: &str = "hud — a systems console

usage: hud [--portable DIR]

  --portable DIR   run from a stick: every file hud writes goes to DIR/hud-data
  --version        print the version
";

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{HELP}");
        return;
    }
    if args.iter().any(|a| a == "--version") {
        println!("hud {}", env!("CARGO_PKG_VERSION"));
        return;
    }

    // Portable mode must be decided before anything reads settings.
    if let Some(root) = portable::find_root(&args) {
        if let Some(problem) = manifest::verify_running(&root) {
            eprintln!("hud: refusing to start from {}: {problem}", root.display());
            std::process::exit(2);
        }
        if let Err(e) = portable::activate(root.clone()) {
            eprintln!("hud: cannot use {} as a stick: {e}", root.display());
            std::process::exit(2);
        }
    }

    let mut cfg = Config::load();

    // Render one frame as text once the scanners report, for tests and docs.
    if let Some(i) = args.iter().position(|a| a == "--snapshot") {
        let size = args.get(i + 1).cloned().unwrap_or_else(|| "160x48".into());
        let (w, h) = size.split_once('x').map(|(w, h)| (w.parse().unwrap_or(160), h.parse().unwrap_or(48))).unwrap_or((160, 48));
        cfg.skip_boot = true;
        let mut app = App::new(cfg);
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(8) {
            app.tick(0.05);
            if !app.projects.projects.is_empty() && app.vitals.ready && !app.systems.apps.iter().all(|a| a.status == crate::panels::systems::Status::Absent) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        for _ in 0..10 {
            app.tick(0.05);
        }
        // Lay the screen out once, as a live run would before any key.
        term.draw(|f| app.draw(f)).unwrap();
        // --keys feeds keystrokes first: \n is enter, \e is esc, \t is tab.
        if let Some(keys) = args.iter().position(|a| a == "--keys").and_then(|k| args.get(k + 1)) {
            use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
            let keys = keys.replace("\\n", "\n").replace("\\e", "\x1b").replace("\\t", "\t").replace("\\F1", "\u{e001}").replace("\\F2", "\u{e002}").replace("\\F3", "\u{e003}").replace("\\F4", "\u{e004}");
            for c in keys.chars() {
                let code = match c {
                    '\n' => KeyCode::Enter,
                    '\x1b' => KeyCode::Esc,
                    '\t' => KeyCode::Tab,
                    '\u{e001}'..='\u{e004}' => KeyCode::F((c as u32 - 0xe000) as u8),
                    c => KeyCode::Char(c),
                };
                app.on_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
                app.tick(0.05);
                term.draw(|f| app.draw(f)).unwrap();
                // Give a new shell a moment to draw its prompt.
                std::thread::sleep(Duration::from_millis(if c == '\u{e003}' || c == '\n' { 600 } else { 10 }));
            }
        }
        term.draw(|f| app.draw(f)).unwrap();
        let buf = term.backend().buffer().clone();
        for y in 0..h {
            let line: String = (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect();
            println!("{}", line.trim_end());
        }
        return;
    }

    if let Err(e) = run(cfg) {
        eprintln!("hud: {e}");
        std::process::exit(1);
    }
}

fn restore() {
    let _ = disable_raw_mode();
    let _ = execute!(stdout(), DisableFocusChange, DisableBracketedPaste, LeaveAlternateScreen, DisableMouseCapture);
}

fn run(cfg: Config) -> anyhow::Result<()> {
    let fps = cfg.sphere_fps.max(1);
    enable_raw_mode()?;
    execute!(stdout(), EnterAlternateScreen, EnableMouseCapture, EnableBracketedPaste, EnableFocusChange)?;
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore();
        hook(info);
    }));
    let mut term = Terminal::new(CrosstermBackend::new(stdout()))?;
    let mut app = App::new(cfg);
    let frame = Duration::from_millis(1000 / fps as u64);
    let mut last = Instant::now();
    let result = (|| -> anyhow::Result<()> {
        while !app.quit {
            term.draw(|f| app.draw(f))?;
            // Unfocused, the sphere rests and a few redraws a second keep the
            // clock and vitals current at a fraction of the cost.
            let period = if app.window_focused { frame } else { Duration::from_millis(250) };
            let wait = period.saturating_sub(last.elapsed());
            if event::poll(wait)? {
                app.on_event(event::read()?);
                while event::poll(Duration::ZERO)? {
                    app.on_event(event::read()?);
                }
            }
            let dt = last.elapsed().as_secs_f32();
            last = Instant::now();
            app.tick(dt.min(0.2));
        }
        Ok(())
    })();
    restore();
    result
}
