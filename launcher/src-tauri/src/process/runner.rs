use super::*;

/// Warns in Logs before Play / Prepare Shaders when foreign
/// files (such as Victory/ReVictory or LarpCity shader packs) are mixed into
/// JULIA-NG's `shader-replace/` folder.
pub(super) fn warn_foreign_shaders(config: &Config, root: &Path, output: &mut Output) {
    let Some(dir) = crate::pcsetup::resolve_shader_replace_dir(config, root) else {
        return;
    };
    let audit = crate::pcsetup::audit_shader_replace(&dir);
    if audit.foreign_files.is_empty() {
        return;
    }
    let marker = if audit.has_victory_marker {
        " (Victory / ReVictory shader pack detected)"
    } else {
        ""
    };
    output.note(format!(
        "Warning: found {} foreign file(s) in shader-replace{marker} — foreign shader packs can cause missing pipelines or a black 3D world. Open System → Remove foreign shaders to clean it.",
        audit.foreign_files.len(),
    ));
}

pub(super) struct RunReport {
    pub(super) exit: ExitStatus,
    pub(super) pid: u32,
    pub(super) started: u64,
    pub(super) unknown_prepare: bool,
    pub(super) compatibility_mode: bool,
    pub(super) diagnostics: Diagnostics,
}

// Reserve the operation without holding the state mutex across setup, I/O
// or process waits. Early errors and worker completion both release it.
struct Operation(Runner);

impl Status {
    fn starting(kind: Kind) -> Self {
        Self {
            kind,
            active: true,
            message: String::new(),
            done: None,
            total: None,
            failed: false,
            cancelled: false,
            startup_error: None,
            crash: None,
        }
    }
}

impl Operation {
    // Consuming both the guard and status limits the worker to one final event.
    // Keep the slot reserved until that event has been published.
    fn finish(self, mut status: Status, message: String, emit: impl FnOnce(&Status)) {
        status.active = false;
        status.message = message;
        emit(&status);
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        *self.0.active.lock().unwrap() = Active::default();
    }
}

#[derive(Debug)]
struct Cancelled;
impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Operation canceled")
    }
}
impl std::error::Error for Cancelled {}

impl Runner {
    fn reserve(&self, kind: Kind) -> Result<Operation> {
        let mut active = self.active.lock().unwrap();
        ensure!(active.kind.is_none(), "An operation is already running");
        *active = Active {
            kind: Some(kind),
            cancelled: false,
        };
        Ok(Operation(self.clone()))
    }

    fn check_cancelled(&self) -> Result<()> {
        ensure!(!self.active.lock().unwrap().cancelled, Cancelled);
        Ok(())
    }

    pub fn busy(&self) -> bool {
        self.active.lock().unwrap().kind.is_some()
    }

    pub fn stop(&self) -> Result<()> {
        let mut active = self.active.lock().unwrap();
        if active.kind.is_some() {
            active.cancelled = true;
        }
        Ok(())
    }

    pub fn start(
        &self,
        app: AppHandle,
        base: &Path,
        config: Config,
        kind: Kind,
        changes: Values,
    ) -> Result<()> {
        let operation = self.reserve(kind)?;
        // The launcher no longer applies the NVIDIA driver profile. Keep the
        // kind for settings compatibility but never run the CLI for it.
        ensure!(
            kind != Kind::Profile,
            "NVIDIA driver profiles are no longer applied by the launcher"
        );
        config.validate()?;
        crate::platform::ready(base)?;
        let mut config = config;
        let ctx = LaunchContext::new(&mut config, kind)?;
        let root = runtime_dir(&config.paths.larp_exe)?;
        let launcher = crate::shortcut::launcher_path(&app)?;
        let installation = crate::instance::lock_runner(&app, &root, &launcher)?;
        let vendor = crate::hardware::detect().vendor_id;
        configure_for_vendor(&mut config, kind, vendor)?;
        self.check_cancelled()?;
        let first = planned(&ctx, &config, &root, kind, false)?;
        self.check_cancelled()?;
        if kind == Kind::Play {
            let changes = ctx.settings_changes(&config, changes);
            // An Intel GPU has no NVIDIA stack: never write a saved DLSS
            // upscaler, frame generator, Reflex or Neural Rendering setting it
            // would try (and fail) to load.
            let changes = if crate::hardware::intel() {
                settings::without_nvidia(&config.paths.data_dir, &changes)?
            } else {
                changes
            };
            settings::save(&config.paths.data_dir, &changes)?;
        }
        let logs = base.join("logs");
        fs::create_dir_all(&logs)?;
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(logs.join("launcher.log"))?;
        let mut output = Output {
            installation,
            app,
            log,
            history: self.history.clone(),
            status: Status::starting(kind),
        };
        let runner = self.clone();
        output.message(format!("Starting {}", kind.label()));
        thread::spawn(move || {
            let core = &config.paths.larp_exe;
            if kind == Kind::Play {
                let title = if config.paths.game_dir.as_os_str().is_empty() {
                    core.clone()
                } else {
                    config.paths.game_dir.join(config::GAME_EXE)
                };
                output.note(format!(
                    "{} • {} (runtime {})",
                    kind.label(),
                    title.display(),
                    config::CORE_DLL
                ));
            } else {
                match config::runtime_exe(core) {
                    Some(compiler) => {
                        output.note(format!("{} • {}", kind.label(), compiler.display()))
                    }
                    None => output.note(format!("{} • {}", kind.label(), core.display())),
                }
            }
            let result = runner.run(&ctx, first, &config, &root, &mut output);
            if kind == Kind::Play
                && config.launch.auto_minimize
                && let Some(window) = output.app.get_webview_window("main")
            {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
            let cancelled = runner.active.lock().unwrap().cancelled;
            // A signal delivery or wait error is a failure even after Stop.
            output.status.cancelled =
                cancelled && result.as_ref().err().is_none_or(|e| e.is::<Cancelled>());
            let message = if output.status.cancelled {
                if kind == Kind::Play {
                    "Game stopped".into()
                } else {
                    "Operation canceled".into()
                }
            } else {
                match result {
                    Ok(report)
                        if crate::platform::WRAPPED
                            && kind == Kind::Shaders
                            && report.diagnostics.preparation.cache_error =>
                    {
                        output.status.failed = true;
                        report
                            .diagnostics
                            .preparation
                            .outcome(&config.launch.prepare_mode)
                            .1
                    }
                    Ok(report) if report.exit.success() && report.compatibility_mode => {
                        "Shader translation finished in compatibility mode".into()
                    }
                    Ok(report)
                        if kind == Kind::Shaders
                            && report.exit.success()
                            && crate::platform::WRAPPED =>
                    {
                        let (failed, message) = report
                            .diagnostics
                            .preparation
                            .outcome(&config.launch.prepare_mode);
                        output.status.failed = failed;
                        message
                    }
                    Ok(report)
                        if (report.exit.success()
                            && report.diagnostics.preparation.incomplete())
                            || (report.exit.code() == Some(1)
                                && report.diagnostics.preparation.cache_error) =>
                    {
                        output.status.failed = true;
                        if let Some(total) = report.diagnostics.preparation.no_shaders {
                            output.status.done = Some(total);
                            output.status.total = Some(total);
                        }
                        "Shader preparation incomplete".into()
                    }
                    Ok(report) if report.exit.success() => format!("{} finished", kind.label()),
                    Ok(report) => {
                        output.status.failed = true;
                        let (message, startup_error, crash) =
                            diagnose_exit(kind, &report, &root, &config.paths.data_dir, vendor);
                        output.status.startup_error = startup_error;
                        output.status.crash = crash;
                        if let Some(hint) =
                            report.diagnostics.archive_hint(kind, report.exit.code())
                        {
                            output.note(message);
                            hint.to_owned()
                        } else {
                            message
                        }
                    }
                    Err(error) => {
                        output.status.failed = true;
                        format!("{error:#}")
                    }
                }
            };
            output.note(&message);
            operation.finish(output.status, message, |status| {
                let _ = output.app.emit("process-status", status);
            });
        });
        Ok(())
    }

    fn run(
        &self,
        ctx: &LaunchContext,
        mut first: Command,
        config: &Config,
        root: &Path,
        output: &mut Output,
    ) -> Result<RunReport> {
        let kind = output.status.kind;
        if apply_truekeys_compat(
            &mut first,
            kind,
            &config.paths.game_dir,
            ctx.mouse_override().as_deref(),
        ) {
            output.note(
                "TrueKeys files detected. Selected game-window mouse input for this launch (LARP_MOUSE_RAW_THREAD=0).",
            );
        }
        match kind {
            Kind::Play => {
                let bindings = &config.paths.bindings;
                if !bindings.as_os_str().is_empty() && !bindings.exists() {
                    output.note(format!(
                        "Saved key bindings file {} is missing. Using default bindings location.",
                        bindings.display()
                    ));
                }
                crate::pcsetup::repair_bundled_promoted_sidecars(config, root);
                warn_foreign_shaders(config, root, output);
                // Sync from the install folder first, then report only what the
                // title's own folder still lacks: that is where the game loads
                // its runtime DLLs from.
                if let Some(note) = crate::runtime_files::update_for_launch(root, &config.paths.game_dir) {
                    output.note(note);
                }
                let title_dir = if config.paths.game_dir.as_os_str().is_empty() {
                    config.paths.larp_exe.parent()
                } else {
                    Some(config.paths.game_dir.as_path())
                };
                if let Some(dir) = title_dir {
                    let missing = crate::runtime_files::missing(dir);
                    if !missing.is_empty() {
                        output.note(format!(
                            "Warning: missing runtime DLLs in {} ({}). The title runs through julia_core.dll and its shim DLLs and cannot load without them. Extract the full julia-ng-win64.zip archive.",
                            dir.display(),
                            missing.join(", ")
                        ));
                    }
                }
                if let Err(error) = write_standalone_julia_ini(&first, config, root) {
                    output.note(format!(
                        "Warning: could not update julia.ini in {}: {error:#}",
                        config.paths.game_dir.display()
                    ));
                }
            }
            Kind::Shaders => {
                crate::pcsetup::repair_bundled_promoted_sidecars(config, root);
                warn_foreign_shaders(config, root, output);
            }
            Kind::Profile => {}
        };
        let report = self.execute(
            first,
            output,
            kind == Kind::Play && config.launch.auto_minimize,
        )?;
        if self.should_translate(kind, &report, &config.launch.prepare_mode)? {
            output.status.done = None;
            output.status.total = None;
            output.message("Translating shaders in compatibility mode");
            output.note("This runtime uses translate. Compatibility mode may leave the gameplay cache unchanged.");
            self.check_cancelled()?;
            let fallback = planned(ctx, config, root, kind, true)?;
            let mut report = self.execute(fallback, output, false)?;
            report.compatibility_mode = true;
            return Ok(report);
        }
        Ok(report)
    }

    pub(super) fn should_translate(
        &self,
        kind: Kind,
        report: &RunReport,
        mode: &str,
    ) -> Result<bool> {
        let fallback = kind == Kind::Shaders
            && !report.exit.success()
            && report.unknown_prepare
            && !self.active.lock().unwrap().cancelled;
        if fallback {
            ensure!(
                mode != "balanced",
                "Balanced requires a newer JULIA-NG core. Update or choose Fast or Full."
            );
        }
        Ok(fallback)
    }

    fn execute(
        &self,
        command: Command,
        output: &mut Output,
        minimize_window: bool,
    ) -> Result<RunReport> {
        self.check_cancelled()?;
        let started = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let mut running = crate::platform::RunningChild::spawn(command, &mut output.installation)?;
        // The Unix wrapper's PID cannot identify a guest crash record.
        let pid = if !crate::platform::WRAPPED {
            running.child.id()
        } else {
            0
        };
        let stdout = running.child.stdout.take().unwrap();
        let stderr = running.child.stderr.take().unwrap();

        if output.status.kind == Kind::Play {
            output.message(if !crate::platform::WRAPPED {
                "Game running"
            } else {
                "Starting the Linux runner"
            });
            if !crate::platform::WRAPPED
                && minimize_window
                && let Some(window) = output.app.get_webview_window("main")
            {
                let _ = window.minimize();
            }
        } else if !output.status.message.starts_with("Translating") {
            output.message("Preparing shaders");
        }
        let (send, receive) = mpsc::sync_channel(256);
        let error_send = send.clone();
        thread::spawn(move || read_lines(stdout, "stdout", send));
        thread::spawn(move || read_lines(stderr, "stderr", error_send));
        let mut unknown_prepare = false;
        let mut diagnostics = Diagnostics::default();
        let mut guest_started = false;
        let mut exit = None;
        let mut disconnected = false;
        let mut exited_at = None;
        while exit.is_none() || !disconnected {
            let mut lines = Vec::new();
            match receive.recv_timeout(Duration::from_millis(60)) {
                Ok(line) => lines.push(line),
                Err(mpsc::RecvTimeoutError::Disconnected) => disconnected = true,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            for _ in 0..255 {
                match receive.try_recv() {
                    Ok(line) => lines.push(line),
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
            let mut update = None;
            for line in &lines {
                let lower = line.text.to_ascii_lowercase();
                if crate::platform::WRAPPED
                    && !guest_started
                    && output.status.kind == Kind::Play
                    && (lower.contains("larp_gpu::") || lower.contains("larp_loader::"))
                {
                    guest_started = true;
                    output.message("Game running");
                    if minimize_window && let Some(window) = output.app.get_webview_window("main") {
                        let _ = window.minimize();
                    }
                }
                diagnostics.observe(output.status.kind, line, &lower);
                if crate::platform::WRAPPED && output.status.kind == Kind::Shaders {
                    diagnostics.preparation.combined(line);
                }
                unknown_prepare |= unsupported_preparation(&lower);
                if output.status.kind == Kind::Shaders {
                    if let Some((done, total)) = progress(&line.text) {
                        output.status.done = Some(done);
                        output.status.total = Some(total);
                        update = Some(line.text.clone());
                    } else if lower.starts_with("containers ") || lower.starts_with("programs ") {
                        update = Some(line.text.clone());
                    }
                }
            }
            if !lines.is_empty() {
                output.lines(&lines);
            }
            if let Some(message) = update {
                output.message(message);
            }
            if exit.is_none() {
                let cancelled = self.active.lock().unwrap().cancelled;
                exit = match running.poll(cancelled) {
                    Ok(status) => status,
                    Err(error) => {
                        // A failed signal must surface promptly. Keep a reaper
                        // even when the runner outlives the operation.
                        thread::spawn(move || {
                            let _ = running.child.wait();
                        });
                        return Err(error);
                    }
                };
                if exit.is_some() {
                    output.installation.reaped();
                    exited_at = Some(Instant::now());
                }
            }
            if lines.is_empty()
                && exited_at.is_some_and(|time| time.elapsed() > Duration::from_secs(1))
            {
                break;
            }
            if disconnected && exit.is_none() {
                thread::sleep(Duration::from_millis(60));
            }
        }
        Ok(RunReport {
            exit: exit.unwrap(),
            pid,
            started,
            unknown_prepare,
            compatibility_mode: false,
            diagnostics,
        })
    }
}

/// Writes `<game_dir>\julia.ini` atomically so `game_scarlett_master.exe`
/// receives the active configuration when activated through
/// `Invoke-CommandInDesktopPackage` (which does not inherit parent env vars)
/// and continues to start independently outside the launcher.
fn write_standalone_julia_ini(command: &Command, config: &Config, root: &Path) -> Result<()> {
    let game_dir = &config.paths.game_dir;
    if game_dir.as_os_str().is_empty() || !game_dir.is_dir() {
        return Ok(());
    }
    let mut env_map = std::collections::BTreeMap::<String, String>::new();
    for (k, v) in command.get_envs() {
        let (Some(key), Some(val)) = (k.to_str(), v.and_then(|s| s.to_str())) else {
            continue;
        };
        if (key.starts_with("LARP_") || key.starts_with("JULIA_")) && !val.is_empty() {
            env_map.insert(key.to_owned(), val.to_owned());
        }
    }

    let shader_replace = crate::pcsetup::resolve_shader_replace_dir(config, root);
    let mut out = String::from("# Generated by JULIA-NG for standalone & package-identity execution\n[paths]\n");
    if !config.paths.cache_dir.as_os_str().is_empty() {
        out.push_str(&format!("cache_dir = {}\n", config.paths.cache_dir.display()));
    }
    if !config.paths.data_dir.as_os_str().is_empty() {
        out.push_str(&format!("data_dir = {}\n", config.paths.data_dir.display()));
    }
    if let Some(ref sr) = shader_replace {
        out.push_str(&format!("shader_replace_dir = {}\n", sr.display()));
    }

    out.push_str("\n[runtime]\n");
    let console = env_map
        .remove("LARP_CONSOLE")
        .unwrap_or_else(|| config.launch.console.clone());
    if !console.is_empty() {
        out.push_str(&format!("console = {console}\n"));
    }
    if let Some(card) = env_map.remove("LARP_CARD_BUDGET_MB") {
        out.push_str(&format!("card_budget_mb = {card}\n"));
    }
    if let Some(stream) = env_map.remove("LARP_STREAM_BUDGET_MB") {
        out.push_str(&format!("stream_budget_mb = {stream}\n"));
    }
    if config.launch.skip_intro {
        out.push_str("title_args = \"-skipToIIS\"\n");
    }

    // Paths already emitted under [paths] do not need duplicate [env] lines.
    for handled in ["LARP_CACHE_DIR", "LARP_DATA_DIR", "LARP_SHADER_REPLACE", "LARP_GAME_DIR"] {
        env_map.remove(handled);
    }
    if !env_map.is_empty() {
        out.push_str("\n[env]\n");
        for (key, val) in env_map {
            if !val.contains('\n') && !val.contains('\r') {
                out.push_str(&format!("{key} = {val}\n"));
            }
        }
    }

    let dest = game_dir.join("julia.ini");
    let mut temp = tempfile::Builder::new()
        .prefix(".julia-ini-")
        .tempfile_in(game_dir)?;
    std::io::Write::write_all(&mut temp, out.as_bytes())?;
    std::io::Write::flush(&mut temp)?;
    if dest.is_file() {
        let _ = fs::remove_file(&dest);
    }
    temp.persist(&dest).map_err(|e| e.error)?;
    Ok(())
}

#[test]
fn a_cancelled_reservation_does_not_cancel_the_next_operation() {
    let runner = Runner::default();
    let guard = runner.reserve(Kind::Shaders).unwrap();
    assert!(runner.reserve(Kind::Play).is_err());
    runner.stop().unwrap();
    assert!(runner.check_cancelled().is_err());
    assert!(runner.busy());
    drop(guard);
    runner.stop().unwrap();
    let _next = runner.reserve(Kind::Play).unwrap();
    assert!(runner.check_cancelled().is_ok());
}

#[test]
fn terminal_event_precedes_release_even_after_stop() {
    let runner = Runner::default();
    for cancelled in [false, true] {
        let guard = runner.reserve(Kind::Play).unwrap();
        let mut status = Status::starting(Kind::Play);
        if cancelled {
            runner.stop().unwrap();
        }
        status.cancelled = runner.active.lock().unwrap().cancelled;
        let mut events = Vec::new();
        guard.finish(status, "finished".into(), |s| {
            assert!(runner.busy());
            assert!(runner.reserve(Kind::Shaders).is_err());
            events.push(serde_json::to_value(s).unwrap());
        });
        assert!(!runner.busy());
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["active"], false);
        assert_eq!(events[0]["cancelled"], cancelled);
        assert_eq!(events[0]["message"], "finished");
    }
}
