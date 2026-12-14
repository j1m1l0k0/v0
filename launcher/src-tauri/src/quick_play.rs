//! No webview (and no automatic UI startup tasks) until Play fails.
use serde::Deserialize;
use tauri::{AppHandle, Listener, Manager, async_runtime};

use crate::{Config, Launcher, Reply, Values, process::Kind, start_process};

pub const ARG: &str = "--play";

fn start_saved(
    base: &std::path::Path,
    play: impl FnOnce(Config, Kind, Values) -> Reply<()>,
) -> Reply<()> {
    play(crate::reply(Config::load(base))?, Kind::Play, Values::new())
}

#[derive(Deserialize)]
struct Status {
    active: bool,
    failed: bool,
    message: String,
}

fn terminal(payload: &str) -> Option<Reply<()>> {
    let status: Status = serde_json::from_str(payload).ok()?;
    if status.active {
        None
    } else if status.failed {
        Some(Err(status.message))
    } else {
        Some(Ok(()))
    }
}

fn finish(app: AppHandle, result: Reply<()>) {
    match result {
        Ok(()) => app.exit(0),
        Err(error) => {
            *app.state::<Launcher>().startup_error.lock().unwrap() = Some(error);
            if let Err(error) = crate::open_launcher(&app) {
                eprintln!("{error}");
                app.exit(1);
            }
        }
    }
}

pub fn start(app: &AppHandle) {
    let handle = app.clone();
    // Register before starting. Spawning the child happens on the runner thread,
    // so even a successful command reply can be followed by a startup failure.
    let listener = app.listen("process-status", move |event| {
        if let Some(result) = terminal(event.payload()) {
            handle.unlisten(event.id());
            let app = handle.clone();
            // WebView2 creation must run outside synchronous event handlers.
            async_runtime::spawn_blocking(move || finish(app, result));
        }
    });
    let state = app.state::<Launcher>();
    let result = start_saved(&state.base, |config, kind, changes| {
        start_process(app.clone(), state.clone(), config, kind, changes)
    });
    if let Err(error) = result {
        app.unlisten(listener);
        finish(app.clone(), Err(error));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_current_options_and_propagates_preflight_errors_without_retrying() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        for skip in [false, true] {
            config.launch.skip_intro = skip;
            config.save(dir.path()).unwrap();
            let result = start_saved(dir.path(), |loaded, kind, changes| {
                assert_eq!(loaded.launch.skip_intro, skip);
                assert_eq!(kind, Kind::Play);
                assert!(changes.is_empty());
                Err("preflight failed".into())
            });
            assert_eq!(result.unwrap_err(), "preflight failed");
        }
        std::fs::write(dir.path().join("launcher-config.json"), "{").unwrap();
        let error =
            start_saved(dir.path(), |_, _, _| panic!("launched with invalid config")).unwrap_err();
        assert!(error.contains("launcher-config.json"));
    }

    #[test]
    fn fallback_shows_the_error_once_with_the_saved_settings() {
        let dir = tempfile::tempdir().unwrap();
        let state = Launcher::new(dir.path().to_owned());
        let config = Config {
            language: "fr".into(),
            ..Config::default()
        };
        config.save(dir.path()).unwrap();
        *state.startup_error.lock().unwrap() = Some("Select a game folder".into());
        let first = crate::load_bootstrap(&state).unwrap();
        assert_eq!(first.config.language, "fr");
        assert_eq!(first.notice.as_deref(), Some("Select a game folder"));
        assert!(crate::load_bootstrap(&state).unwrap().notice.is_none());
    }

    #[test]
    fn only_terminal_status_exits_or_opens_the_launcher() {
        assert_eq!(
            terminal(r#"{"active":true,"failed":false,"message":"Game running"}"#),
            None
        );
        assert_eq!(
            terminal(r#"{"active":false,"failed":false,"message":"Play finished"}"#),
            Some(Ok(()))
        );
        assert_eq!(
            terminal(
                r#"{"active":false,"failed":true,"message":"Starting vodka.exe: access denied","startupError":null}"#
            ),
            Some(Err("Starting vodka.exe: access denied".into()))
        );
    }
}
