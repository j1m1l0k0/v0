// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only logging of story-mode activity during a session, so a shared log shows which game
//! scripts story events (character phone calls, texts, mission triggers) start and stop.
//!
//! Nothing here changes the game: it only lists `g_scr_threads` every [`SCAN_INTERVAL`] and logs
//! the full list once, then every script that starts or ends. Stopping story scripts safely needs
//! these names first (killing the wrong one breaks story mode until a reload).

use std::collections::HashSet;
use std::time::{Duration, Instant};

use vicelink_game::missions::{ScriptThreadInfo, list_script_threads};
use vicelink_game::rva::RvaTable;

use crate::logger::LogHandle;
use crate::sync::{SessionStartInfo, SyncModule, TickCtx};

/// How often running scripts are listed.
pub const SCAN_INTERVAL: Duration = Duration::from_secs(2);
/// At most this many start/end lines per scan (a loading screen can churn dozens).
const MAX_LINES_PER_SCAN: usize = 200;
/// Script hashes per line in the full listing.
const HASHES_PER_LINE: usize = 16;

pub struct StoryWatchModule {
    logger: Option<LogHandle>,
    last_scan: Option<Instant>,
    /// `None` until the first scan of the session (which logs the full list).
    known: Option<HashSet<(u32, u32)>>,
}

impl StoryWatchModule {
    pub fn new(logger: Option<LogHandle>) -> Self {
        Self { logger, last_scan: None, known: None }
    }

    fn log(&self, ctx_logger: Option<&LogHandle>, msg: String) {
        if let Some(l) = ctx_logger.or(self.logger.as_ref()) {
            l.info(msg);
        }
    }
}

pub(crate) fn scan(title_base: u64, rvas: &RvaTable) -> Vec<ScriptThreadInfo> {
    let threads = rvas.get("g_scr_threads").unwrap_or(0);
    if title_base == 0 || threads == 0 {
        return Vec::new();
    }
    list_script_threads(
        (title_base + threads) as usize,
        rvas.get("scr_thread_script_hash").unwrap_or(0x2B8) as usize,
        rvas.get("scr_thread_state").unwrap_or(0x344) as usize,
        rvas.get("scr_thread_id").unwrap_or(0x348) as usize,
    )
}

/// Lines for scripts in `now` but not `before` (started) and the reverse (ended).
pub fn diff_lines(before: &HashSet<(u32, u32)>, now: &[ScriptThreadInfo]) -> Vec<String> {
    let cur: HashSet<(u32, u32)> = now.iter().map(|t| (t.script_hash, t.thread_id)).collect();
    let mut lines: Vec<String> = now
        .iter()
        .filter(|t| !before.contains(&(t.script_hash, t.thread_id)))
        .map(|t| format!("[story] script started 0x{:08X} (thread {}, state {})", t.script_hash, t.thread_id, t.state & 0xFF))
        .collect();
    let mut ended: Vec<&(u32, u32)> = before.difference(&cur).collect();
    ended.sort_unstable();
    lines.extend(ended.into_iter().map(|(h, id)| format!("[story] script ended 0x{h:08X} (thread {id})")));
    lines
}

impl SyncModule for StoryWatchModule {
    fn name(&self) -> &'static str {
        "story_watch"
    }

    fn attach_logger(&mut self, logger: LogHandle) {
        self.logger = Some(logger);
    }

    fn on_session_start(&mut self, _info: &SessionStartInfo) {
        self.last_scan = None;
        self.known = None;
    }

    fn on_session_end(&mut self, _reason: &str) {
        self.known = None;
    }

    fn on_tick(&mut self, ctx: &mut TickCtx<'_>) {
        if ctx.game.is_none() || ctx.budget.overrun() {
            return;
        }
        if self.last_scan.is_some_and(|t| ctx.now.saturating_duration_since(t) < SCAN_INTERVAL) {
            return;
        }
        self.last_scan = Some(ctx.now);
        let threads = scan(ctx.title_base, ctx.rvas);
        if threads.is_empty() {
            return;
        }
        match self.known.take() {
            None => {
                self.log(ctx.logger, format!("[story] {} scripts running at session start:", threads.len()));
                for chunk in threads.chunks(HASHES_PER_LINE) {
                    let list: Vec<String> =
                        chunk.iter().map(|t| format!("0x{:08X}#{}", t.script_hash, t.thread_id)).collect();
                    self.log(ctx.logger, format!("[story]   {}", list.join(" ")));
                }
            }
            Some(before) => {
                let lines = diff_lines(&before, &threads);
                let extra = lines.len().saturating_sub(MAX_LINES_PER_SCAN);
                for l in lines.into_iter().take(MAX_LINES_PER_SCAN) {
                    self.log(ctx.logger, l);
                }
                if extra > 0 {
                    self.log(ctx.logger, format!("[story] ... {extra} more script changes this scan"));
                }
            }
        }
        self.known = Some(threads.iter().map(|t| (t.script_hash, t.thread_id)).collect());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(h: u32, id: u32) -> ScriptThreadInfo {
        ScriptThreadInfo { script_hash: h, thread_id: id, state: 0 }
    }

    #[test]
    fn diff_reports_started_and_ended_scripts() {
        let before: HashSet<(u32, u32)> = [(0xA, 1), (0xB, 2)].into_iter().collect();
        let lines = diff_lines(&before, &[t(0xA, 1), t(0xC, 3)]);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("started 0x0000000C (thread 3"));
        assert!(lines[1].contains("ended 0x0000000B (thread 2)"));
        assert!(diff_lines(&before, &[t(0xA, 1), t(0xB, 2)]).is_empty());
    }
}
