//! TerminX — a fast, highly customizable terminal emulator.

mod app;
mod input;

use winit::event_loop::EventLoop;

use app::{App, UserEvent};

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let config = terminx_config::Config::load();

    let event_loop = EventLoop::<UserEvent>::with_user_event().build()?;
    let mut app = App::new(config, event_loop.create_proxy());
    event_loop.run_app(&mut app)?;

    Ok(())
}
