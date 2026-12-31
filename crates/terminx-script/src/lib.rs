//! TerminX scripting layer: an embedded Rhai engine for high-level
//! customisation — hooks, custom key handlers and statusline logic.
//!
//! ```rhai
//! // terminx.rhai
//! on("startup", |_x| {
//!     print("welcome to TerminX");
//!     false            // return true to consume a `key` event
//! });
//! ```

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use rhai::{Dynamic, Engine, FnPtr, Scope, AST};

/// Events a script can subscribe to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Hook {
    /// Fired once after startup.
    Startup,
    /// Fired for every key chord before default handling; return `true` to
    /// consume the key.
    Key,
    /// Fired when the child shell exits.
    Exit,
}

impl Hook {
    pub fn name(self) -> &'static str {
        match self {
            Hook::Startup => "startup",
            Hook::Key => "key",
            Hook::Exit => "exit",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        match name {
            "startup" => Some(Hook::Startup),
            "key" => Some(Hook::Key),
            "exit" => Some(Hook::Exit),
            _ => None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ScriptError {
    #[error("failed to read script {path}: {err}")]
    Io { path: String, err: std::io::Error },
    #[error("script error in {path}: {err}")]
    Eval { path: String, err: Box<rhai::EvalAltResult> },
}

type HookMap = HashMap<Hook, Vec<FnPtr>>;

/// Shared scripting engine. `FnPtr` callbacks are `Send + Sync`, so the whole
/// engine can move across threads.
pub struct ScriptEngine {
    engine: Engine,
    ast: Option<AST>,
    scope: Mutex<Scope<'static>>,
    hooks: Arc<Mutex<HookMap>>,
}

impl Default for ScriptEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl ScriptEngine {
    pub fn new() -> Self {
        let mut engine = Engine::new();
        // Keep runaway scripts from freezing the terminal.
        engine.set_max_expr_depths(64, 64);
        engine.set_max_operations(250_000);

        Self {
            engine,
            ast: None,
            scope: Mutex::new(Scope::new()),
            hooks: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Load and evaluate a script file, registering its hooks.
    pub fn load_file(&mut self, path: &Path) -> Result<(), ScriptError> {
        let source = std::fs::read_to_string(path)
            .map_err(|err| ScriptError::Io { path: path.display().to_string(), err })?;
        self.load_source(&source, &path.display().to_string())
    }

    /// Load script source. Top-level `on("hook", callback)` calls register
    /// callbacks; top-level code runs immediately.
    pub fn load_source(&mut self, source: &str, name: &str) -> Result<(), ScriptError> {
        let hooks = Arc::new(Mutex::new(HashMap::<Hook, Vec<FnPtr>>::new()));

        // `on(hook_name, callback)` registers callbacks into the shared map.
        let sink = Arc::clone(&hooks);
        self.engine.register_fn(
            "on",
            move |hook: String, callback: FnPtr| -> Result<(), Box<rhai::EvalAltResult>> {
                let hook = Hook::parse(&hook)
                    .ok_or_else(|| format!("unknown hook '{hook}' (expected startup|key|exit)"))?;
                sink.lock().unwrap().entry(hook).or_default().push(callback);
                Ok(())
            },
        );

        let ast = self
            .engine
            .compile(source)
            .map_err(|err| ScriptError::Eval { path: name.to_string(), err: err.into() })?;

        {
            let mut scope = self.scope.lock().unwrap();
            self.engine
                .run_ast_with_scope(&mut scope, &ast)
                .map_err(|err| ScriptError::Eval { path: name.to_string(), err })?;
        }

        // Point the live hook map at the freshly registered callbacks.
        self.hooks = hooks;
        self.ast = Some(ast);
        Ok(())
    }

    /// Fire a hook with an optional dynamic payload (e.g. the key chord).
    ///
    /// Returns `true` if any callback returned `true` (event consumed).
    pub fn fire(&self, hook: Hook, payload: Option<Dynamic>) -> bool {
        let Some(ast) = &self.ast else { return false };
        let Some(callbacks) = self.hooks.lock().unwrap().get(&hook).cloned() else {
            return false;
        };

        let mut consumed = false;
        for cb in callbacks {
            let arg = payload.clone().unwrap_or(Dynamic::UNIT);
            match cb.call::<bool>(&self.engine, ast, (arg,)) {
                Ok(true) => consumed = true,
                Ok(false) => {}
                Err(err) => {
                    log::warn!("terminx script: hook '{}' failed: {err}", hook.name());
                }
            }
        }
        consumed
    }

    /// `true` when a script is loaded and hooks may fire.
    pub fn is_loaded(&self) -> bool {
        self.ast.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    #[test]
    fn startup_hook_runs() {
        let flag = Arc::new(AtomicBool::new(false));
        let mut eng = ScriptEngine::new();
        let f = flag.clone();
        // A script whose startup hook flips a Rust-side flag via print capture
        // is overkill for a unit test; just verify registration + fire.
        eng.load_source(
            r#"on("startup", |x| { x == "go" });"#,
            "test",
        )
        .unwrap();
        assert!(eng.fire(Hook::Startup, Some("go".into())));
        assert!(!eng.fire(Hook::Exit, None));
        let _ = f;
    }

    #[test]
    fn unknown_hook_is_error() {
        let mut eng = ScriptEngine::new();
        assert!(eng.load_source(r#"on("nope", |_| { false });"#, "test").is_err());
    }

    #[test]
    fn key_hook_can_consume() {
        let mut eng = ScriptEngine::new();
        eng.load_source(r#"on("key", |e| e == "ctrl+shift+b");"#, "t").unwrap();
        assert!(eng.fire(Hook::Key, Some("ctrl+shift+b".into())));
        assert!(!eng.fire(Hook::Key, Some("a".into())));
    }
}
