# TerminX

![TerminX logo](terminx.png)

**The better Windows terminal.** A fast, GPU-accented terminal emulator written in Rust, with
deep customisation through layered TOML configuration and an embedded Rhai scripting engine.

> **Status: active rewrite.** This branch (`rust-rewrite`) contains the new Rust implementation.
> It runs today on Linux/X11 (development platform); Windows via ConPTY is the primary target
> and is on the roadmap. The legacy Python prototype lives on `main` under `Terminalapp/`.

---

## Install

### Windows (PowerShell)

```powershell
git clone -b rust-rewrite https://github.com/TerminX-win/TerminX.git
cd TerminX
powershell -ExecutionPolicy Bypass -File install.ps1
```

The script installs Rust via rustup if needed, warns if the Visual Studio C++ toolset is
missing (with a download link), builds the release binary, installs `terminx.exe` to
`%LOCALAPPDATA%\Programs\TerminX`, adds it to your user PATH, and verifies the result with
`terminx --version`.

- Flags: `-Prefix DIR` (custom install dir), `-NoPath` (leave PATH alone), `-Uninstall`
- Requires Windows 10 1809+ (ConPTY); Windows 11 recommended
- Opens PowerShell by default when no shell is configured

### Linux / macOS (bash)

```bash
git clone -b rust-rewrite https://github.com/TerminX-win/TerminX.git
cd TerminX
./install.sh
```

Same flow: rustup if needed, system build dependencies through your package manager
(pacman / apt / dnf / zypper / apk — only when something is actually missing), release
build, install to `~/.local/bin`, an offer to add it to your PATH, and a
`terminx --version` self-check.

- Flags: `--prefix DIR`, `--no-deps` (skip package installation), `--no-path`,
  `--uninstall`
- macOS: needs the Xcode Command Line Tools; the script detects this and tells you
  the exact command to run

> Replace `-b rust-rewrite` with nothing once this branch is merged to `main`.

---

## Features

### Implemented and verified today

| Area | Feature |
| --- | --- |
| **Rendering** | GPU rendering via `wgpu` (Vulkan/Metal/DX12/GL) — background rect + glyph-quad pipelines, batched into two draw calls per frame |
| **Text** | `fontdue` glyph rasterization into a shelf-packed R8 atlas, rasterized on demand; system font probing (`Consolas` on Windows, DejaVu/Liberation elsewhere), configurable path/size/line-height |
| **Colors** | Full xterm palette: 16 named ANSI colors, 256-color cube, 256-grayscale ramp, truecolor (RGB), bright/dim variants, bold/italic/underline attributes, background highlighting — resolved through the theme layer |
| **Theme** | Brand green-on-black default (`#00ff00` on `#000000`), fully overridable `#rrggbb` palette per slot |
| **VT engine** | Battle-tested `alacritty_terminal` — full ANSI/VT parsing, alternate screen, mouse modes, DEC modes, 10 000-line scrollback (configurable) |
| **PTY** | `portable-pty` session with coalesced wakeups (frame skipping under burst output), clean shutdown that reaps the child |
| **Input** | Complete keyboard→VT translation: xterm modifier encoding (`CSI 1;5A` …), application cursor/numeric keypad modes (DECCKM/DECKPAM), Ctrl control bytes, Enter/Tab/Backspace/Delete, F-keys, Alt-as-ESC prefix |
| **Window** | Live resize with grid reflow + PTY resize, title, decorations, maximized startup, DPI-aware cell metrics |
| **Config** | Layered TOML (`$TERMINX_CONFIG` → `<config dir>/terminx/config.toml` → built-in defaults); every section defaults independently, partial configs always work |
| **Scripting** | Embedded Rhai engine with `startup` / `key` / `exit` hooks; a `key` hook returning `true` consumes the keystroke (full input interception) |
| **Lifecycle** | Focus in/out I/O sequences (focus reporting), clean exit on window close, panic-free startup with missing script/font |

### Roadmap (not yet implemented)

| Priority | Feature |
| --- | --- |
| M1 | **Clipboard** — copy/paste, selection → clipboard (`arboard`; winit 0.30 has no clipboard API) |
| M1 | **Mouse reporting & selection** — drag-select, scroll-wheel in alternate screen, SGR mouse mode passthrough |
| M1 | **Scrollback viewport** — wheel scrolling through history (history is captured; viewport scroll is not) |
| M1 | **Config hot-reload** — `notify` watcher already a dependency |
| M2 | **Windows ConPTY backend** — primary target; platform abstraction is in place (`portable-pty`) |
| M2 | **Tabs & splits** — key chords are reserved in config (`"ctrl+shift+t" = "new-tab"`) |
| M2 | **IME / complex text input** |
| M2 | **Damage-based partial redraws** — currently full-frame redraw, which is already fast |
| M3 | **Hyperlinks, OSC 52 clipboard, bracketed paste, ligatures, bold/italic font synthesis** |

---

## Build from source (manual)

The installers above do exactly this; run it by hand when developing.

Requires Rust 1.85+ (developed on 1.96).

```bash
# Debug
cargo run --release -p terminx

# Tests (23 passing across the workspace)
cargo test --workspace

# Lint
cargo clippy --workspace --all-targets
```

Linux build dependencies: `libxkbcommon`, X11 or Wayland client libs, Vulkan or GL drivers.
Windows: no extra dependencies — `wgpu` picks up DX12, and the font probe finds
`C:\Windows\Fonts\consola.ttf`.

---

## Configuration

Search order:

1. `$TERMINX_CONFIG` (explicit file path)
2. `<config dir>/terminx/config.toml` (e.g. `~/.config/terminx/config.toml`)
3. Built-in defaults — a missing config is not an error

Every section is optional; any subset you write merges over the defaults.

```toml
[window]
width = 1100            # initial inner width, px
height = 720
title = "TerminX"
decorations = true
maximized = false

[font]
path = ""               # empty = probe system fonts (Consolas, DejaVu Sans Mono, …)
size = 15.0             # glyph pixel size
line_height = 1.2       # multiplier over the font's natural line height

[shell]
program = ""            # empty = platform default login shell
args = []
working_directory = ""  # empty = inherit TerminX's cwd

[terminal]
scrollback = 10000      # lines of history

[theme]
background = "#000000"
foreground = "#00ff00"  # TerminX green
cursor = "#00ff00"
cursor_text = "#000000"
selection = "#004400"
palette = [             # 16 ANSI slots: normal then bright
  "#000000", "#ff5555", "#50fa7b", "#f1fa8c",
  "#bd93f9", "#ff79c6", "#8be9fd", "#bbbbbb",
  "#555555", "#ff6e6e", "#69ff94", "#ffffa5",
  "#d6acff", "#ff92df", "#a4ffff", "#ffffff",
]

[script]
enabled = true
path = "terminx.rhai"   # resolved relative to the config dir

# Reserved for M2 — parsed, not yet dispatched:
# [keys]
# "ctrl+shift+t" = "new-tab"
```

---

## Scripting

TerminX embeds [Rhai](https://rhai.rs), a fast sandboxed scripting language. The script file
(default `terminx.rhai` next to your config) can register three hooks:

```rhai
// Fired once after the window and PTY are up.
startup || {
    print("TerminX ready");
};

// Fired for every key press. The payload is a map:
//   key   — logical key name, e.g. "a", "F5", "ArrowUp"
//   text  — text the key would produce ("" for non-text keys)
//   ctrl, alt, shift, super — bool modifiers
// Return TRUE to consume the keystroke: it never reaches the shell.
key || |event| {
    if event.ctrl && event.shift && event.key == "b" {
        // your custom action here
        return true;    // swallow Ctrl+Shift+B
    }
    false               // let everything else through
};

// Fired on clean shutdown (window closed or session ended).
exit || {
    print("bye");
};
```

Hooks are optional — a script that registers none is a no-op, and a missing script file logs a
warning and continues. Script errors never crash the terminal.

---

## Architecture

Five crates, one workspace:

```
crates/
├── terminx          # binary: winit event loop, input→VT translation, app wiring
├── terminx-core     # PTY session (portable-pty) + alacritty_terminal grid, event sink
├── terminx-config   # layered TOML config, all sections with independent defaults
├── terminx-render   # wgpu pipelines, fontdue atlas, theme resolution, cell metrics
└── terminx-script   # Rhai engine, hook registry, key-event payloads
```

**Data flow:**

```
keypress ──► winit ──► input::translate ──► PTY ──► shell
                          ▲ (script key hook can consume first)

PTY output ──► alacritty_terminal::Term ──► EventSink ──► wakeup (coalesced)
                                                      │
render loop ◄── winit about_to_wait ◄─────────────────┘
      │
      └──► Renderer::render(term) ──► wgpu (2 draw calls: rects, glyphs)
```

Design notes:

- **Coalesced wakeups** — the PTY reader sets an atomic flag and sends at most one wakeup at a
  time, so a `yes`-style flood costs one event-loop wakeup per frame, not per chunk.
- **Two pipelines** — background rectangles and glyph quads share one vertex format; the whole
  frame is two instanced draws plus a clear.
- **Pixel-space coordinates** — a single viewport uniform maps cell space to pixels; no matrix
  stack, no per-frame allocation.
- **`Term` behind a fair mutex** — shared between the PTY thread and render thread; contention
  is bounded because the renderer only locks once per frame.

---

## Performance posture

- Release profile: LTO, `opt-level = 3`, strip, `panic = "abort"`.
- Full-frame redraw of a 110×34 grid is two draw calls; damage tracking is a future optimisation,
  not a current necessity.
- Glyph atlas rasterizes each glyph once, on demand; cache hits are pure vertex-data writes.
- No heap allocation in the render loop after startup (vertex buffers are reused).

---

## Platform support

| Platform | Status |
| --- | --- |
| Linux (X11) | ✅ developed and tested here |
| Linux (Wayland) | expected to work (winit + wgpu), untested |
| Windows (ConPTY) | 🚧 primary target; `portable-pty` provides ConPTY, font probe includes Consolas — needs a test pass |

---

## License

TerminX is licensed under the **MIT License** — see [`LICENSE`](LICENSE).
