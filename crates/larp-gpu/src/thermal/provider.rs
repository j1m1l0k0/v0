//! What a thermal source returns, and how the panel reads it.

use std::time::Instant;

/// Where a reading came from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    /// Windows' adapter performance data (`D3DKMTQueryAdapterInfo`).
    D3dkmt,
    /// The ACPI thermal zones, through PDH.
    Pdh,
}

/// One sensor's reading, in degrees Celsius (and the card's other figures
/// where a source names them).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reading {
    /// The sensor's temperature.
    pub celsius: f32,
    /// The hottest part of the card, where a source names it.
    pub hotspot: Option<f32>,
    /// The card's memory.
    pub memory: Option<f32>,
    /// The fan's speed, revolutions per minute.
    pub fan_rpm: Option<u32>,
    /// The card's power draw, in watts.
    pub power_w: Option<f32>,
    /// The temperature the card throttles at.
    pub max_celsius: Option<f32>,
    /// The temperature the card warns at.
    pub warning_celsius: Option<f32>,
}

/// What the sampler last read, and when.
#[derive(Clone, Copy, Debug)]
pub struct ThermalSnapshot {
    pub gpu: Option<Reading>,
    pub cpu: Option<Reading>,
    pub gpu_source: Option<Source>,
    pub cpu_source: Option<Source>,
    /// When it was read: [`super::fresh`] drops old ones.
    pub at: Instant,
}
