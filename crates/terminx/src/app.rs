//! winit application shell: window lifecycle, input routing, and the bridge
//! between the PTY event thread and the UI thread.
//!
//! PTY output arrives on a background thread and is funnelled through an
//! [`EventLoopProxy`]. Wakeups are coalesced so a burst of shell output costs
//! a single `request_redraw` instead of one event per read.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use rhai::{Dynamic, Map};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalSize};
use winit::event::{ElementState, KeyEvent, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoopProxy};
use winit::keyboard::ModifiersState;
use winit::window::{Window, WindowId};

use alacritty_terminal::term::TermMode;
use terminx_config::Config;
use terminx_core::{CellGrid, CoreEvent, EventSink, Session};
use terminx_render::{CellMetrics, RenderError, Renderer};
use terminx_script::{Hook, ScriptEngine};

use crate::input::{self, KeyContext};

/// Events delivered to the UI thread from other threads.
#[derive(Debug)]
pub enum UserEvent {
    /// PTY produced output; a redraw is pending.
    Wakeup,
    /// A terminal event (title, clipboard, exit, …).
    Core(CoreEvent),
}

/// Bridges [`CoreEvent`]s from the PTY thread into the winit event loop.
///
/// Wakeups are collapsed: only the first of a burst reaches the event loop,
/// and the flag is cleared when the UI thread handles it.
struct ProxySink {
    proxy: EventLoopProxy<UserEvent>,
    pending: Arc<AtomicBool>,
}

impl EventSink for ProxySink {
    fn send(&self, event: CoreEvent) {
        match event {
            CoreEvent::Wakeup => {
                if !self.pending.swap(true, Ordering::AcqRel) {
                    let _ = self.proxy.send_event(UserEvent::Wakeup);
                }
            }
            other => {
                let _ = self.proxy.send_event(UserEvent::Core(other));
            }
        }
    }
}

pub struct App {
    config: Config,
    proxy: EventLoopProxy<UserEvent>,
    wake_pending: Arc<AtomicBool>,
    default_title: String,

    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    session: Option<Session>,
    script: Option<ScriptEngine>,

    modifiers: ModifiersState,
    /// Text the application asked us to put on the clipboard (M1: arboard).
    clipboard: Option<String>,
    started: bool,
}

impl App {
    pub fn new(config: Config, proxy: EventLoopProxy<UserEvent>) -> Self {
        let default_title = config.window.title.clone();
        let script = load_script(&config);
        Self {
            wake_pending: Arc::new(AtomicBool::new(true)),
            default_title,
            config,
            proxy,
            window: None,
            renderer: None,
            session: None,
            script,
            modifiers: ModifiersState::empty(),
            clipboard: None,
            started: false,
        }
    }

    /// Create the window, renderer and shell session (first `resumed` only).
    fn bootstrap(&mut self, event_loop: &ActiveEventLoop) {
        let attrs = Window::default_attributes()
            .with_title(self.default_title.as_str())
            .with_inner_size(LogicalSize::new(
                self.config.window.width as f64,
                self.config.window.height as f64,
            ))
            .with_resizable(true)
            .with_decorations(self.config.window.decorations);

        let window = match event_loop.create_window(attrs) {
            Ok(window) => Arc::new(window),
            Err(err) => {
                log::error!("terminx: window creation failed: {err}");
                event_loop.exit();
                return;
            }
        };
        if self.config.window.maximized {
            window.set_maximized(true);
        }

        let renderer = match Renderer::new(window.clone(), &self.config) {
            Ok(renderer) => renderer,
            Err(err) => {
                log::error!("terminx: renderer init failed: {err:#}");
                event_loop.exit();
                return;
            }
        };

        let metrics = renderer.metrics();
        let cell_px = cell_px(&metrics);
        let size = window.inner_size();
        let grid = grid_for(size.width, size.height, &metrics);

        // Snap the window to whole cells so no glyph is clipped at the edge.
        let want_w = grid.cols as u32 * metrics.cell_w;
        let want_h = grid.rows as u32 * metrics.cell_h;
        if (size.width, size.height) != (want_w, want_h) {
            // Returns the applied size on platforms that resize synchronously.
            let _ = window.request_inner_size(PhysicalSize::new(want_w, want_h));
        }

        let sink = Arc::new(ProxySink {
            proxy: self.proxy.clone(),
            pending: self.wake_pending.clone(),
        });
        let options = Session::options_from_config(&self.config, grid, cell_px);
        match Session::spawn(options, sink) {
            Ok(session) => self.session = Some(session),
            Err(err) => {
                log::error!("terminx: failed to start shell: {err}");
                event_loop.exit();
                return;
            }
        }

        self.renderer = Some(renderer);
        self.window = Some(window);
        self.started = true;

        if let Some(script) = &self.script {
            script.fire(Hook::Startup, None);
        }

        log::info!(
            "terminx: {}x{} cells, {}x{} px cell",
            grid.cols,
            grid.rows,
            metrics.cell_w,
            metrics.cell_h
        );
        self.window.as_ref().unwrap().request_redraw();
    }

    fn on_resize(&mut self, size: PhysicalSize<u32>) {
        if let Some(renderer) = &mut self.renderer {
            renderer.resize(size.width, size.height);
        }
        self.sync_grid();
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    /// Recompute the cell grid from the current window size and tell the PTY.
    fn sync_grid(&mut self) {
        let Self {
            window,
            renderer,
            session,
            ..
        } = self;
        let (Some(window), Some(renderer), Some(session)) = (window, renderer, session) else {
            return;
        };
        let metrics = renderer.metrics();
        let size = window.inner_size();
        let grid = grid_for(size.width, size.height, &metrics);
        if grid != session.grid() {
            session.resize(grid, cell_px(&metrics));
        }
    }

    fn draw(&mut self) {
        let Self {
            renderer, session, ..
        } = self;
        let (Some(renderer), Some(session)) = (renderer, session) else {
            return;
        };

        let term = session.term().lock();
        if let Err(err) = renderer.render(&term) {
            drop(term);
            log::debug!("terminx: frame skipped: {err}");
            if matches!(err, RenderError::Lost | RenderError::Outdated) {
                renderer.reconfigure();
            }
        }
    }

    fn on_key(&mut self, event: &KeyEvent) {
        // Scripted key hooks run first and may consume the chord.
        if event.state == ElementState::Pressed {
            if let Some(script) = &self.script {
                let mods = self.modifiers;
                let mut map = Map::new();
                map.insert("key".into(), Dynamic::from(format!("{:?}", event.logical_key)));
                map.insert(
                    "text".into(),
                    Dynamic::from(event.text.as_deref().unwrap_or("").to_string()),
                );
                map.insert("ctrl".into(), Dynamic::from(mods.control_key()));
                map.insert("alt".into(), Dynamic::from(mods.alt_key()));
                map.insert("shift".into(), Dynamic::from(mods.shift_key()));
                map.insert("super".into(), Dynamic::from(mods.super_key()));
                if script.fire(Hook::Key, Some(Dynamic::from(map))) {
                    return;
                }
            }
        }

        let Some(session) = &self.session else { return };
        let mode = *session.term().lock().mode();
        let ctx = KeyContext {
            mods: self.modifiers,
            app_cursor: mode.contains(TermMode::APP_CURSOR),
            app_keypad: mode.contains(TermMode::APP_KEYPAD),
        };
        if let Some(bytes) = input::translate(event, &ctx) {
            session.input(&bytes);
            if let Some(window) = &self.window {
                window.request_redraw();
            }
        }
    }

    fn on_focus(&mut self, focused: bool) {
        let Some(session) = &self.session else { return };
        let mode = *session.term().lock().mode();
        if mode.contains(TermMode::FOCUS_IN_OUT) {
            session.input(if focused { b"\x1b[I" } else { b"\x1b[O" });
        }
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn on_core(&mut self, event: CoreEvent) {
        match event {
            CoreEvent::Wakeup => {
                self.wake_pending.store(false, Ordering::Release);
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            CoreEvent::Title(title) => {
                let title = title.unwrap_or_else(|| self.default_title.clone());
                if let Some(window) = &self.window {
                    window.set_title(&title);
                }
            }
            CoreEvent::PtyWrite(text) => {
                if let Some(session) = &self.session {
                    session.input(text.as_bytes());
                }
            }
            CoreEvent::ClipboardStore(text) => {
                // Wired to arboard in M1; keep it so scripts can read it back.
                self.clipboard = Some(text);
            }
            CoreEvent::Bell => {
                if let Some(window) = &self.window {
                    window.request_user_attention(Some(
                        winit::window::UserAttentionType::Critical,
                    ));
                }
            }
            CoreEvent::ChildExit => {
                log::info!("terminx: shell exited");
                if let Some(window) = &self.window {
                    window.set_title(&format!("{} — exited", self.default_title));
                }
                if let Some(script) = &self.script {
                    script.fire(Hook::Exit, None);
                }
            }
        }
    }

    fn shutdown(&mut self) {
        if let Some(script) = &self.script {
            script.fire(Hook::Exit, None);
        }
        if let Some(session) = &self.session {
            session.shutdown();
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if !self.started {
            self.bootstrap(event_loop);
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Wakeup => self.on_core(CoreEvent::Wakeup),
            UserEvent::Core(core) => self.on_core(core),
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                self.shutdown();
                event_loop.exit();
            }
            WindowEvent::Resized(size) => self.on_resize(size),
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::ModifiersChanged(mods) => self.modifiers = mods.state(),
            WindowEvent::KeyboardInput { event, .. } => self.on_key(&event),
            WindowEvent::Focused(focused) => self.on_focus(focused),
            WindowEvent::ScaleFactorChanged { .. } => {
                // `Resized` follows; nothing to do here.
            }
            _ => {}
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        self.shutdown();
    }
}

fn cell_px(metrics: &CellMetrics) -> (u16, u16) {
    (
        metrics.cell_w.clamp(1, u16::MAX as u32) as u16,
        metrics.cell_h.clamp(1, u16::MAX as u32) as u16,
    )
}

fn grid_for(width: u32, height: u32, metrics: &CellMetrics) -> CellGrid {
    CellGrid {
        cols: ((width / metrics.cell_w.max(1)) as usize).max(1),
        rows: ((height / metrics.cell_h.max(1)) as usize).max(1),
    }
}

fn load_script(config: &Config) -> Option<ScriptEngine> {
    if !config.script.enabled || config.script.path.is_empty() {
        return None;
    }
    let path = std::path::Path::new(&config.script.path);
    if !path.exists() {
        log::warn!("terminx: script not found: {}", path.display());
        return None;
    }
    let mut engine = ScriptEngine::new();
    match engine.load_file(path) {
        Ok(()) => {
            log::info!("terminx: loaded script {}", path.display());
            Some(engine)
        }
        Err(err) => {
            log::error!("terminx: script failed to load: {err}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use terminx_render::CellMetrics;

    fn metrics() -> CellMetrics {
        CellMetrics {
            cell_w: 9,
            cell_h: 18,
            baseline: 14,
        }
    }

    #[test]
    fn grid_is_whole_cells_at_minimum_one() {
        let m = metrics();
        assert_eq!(grid_for(800, 400, &m), CellGrid { cols: 88, rows: 22 });
        assert_eq!(grid_for(0, 0, &m), CellGrid { cols: 1, rows: 1 });
        assert_eq!(grid_for(8, 8, &m), CellGrid { cols: 1, rows: 1 });
    }

    #[test]
    fn cell_px_is_clamped_to_16bit() {
        let m = CellMetrics {
            cell_w: u32::MAX,
            cell_h: 0,
            baseline: 0,
        };
        assert_eq!(cell_px(&m), (u16::MAX, 1));
    }
}
