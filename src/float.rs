//! `ot float`: the music alone, for the pane Rex floats over a window
//! ("Music: Show" in ~/.config/rex/init.lua); q or esc closes it.
use crate::music::{self, Frame};
use crate::ui;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind};
use ratatui::crossterm::{execute, terminal::SetTitle};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

pub fn run() -> std::io::Result<()> {
    let (tx, rx) = mpsc::channel();
    music::feed(move |f| {
        let _ = tx.send(f);
    });
    let mut term = ratatui::init();
    let mut hills = ui::music::Hills::default();
    let mut frame = Frame::default();
    let mut title = String::new();
    let result = loop {
        while let Ok(f) = rx.try_recv() {
            frame = f;
        }
        let now = frame.playing.as_ref().map(|p| p.title.clone()).unwrap_or_default();
        if now != title {
            // The pane's name in Rex is the track's.
            let _ = execute!(std::io::stdout(), SetTitle(if now.is_empty() { "music" } else { &now }));
            title = now;
        }
        let cols = term.size().map_or(80, |s| s.width as usize);
        hills.tick(&frame.bands, cols);
        if let Err(e) = term.draw(|f| ui::music::float(f, frame.playing.as_ref(), &hills)) {
            break Err(e);
        }
        if !event::poll(Duration::from_millis(1000 / music::FPS as u64))? {
            continue;
        }
        let Event::Key(k) = event::read()? else { continue };
        if k.kind != KeyEventKind::Press {
            continue;
        }
        let verb = match k.code {
            KeyCode::Char('q') | KeyCode::Esc => break Ok(()),
            KeyCode::Char(' ') => "toggle",
            KeyCode::Char('n') | KeyCode::Right => "next",
            KeyCode::Char('p') | KeyCode::Left => "prev",
            _ => continue,
        };
        std::thread::spawn(move || {
            let _ = Command::new("cliamp").arg(verb).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
        });
    };
    ratatui::restore();
    result
}
