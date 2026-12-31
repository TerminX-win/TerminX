//! TerminX core: PTY session + terminal emulation on top of
//! `alacritty_terminal` (battle-tested VT parser, grid, scrollback).
//!
//! Architecture:
//! ```text
//!  shell ── PTY ── EventLoop thread (read → parse → Term) ──┐
//!                                                          ├─ Arc<FairMutex<Term>>
//!  UI thread ── Msg::Input/Resize ──► EventLoop writer ─────┘
//!             ◄── CoreEvent ────────── sink (wakes UI)
//! ```

use std::io;
use std::sync::Arc;

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config as TermConfig, Term};
use alacritty_terminal::tty::{self, Options as PtyOptions};
use terminx_config::{Config, ShellSection};

pub use alacritty_terminal::term;

/// Events surfaced to the UI layer.
#[derive(Debug, Clone)]
pub enum CoreEvent {
    /// Window title changed (`None` resets to default).
    Title(Option<String>),
    /// Terminal bell.
    Bell,
    /// Text the application wants stored to the clipboard.
    ClipboardStore(String),
    /// Escape sequence the application wants written to the PTY.
    PtyWrite(String),
    /// The child shell exited.
    ChildExit,
    /// New content is available; redraw.
    Wakeup,
}

/// Sink for core events; implemented by the app layer to bridge into winit.
pub trait EventSink: Send + Sync + 'static {
    fn send(&self, event: CoreEvent);
}

/// Listener plugged into `Term` and `EventLoop`; forwards emulation events
/// out to the UI thread through an [`EventSink`].
#[derive(Clone)]
pub struct SinkListener {
    sink: Arc<dyn EventSink>,
}

impl SinkListener {
    pub fn new(sink: Arc<dyn EventSink>) -> Self {
        Self { sink }
    }
}

/// The shared terminal handle the renderer reads from.
pub type SharedTerm = Arc<FairMutex<Term<SinkListener>>>;

impl EventListener for SinkListener {
    fn send_event(&self, event: Event) {
        let core = match event {
            Event::Title(title) => Some(CoreEvent::Title(Some(title))),
            Event::ResetTitle => Some(CoreEvent::Title(None)),
            Event::ClipboardStore(_, text) => Some(CoreEvent::ClipboardStore(text)),
            Event::PtyWrite(text) => Some(CoreEvent::PtyWrite(text)),
            Event::Wakeup => Some(CoreEvent::Wakeup),
            Event::Bell => Some(CoreEvent::Bell),
            Event::Exit | Event::ChildExit(_) => Some(CoreEvent::ChildExit),
            // Handled directly by the pty/event loop or not yet wired (M2+).
            Event::ClipboardLoad(..)
            | Event::ColorRequest(..)
            | Event::TextAreaSizeRequest(..)
            | Event::CursorBlinkingChange
            | Event::MouseCursorDirty => None,
        };
        if let Some(core) = core {
            self.sink.send(core);
        }
    }
}

/// Terminal dimensions in cells (implements alacritty's `Dimensions`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellGrid {
    pub cols: usize,
    pub rows: usize,
}

impl Dimensions for CellGrid {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// Parameters for spawning a session.
pub struct SessionOptions {
    pub grid: CellGrid,
    /// Cell size in pixels (for the PTY's winsize, used by TUI apps).
    pub cell_px: (u16, u16),
    pub pty: PtyOptions,
    pub term: TermConfig,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            grid: CellGrid { cols: 80, rows: 24 },
            cell_px: (9, 18),
            pty: PtyOptions::default(),
            term: TermConfig::default(),
        }
    }
}

/// A live shell session attached to a terminal grid.
pub struct Session {
    term: Arc<FairMutex<Term<SinkListener>>>,
    tx: EventLoopSender,
    grid: CellGrid,
    cell_px: (u16, u16),
}

impl Session {
    /// Spawn the shell and start the PTY/parse thread.
    pub fn spawn(options: SessionOptions, sink: Arc<dyn EventSink>) -> io::Result<Self> {
        tty::setup_env();

        let listener = SinkListener::new(sink);
        let window_size = WindowSize {
            num_cols: options.grid.cols as u16,
            num_lines: options.grid.rows as u16,
            cell_width: options.cell_px.0,
            cell_height: options.cell_px.1,
        };

        let pty = tty::new(&options.pty, window_size, 0)?;
        let term = Arc::new(FairMutex::new(Term::new(
            options.term,
            &CellGrid {
                cols: options.grid.cols,
                rows: options.grid.rows,
            },
            listener.clone(),
        )));

        // `drain_on_exit = false`, `ref_test = false`.
        let event_loop = EventLoop::new(term.clone(), listener, pty, false, false)?;
        let tx = event_loop.channel();
        // The spawned thread reads the PTY, advances the parser and updates
        // the shared `Term`; it exits when the child does.
        event_loop.spawn();

        Ok(Self {
            term,
            tx,
            grid: options.grid,
            cell_px: options.cell_px,
        })
    }

    /// Build session options from the user config and initial cell metrics.
    pub fn options_from_config(cfg: &Config, grid: CellGrid, cell_px: (u16, u16)) -> SessionOptions {
        let shell = shell_options(&cfg.shell);
        SessionOptions {
            grid,
            cell_px,
            pty: PtyOptions {
                shell,
                working_directory: cfg
                    .shell
                    .working_directory
                    .as_ref()
                    .map(std::path::PathBuf::from),
                drain_on_exit: false,
                ..Default::default()
            },
            term: TermConfig {
                scrolling_history: cfg.terminal.scrollback,
                ..Default::default()
            },
        }
    }

    /// Write input bytes to the shell.
    pub fn input(&self, bytes: &[u8]) {
        let _ = self.tx.send(Msg::Input(bytes.to_vec().into()));
    }

    /// Resize the PTY and grid (no-op when dimensions are unchanged).
    pub fn resize(&mut self, grid: CellGrid, cell_px: (u16, u16)) {
        if grid == self.grid && cell_px == self.cell_px {
            return;
        }
        self.grid = grid;
        self.cell_px = cell_px;
        let _ = self.tx.send(Msg::Resize(WindowSize {
            num_cols: grid.cols as u16,
            num_lines: grid.rows as u16,
            cell_width: cell_px.0,
            cell_height: cell_px.1,
        }));
        self.term.lock().resize(grid);
    }

    /// Current grid size.
    pub fn grid(&self) -> CellGrid {
        self.grid
    }

    /// Shared terminal grid, locked only for the duration of a render.
    pub fn term(&self) -> &SharedTerm {
        &self.term
    }

    /// Shut down the PTY thread and child.
    pub fn shutdown(&self) {
        let _ = self.tx.send(Msg::Shutdown);
    }
}

fn shell_options(section: &ShellSection) -> Option<tty::Shell> {
    section
        .program
        .clone()
        .map(|prog| tty::Shell::new(prog, section.args.clone()))
}

/// Flags used by the renderer, re-exported for convenience.
pub use alacritty_terminal::term::cell::Flags as CellFlags;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    struct ChanSink(mpsc::Sender<CoreEvent>);
    impl EventSink for ChanSink {
        fn send(&self, event: CoreEvent) {
            let _ = self.0.send(event);
        }
    }

    #[test]
    fn spawn_and_exit_session() {
        let (tx, rx) = mpsc::channel();
        let opts = SessionOptions {
            grid: CellGrid { cols: 40, rows: 12 },
            cell_px: (8, 16),
            ..Default::default()
        };
        // Use a program that exits immediately.
        let mut opts = opts;
        opts.pty.shell = Some(tty::Shell::new("true".into(), vec![]));
        let session = Session::spawn(opts, Arc::new(ChanSink(tx))).expect("spawn");
        session.input(b"echo hi\n");
        // Wait briefly for the child to exit.
        let mut exited = false;
        for _ in 0..100 {
            while let Ok(ev) = rx.try_recv() {
                if matches!(ev, CoreEvent::ChildExit) {
                    exited = true;
                }
            }
            if exited {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        session.shutdown();
        assert!(exited, "expected child exit event");
    }
}
