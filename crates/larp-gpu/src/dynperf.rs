//! Dynamic performance: one controller that keeps the frame time near the
//! rate the title is paced at, by moving the upscaler's render scale one
//! step at a time.
//!
//! Why the render scale: it is the only GPU lever that can change while the
//! title runs without a restart (`dlss::ask_scale` is taken at the title's
//! frame reset), and its cost is the part that scales with the pixels
//! drawn. The model is `cost ≈ a + b·s²`; for the `b` part the scale that
//! would hit the budget is `s·sqrt(target/measured)`. Rather than jumping
//! there on a noisy estimate, the controller moves at most one quality
//! preset per hold window (the presets the upscaler already knows: 1, 0.77,
//! 2/3, 0.58, 1/2, 1/3), which bounds the overshoot to one step.
//!
//! Asymmetric on purpose (the standard dynamic-resolution shape):
//! - down after 2 consecutive seconds over 108% of the budget, and only
//!   when the CPU spent at least half the frame waiting for the GPU:
//!   otherwise the frame is CPU- or display-bound and fewer pixels buy
//!   nothing;
//! - up only after 6 consecutive seconds under 80%, and never above the
//!   player's own setting, which is the ceiling.
//! Each change holds for 3 seconds so the next measurement reflects it.

use std::sync::Mutex;

/// Render-scale steps, ascending: the upscaler's own quality choices.
const STEPS: [f32; 6] = [1.0 / 3.0, 0.5, 0.58, 2.0 / 3.0, 0.77, 1.0];
/// Seconds ignored after the first samples (startup stalls say nothing).
const WARM_TICKS: u32 = 5;
/// Consecutive seconds over budget before stepping down.
const DOWN_TICKS: u32 = 2;
/// Consecutive seconds with headroom before stepping up.
const UP_TICKS: u32 = 6;
/// Seconds a change is held before the controller may move again.
const HOLD_TICKS: u32 = 3;
/// Over 108% of the frame budget: late for real, not measurement noise.
const OVER_RATIO: f64 = 1.08;
/// Under 80%: enough headroom that one more step is expected to fit.
const UNDER_RATIO: f64 = 0.80;
/// The share of a frame spent waiting for the GPU below which the frame is
/// taken as CPU- or display-bound.
const GPU_BOUND_SHARE: f64 = 0.5;

/// What the controller sees once a second.
pub struct Input {
    /// The render scale in effect now ([`crate::dlss::asked_scale`]), after
    /// the console's limits.
    pub asked_scale: f32,
    /// The player's own scale ([`crate::dlss::player_scale`]): the ceiling.
    pub player_scale: f32,
    /// Average frame time over the last second, milliseconds.
    pub ms: f64,
    /// Of `ms`, the part the CPU spent waiting for the GPU, milliseconds.
    pub gpu_wait_ms: f64,
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Decision {
    Hold,
    Down(f32),
    Up(f32),
}

pub struct Controller {
    target_us: f64,
    /// The player's own scale: the controller never goes above it.
    ceiling: f32,
    /// The scale last applied (or adopted from the player).
    current: f32,
    floor: f32,
    ewma_us: f64,
    warm: u32,
    over: u32,
    under: u32,
    hold: u32,
}

impl Controller {
    pub fn new(target_fps: u32, floor: f32, player_scale: f32) -> Self {
        let ceiling = player_scale.clamp(STEPS[0], STEPS[STEPS.len() - 1]);
        Self {
            target_us: 1_000_000.0 / f64::from(target_fps.max(1)),
            ceiling,
            current: ceiling,
            floor: floor.clamp(STEPS[0], ceiling),
            ewma_us: 0.0,
            warm: 0,
            over: 0,
            under: 0,
            hold: HOLD_TICKS,
        }
    }

    pub fn set_target(&mut self, target_fps: u32) {
        let target = 1_000_000.0 / f64::from(target_fps.max(1));
        if (target - self.target_us).abs() > 1.0 {
            self.target_us = target;
            self.over = 0;
            self.under = 0;
        }
    }

    /// One second of measurement.
    pub fn tick(&mut self, input: &Input) -> Decision {
        if !(input.ms.is_finite() && input.ms > 0.0) {
            return Decision::Hold;
        }
        // A change of the player's own scale is the only thing that moves the
        // ceiling: our own steps change `asked`, never the player's value.
        if (input.player_scale - self.ceiling).abs() > 1e-3 {
            self.ceiling = input.player_scale.clamp(STEPS[0], STEPS[STEPS.len() - 1]);
            self.current = self.ceiling;
            self.floor = self.floor.min(self.ceiling);
            self.over = 0;
            self.under = 0;
            self.hold = HOLD_TICKS;
            // The samples before belonged to another render size.
            self.ewma_us = 0.0;
            self.warm = 0;
            return Decision::Hold;
        }
        // A 0.7/0.3 average: one second of noise may not move a decision,
        // but a sustained change is followed within two seconds.
        self.ewma_us = if self.warm == 0 {
            input.ms * 1000.0
        } else {
            self.ewma_us * 0.7 + input.ms * 1000.0 * 0.3
        };
        self.warm = self.warm.saturating_add(1);
        if self.warm <= WARM_TICKS {
            return Decision::Hold;
        }
        if self.hold > 0 {
            self.hold -= 1;
            return Decision::Hold;
        }
        let gpu_share = (input.gpu_wait_ms / input.ms).clamp(0.0, 1.0);
        if self.ewma_us > self.target_us * OVER_RATIO && gpu_share >= GPU_BOUND_SHARE {
            self.over += 1;
        } else {
            self.over = 0;
        }
        if self.ewma_us < self.target_us * UNDER_RATIO {
            self.under += 1;
        } else {
            self.under = 0;
        }
        if self.over >= DOWN_TICKS
            && let Some(scale) = self.next_down()
        {
            self.commit(scale);
            return Decision::Down(scale);
        }
        if self.under >= UP_TICKS
            && self.current < self.ceiling
            && let Some(scale) = self.next_up()
        {
            self.commit(scale);
            return Decision::Up(scale);
        }
        Decision::Hold
    }

    fn next_down(&self) -> Option<f32> {
        STEPS
            .iter()
            .rev()
            .copied()
            .find(|&step| step < self.current - 1e-4 && step >= self.floor - 1e-4)
    }

    fn next_up(&self) -> Option<f32> {
        STEPS
            .iter()
            .copied()
            .find(|&step| step > self.current + 1e-4 && step <= self.ceiling + 1e-4)
            // A ceiling between two presets is restored exactly.
            .or_else(|| (self.current < self.ceiling - 1e-4).then_some(self.ceiling))
    }

    fn commit(&mut self, scale: f32) {
        self.current = scale;
        self.over = 0;
        self.under = 0;
        self.hold = HOLD_TICKS;
    }
}

static STATE: Mutex<Option<Controller>> = Mutex::new(None);

fn enabled() -> bool {
    std::env::var("LARP_DYN_PERF").is_ok_and(|value| {
        matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true")
    })
}

/// The lowest scale the controller may choose (`LARP_DYN_PERF_MIN`, default
/// 1/2: never below the "performance" preset on its own).
fn floor_from(value: Option<&str>) -> f32 {
    value
        .and_then(|value| value.trim().parse::<f32>().ok())
        .filter(|value| value.is_finite())
        .map_or(0.5, |value| value.clamp(STEPS[0], 1.0))
}

fn floor() -> f32 {
    floor_from(std::env::var("LARP_DYN_PERF_MIN").ok().as_deref())
}

/// The frame rate to keep: `LARP_DYN_PERF_TARGET`, else the title's own cap,
/// else a sixtieth.
fn target_fps() -> u32 {
    std::env::var("LARP_DYN_PERF_TARGET")
        .ok()
        .and_then(|value| value.trim().parse::<u32>().ok())
        .filter(|fps| (10..=480).contains(fps))
        // 0 in the cap means "no cap", as it does for the title's clock.
        .or_else(|| crate::frame::configured_fps().filter(|fps| (10..=480).contains(fps)))
        .unwrap_or(60)
}

/// Once a second, from the present meter (`host::Meter::frame`): decides and
/// applies. Only measured levers move: the upscaler's render scale, through
/// the same request the settings menu uses.
pub fn tick(ms: f64, gpu_wait_ms: f64) {
    if !enabled() || !crate::dlss::answers() {
        return;
    }
    let asked = crate::dlss::asked_scale();
    let player = crate::dlss::player_scale();
    let target = target_fps();
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let controller = state.get_or_insert_with(|| Controller::new(target, floor(), player));
    controller.set_target(target);
    match controller.tick(&Input { asked_scale: asked, player_scale: player, ms, gpu_wait_ms }) {
        Decision::Hold => {}
        Decision::Down(scale) | Decision::Up(scale) => {
            tracing::info!(
                scale,
                previous = asked,
                frame_ms = format_args!("{ms:.2}"),
                gpu_wait_ms = format_args!("{gpu_wait_ms:.2}"),
                target_fps = target,
                "dynamic scale: moving the upscaler render scale"
            );
            crate::dlss::ask_dynamic_scale(f64::from(scale));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Controller, Decision, Input, floor_from};

    fn input(asked: f32, ms: f64, gpu: f64) -> Input {
        input_at(asked, asked, ms, gpu)
    }

    fn input_at(asked: f32, player: f32, ms: f64, gpu: f64) -> Input {
        Input { asked_scale: asked, player_scale: player, ms, gpu_wait_ms: gpu }
    }

    /// Feeds `seconds` ticks of the same measurement, returning the decisions.
    fn run(controller: &mut Controller, seconds: u32, sample: &Input) -> Vec<Decision> {
        (0..seconds).map(|_| controller.tick(sample)).collect()
    }

    /// Like [`run`], but mirrors the actuator: the next tick sees the scale
    /// the controller last applied, as `dlss::ask_scale` would make it.
    fn run_moving(controller: &mut Controller, seconds: u32, mut sample: Input) -> Vec<Decision> {
        let mut decisions = Vec::with_capacity(seconds as usize);
        for _ in 0..seconds {
            let decision = controller.tick(&sample);
            if let Decision::Down(scale) | Decision::Up(scale) = decision {
                sample.asked_scale = scale;
            }
            decisions.push(decision);
        }
        decisions
    }

    fn changes(decisions: &[Decision]) -> Vec<Decision> {
        decisions
            .iter()
            .filter(|d| !matches!(d, Decision::Hold))
            .cloned()
            .collect()
    }

    #[test]
    fn steady_on_target_never_moves() {
        let mut controller = Controller::new(60, 0.5, 2.0 / 3.0);
        let decisions = run(&mut controller, 300, &input(2.0 / 3.0, 16.0, 10.0));
        assert!(decisions.iter().all(|d| *d == Decision::Hold));
    }

    #[test]
    fn over_budget_drops_one_step_after_two_seconds_then_holds() {
        let mut controller = Controller::new(60, 0.5, 1.0);
        let decisions = run_moving(&mut controller, 20, input(1.0, 25.0, 20.0));
        assert_eq!(
            changes(&decisions),
            [Decision::Down(0.77), Decision::Down(2.0 / 3.0), Decision::Down(0.58)]
        );
    }

    #[test]
    fn cpu_or_display_bound_never_drops() {
        let mut controller = Controller::new(60, 0.5, 1.0);
        // Over budget, but the CPU only waits 2 ms of 25: not GPU-bound.
        let decisions = run(&mut controller, 300, &input(1.0, 25.0, 2.0));
        assert!(decisions.iter().all(|d| *d == Decision::Hold));
    }

    #[test]
    fn headroom_raises_slowly_but_never_above_the_players_scale() {
        let mut controller = Controller::new(60, 0.5, 1.0);
        // Drop to the floor under load first.
        run_moving(&mut controller, 100, input(1.0, 40.0, 35.0));
        // Then plenty of headroom: one step up every 6 ticks plus 3 hold.
        // `asked` starts at the floor from the phase above, the player's own
        // scale is still 1.0.
        let decisions = run_moving(&mut controller, 200, input_at(0.5, 1.0, 8.0, 4.0));
        let ups: Vec<f32> = changes(&decisions)
            .into_iter()
            .filter_map(|d| match d {
                Decision::Up(scale) => Some(scale),
                _ => None,
            })
            .collect();
        assert!(!ups.is_empty());
        assert!(ups.iter().all(|&scale| scale <= 1.0));
    }

    #[test]
    fn the_floor_is_never_crossed() {
        let mut controller = Controller::new(60, 0.5, 1.0);
        let decisions = run_moving(&mut controller, 600, input(1.0, 60.0, 50.0));
        let downs: Vec<f32> = changes(&decisions)
            .into_iter()
            .filter_map(|d| match d {
                Decision::Down(scale) => Some(scale),
                _ => None,
            })
            .collect();
        assert!(!downs.is_empty());
        assert!(downs.iter().all(|&scale| scale >= 0.5 - 1e-6), "{downs:?}");
        assert_eq!(downs.last(), Some(&0.5));
    }

    #[test]
    fn a_player_change_becomes_the_new_ceiling() {
        let mut controller = Controller::new(60, 0.5, 1.0);
        // The player picks balanced: adopted at once, and the old samples
        // (measured at another size) are dropped.
        assert_eq!(controller.tick(&input(0.58, 16.0, 10.0)), Decision::Hold);
        assert!((controller.ceiling - 0.58).abs() < 1e-6);
        assert_eq!(controller.current, controller.ceiling);
        assert_eq!(controller.warm, 0);
        // Headroom cannot raise above the player's choice.
        let decisions = run(&mut controller, 200, &input(0.58, 8.0, 4.0));
        assert!(changes(&decisions).iter().all(|d| !matches!(d, Decision::Up(_))));
    }

    #[test]
    fn the_floor_ignores_values_that_are_not_numbers_in_range() {
        assert_eq!(floor_from(None), 0.5);
        assert_eq!(floor_from(Some("NaN")), 0.5);
        assert_eq!(floor_from(Some("inf")), 0.5);
        assert_eq!(floor_from(Some("0.1")), 1.0 / 3.0);
        assert_eq!(floor_from(Some("2")), 1.0);
        assert_eq!(floor_from(Some("0.6")), 0.6);
    }

    #[test]
    fn a_target_change_restarts_the_counters() {
        let mut controller = Controller::new(60, 0.5, 1.0);
        run(&mut controller, 7, &input(1.0, 25.0, 20.0));
        controller.set_target(30);
        // At 30 the same 25 ms is under budget.
        let decisions = run(&mut controller, 30, &input(1.0, 25.0, 20.0));
        assert!(decisions.iter().all(|d| *d == Decision::Hold));
    }
}
