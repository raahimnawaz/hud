mod agent;
mod app;
mod core;
mod headless;
mod kicad;
mod mcp;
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

usage: hud [OPTIONS]
       hud COMMAND [PROJECT] --json

commands (print JSON once and exit, for scripts and agents):
  hud status [dirty|PROJECT] --json
                                projects, branches, uncommitted files, checkouts,
                                recent commits, last fetch; `dirty`: only projects
                                with uncommitted files; PROJECT: only that one
  hud files PROJECT --json      a project's files grouped by the tool that opens them
  hud bom PROJECT --json        the KiCad bill of materials
  hud apps [APP] --json         installed and running tools; naming one runs its probes
  hud machines --json           your machines and whether they answer
  hud drives --json             drives and serial ports beside hud, and what
                                each drive's rule offers
  hud sessions --json           jobs running in tmux, here and on your hosts
  hud actions [PROJECT] --json  the actions hud offers: id, danger and target
  hud mcp                       the same reads as an MCP server on stdio, for agents
                                (Claude Code: claude mcp add hud -- hud mcp)

  PROJECT and APP are an id or name, any case, or a unique prefix.

options:
  --portable DIR    run from a stick: every file hud writes goes to DIR/hud-data
  --make-stick DIR  copy this hud onto a stick at DIR, with launchers and hashes
  --snapshot WxH    print one frame as text and exit; --keys presses keys
                    first, --theme picks a theme, --svg FILE writes an SVG,
                    --wait N gathers N seconds of graphs first
                    --after N keeps it open N seconds after the keys
  --version         print the version
";

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{HELP}");
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--make-stick") {
        let Some(dir) = args.get(i + 1) else {
            eprintln!("usage: hud --make-stick DIR");
            std::process::exit(2);
        };
        if let Err(e) = crate::core::stick::make(std::path::Path::new(dir)) {
            eprintln!("hud: could not build the stick: {e}");
            std::process::exit(1);
        }
        return;
    }
    // The job runner's own entry point: every path it needs is given.
    if args.get(1).is_some_and(|a| a == "__runner") {
        std::process::exit(crate::core::runner::main(&args[2..]));
    }
    if args.iter().any(|a| a == "--machine-name") {
        println!("{}", portable::machine_name());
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

    // The file work behind drive rules, after the stick is known so its
    // snapshots land on the stick.
    if args.get(1).is_some_and(|a| a == "drive") {
        std::process::exit(crate::core::drivecopy::main(&args[2..]));
    }

    let mut cfg = Config::load();

    let words = headless::positionals(&args);
    if words.is_empty() && args.iter().any(|a| a == "--json") {
        // Without a command, --json would start the TUI and hang a script.
        eprint!("{HELP}");
        std::process::exit(2);
    }
    if !words.is_empty() {
        std::process::exit(headless::run(&words, &cfg));
    }

    // Render one frame as text once the scanners report, for tests and docs.
    if let Some(i) = args.iter().position(|a| a == "--snapshot") {
        let size = args.get(i + 1).cloned().unwrap_or_else(|| "160x48".into());
        let (w, h) = size.split_once('x').map(|(w, h)| (w.parse().unwrap_or(160), h.parse().unwrap_or(48))).unwrap_or((160, 48));
        cfg.skip_boot = true;
        // A test or a docs frame never posts to the desktop.
        cfg.jobs_notify = false;
        if let Some(t) = args.iter().position(|a| a == "--theme").and_then(|k| args.get(k + 1)) {
            cfg.theme = t.clone();
        }
        let mut app = App::new(cfg);
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(8) {
            app.tick(0.05);
            if app.scans_done() && app.vitals.ready {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        // --wait N lets the vitals build up N seconds of history first.
        if let Some(n) = args.iter().position(|a| a == "--wait").and_then(|k| args.get(k + 1)).and_then(|n| n.parse::<u64>().ok()) {
            let until = Instant::now() + Duration::from_secs(n);
            while Instant::now() < until {
                app.tick(0.05);
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        for _ in 0..10 {
            app.tick(0.05);
        }
        // Lay the screen out once, as a live run would before any key.
        term.draw(|f| app.draw(f)).unwrap();
        // --keys feeds keystrokes first: \n is enter, \e is esc, \t is tab.
        if let Some(keys) = args.iter().position(|a| a == "--keys").and_then(|k| args.get(k + 1)) {
            use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
            let keys = keys.replace("\\n", "\n").replace("\\e", "\x1b").replace("\\t", "\t").replace("\\F1", "\u{e001}").replace("\\F2", "\u{e002}").replace("\\F3", "\u{e003}").replace("\\F4", "\u{e004}").replace("\\^]", "\u{e01d}");
            for c in keys.chars() {
                if c == '\u{e01d}' {
                    app.on_event(Event::Key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::CONTROL)));
                    continue;
                }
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
        // Let any action the keys started finish and be logged.
        let wait = Instant::now();
        while (app.running > 0 || app.sessions_due) && wait.elapsed() < Duration::from_secs(5) {
            app.tick(0.05);
            std::thread::sleep(Duration::from_millis(20));
        }
        // --after N keeps hud running N seconds more, as a window left open.
        if let Some(n) = args.iter().position(|a| a == "--after").and_then(|k| args.get(k + 1)).and_then(|n| n.parse::<u64>().ok()) {
            let until = Instant::now() + Duration::from_secs(n);
            while Instant::now() < until {
                app.tick(0.05);
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        term.draw(|f| app.draw(f)).unwrap();
        let buf = term.backend().buffer().clone();
        if let Some(path) = args.iter().position(|a| a == "--svg").and_then(|k| args.get(k + 1)) {
            let t = app.theme();
            std::fs::write(path, crate::ui::svg::render(&buf, t.bg, t.fg)).unwrap();
            return;
        }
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
