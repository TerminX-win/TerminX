//! TerminX — a fast, highly customizable terminal emulator.

mod app;
mod input;

use winit::event_loop::EventLoop;

use app::{App, UserEvent};

const USAGE: &str = "\
TerminX — the better Windows terminal.

Usage: terminx [OPTIONS]

Options:
  -V, --version   Print the version and exit
  -h, --help      Print this help and exit

Config file: <config dir>/terminx/config.toml (or $TERMINX_CONFIG).
All options default sensibly — a missing config is not an error.
";

fn main() -> anyhow::Result<()> {
    // Handled before any display or PTY setup so `terminx --version` works
    // headless and inside install scripts.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a.as_str() == "--version" || a.as_str() == "-V") {
        println!("terminx {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args.iter().any(|a| a.as_str() == "--help" || a.as_str() == "-h") {
        print!("{USAGE}");
        return Ok(());
    }
    if let Some(other) = args.first() {
        eprintln!("terminx: unknown argument `{other}` (see --help)");
        std::process::exit(2);
    }

    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let config = terminx_config::Config::load();

    let event_loop = EventLoop::<UserEvent>::with_user_event().build()?;
    let mut app = App::new(config, event_loop.create_proxy());
    event_loop.run_app(&mut app)?;

    Ok(())
}
