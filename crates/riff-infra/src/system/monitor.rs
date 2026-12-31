//! The production [`LoadMonitor`]: one infallible reading of the machine's
//! CPU, disk I/O, and memory pressure for the Background load profiles.
//!
//! Each metric is normalized to `0.0..=1.0` (higher is busier) and
//! documented where it is computed:
//!
//! - **CPU pressure** — system-wide CPU usage from `sysinfo`'s global
//!   average, as a fraction of a full machine (`0..=100` percent / 100).
//!   Usage is a delta between two refreshes, so a window shorter than
//!   [`MINIMUM_CPU_UPDATE_INTERVAL`] carries no meaningful baseline: the
//!   last accepted reading stands (zero before the first window).
//! - **Memory pressure** — the share of total memory that is not available:
//!   `(total - available) / total`, zero when total memory is zero.
//!   Available (not merely free) memory is the right numerator because
//!   reclaimable file cache is not pressure.
//! - **I/O pressure** — aggregate disk read+write throughput normalized
//!   against [`IO_REFERENCE_BYTES_PER_SEC`]. `sysinfo` exposes cumulative
//!   byte counters per disk (across Windows, macOS, and Linux), not a device
//!   busy fraction, so the adapter turns the bytes moved between two samples
//!   into bytes per second and treats the reference throughput as full
//!   pressure. The first sample only establishes the counter baseline.
//!
//! Sampling is infallible by contract: a metric that cannot be read (no
//! disks enumerated, unwired CPU counters, a vanished handle) reports `0.0`
//! for that metric so background work stays running rather than stalling.
//! The adapter has no timer of its own; the Load Coordinator drives it on
//! its fixed tick.

use std::sync::Mutex;
use std::time::Instant;

use riff_load_balancer::domain::load::LoadSample;
use riff_load_balancer::infra::ports::LoadMonitor;
use riff_persistence::sync::MutexExt;
use sysinfo::{DiskRefreshKind, Disks, MINIMUM_CPU_UPDATE_INTERVAL, System};

/// Aggregate disk throughput treated as full I/O pressure, in bytes per
/// second: 200 MiB/s — roughly a spinning disk's sequential ceiling and a
/// modest fraction of an SSD's, so sustained bulk I/O saturates the metric
/// while idle chatter stays near zero.
///
/// This is the one tuning constant for the throughput normalization: a
/// future policy can revisit it without touching the sampling code.
pub const IO_REFERENCE_BYTES_PER_SEC: f64 = 200.0 * 1024.0 * 1024.0;

/// The production [`LoadMonitor`] over `sysinfo`.
///
/// One mutex serializes the underlying `System`/`Disks` refreshes across
/// clones and callers; the lock always recovers from poisoning so a panic in
/// one sample can never wedge the monitor.
pub struct SystemLoadMonitor {
    state: Mutex<MonitorState>,
}

/// The monitor's cached refreshers and per-metric baselines.
struct MonitorState {
    /// `None` when the platform refused a `System` handle at construction;
    /// CPU and memory then read as zero pressure for the monitor's lifetime.
    system: Option<System>,
    /// `None` when disks could not be enumerated; I/O then reads as zero.
    disks: Option<Disks>,
    /// The last accepted CPU pressure reading, kept while a refresh window
    /// is too young to produce a new delta.
    cpu_pressure: f32,
    /// When the CPU counters were last refreshed; `None` until the first
    /// refresh establishes the baseline.
    last_cpu_refresh: Option<Instant>,
    /// When the disk byte counters were last refreshed; `None` until the
    /// first refresh establishes the baseline.
    last_io_refresh: Option<Instant>,
}

impl SystemLoadMonitor {
    /// Build the monitor and establish the initial CPU and disk baselines.
    ///
    /// Construction never fails: a platform that cannot produce a `System`
    /// or enumerate `Disks` still yields a monitor whose affected metrics
    /// read as zero pressure.
    #[must_use]
    pub fn new() -> Self {
        let mut system = System::new().ok();
        let mut last_cpu_refresh = None;
        if let Some(system) = system.as_mut() {
            system.refresh_cpu_usage();
            last_cpu_refresh = Some(Instant::now());
        }
        let disks =
            Disks::new_with_refreshed_list_specifics(DiskRefreshKind::nothing().with_io_usage())
                .ok();
        // The constructor's refresh is the byte-counter baseline: the first
        // `sample` measures the delta since now.
        let last_io_refresh = disks.as_ref().map(|_| Instant::now());
        Self {
            state: Mutex::new(MonitorState {
                system,
                disks,
                cpu_pressure: 0.0,
                last_cpu_refresh,
                last_io_refresh,
            }),
        }
    }
}

impl Default for SystemLoadMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl LoadMonitor for SystemLoadMonitor {
    fn sample(&self) -> LoadSample {
        let mut guard = self.state.lock_or_recover();
        let state = &mut *guard;
        let now = Instant::now();

        let (cpu, memory) = match state.system.as_mut() {
            Some(system) => (
                sample_cpu(
                    system,
                    &mut state.last_cpu_refresh,
                    &mut state.cpu_pressure,
                    now,
                ),
                sample_memory(system),
            ),
            // No System handle: both metrics are unavailable and read zero.
            None => (0.0, 0.0),
        };

        let io = sample_io(state.disks.as_mut(), &mut state.last_io_refresh, now);

        LoadSample::new(cpu, io, memory)
    }
}

/// CPU pressure from the global average, honoring the minimum refresh window.
fn sample_cpu(
    system: &mut System,
    last_refresh: &mut Option<Instant>,
    cached: &mut f32,
    now: Instant,
) -> f32 {
    // CPU usage is a delta between two refreshes; a window shorter than the
    // minimum carries no meaningful baseline, so the previous reading stands.
    if let Some(at) = *last_refresh
        && now.duration_since(at) < MINIMUM_CPU_UPDATE_INTERVAL
    {
        return *cached;
    }
    // Whether this refresh establishes the baseline or measures the delta
    // since the previous one, the refresh itself has to happen now.
    let baseline_only = last_refresh.is_none();
    system.refresh_cpu_usage();
    *last_refresh = Some(now);
    if baseline_only {
        // The first refresh only starts the delta; there is no interval to
        // measure yet, so the metric reads as zero pressure.
        return *cached;
    }
    *cached = cpu_pressure(system.global_cpu_usage());
    *cached
}

/// Memory pressure from fresh totals.
fn sample_memory(system: &mut System) -> f32 {
    system.refresh_memory();
    memory_pressure(system.total_memory(), system.available_memory())
}

/// I/O pressure from the byte counters moved since the previous refresh.
fn sample_io(disks: Option<&mut Disks>, last_refresh: &mut Option<Instant>, now: Instant) -> f32 {
    let Some(disks) = disks else {
        // Disks could not be enumerated: the metric is unavailable, not
        // stalled — zero pressure keeps background work running.
        return 0.0;
    };
    disks.refresh_specifics(false, DiskRefreshKind::nothing().with_io_usage());
    let Some(previous) = *last_refresh else {
        // First refresh only establishes the byte-counter baseline.
        *last_refresh = Some(now);
        return 0.0;
    };
    *last_refresh = Some(now);
    let elapsed = now.duration_since(previous).as_secs_f64();
    if elapsed <= 0.0 {
        return 0.0;
    }
    let mut bytes = 0_u64;
    for disk in &*disks {
        let usage = disk.usage();
        bytes = bytes
            .saturating_add(usage.read_bytes)
            .saturating_add(usage.written_bytes);
    }
    throughput_pressure(bytes, elapsed)
}

/// CPU pressure as a `0.0..=1.0` fraction of a `0..=100` percent reading.
///
/// Out-of-range values clamp; a non-finite reading maps to zero so a
/// misbehaving platform counter can never stall background work.
#[must_use]
fn cpu_pressure(percent: f32) -> f32 {
    if !percent.is_finite() {
        return 0.0;
    }
    (percent / 100.0).clamp(0.0, 1.0)
}

/// Memory pressure as the unavailable share of total memory, `0.0..=1.0`.
///
/// Zero when total memory is zero (the metric is unavailable) or when the
/// available figure exceeds the total (a platform quirk, not negative
/// pressure). `available` is clamped below `total` via saturating arithmetic.
#[must_use]
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
fn memory_pressure(total_bytes: u64, available_bytes: u64) -> f32 {
    if total_bytes == 0 {
        return 0.0;
    }
    let used = total_bytes.saturating_sub(available_bytes);
    let ratio = used as f64 / total_bytes as f64;
    if ratio.is_finite() {
        ratio.clamp(0.0, 1.0) as f32
    } else {
        0.0
    }
}

/// Normalize aggregate disk throughput to pressure: `0.0..=1.0` against the
/// reference throughput.
///
/// Zero, negative, or non-finite throughput reads as zero pressure; anything
/// at or above the reference reads as full pressure. A non-finite or
/// non-positive reference also reads as zero (fail-open: keep work running)
/// rather than dividing into NaN/infinity.
#[must_use]
#[allow(clippy::cast_possible_truncation)]
fn normalize_throughput(bytes_per_sec: f64, reference_bytes_per_sec: f64) -> f32 {
    if !bytes_per_sec.is_finite()
        || !reference_bytes_per_sec.is_finite()
        || reference_bytes_per_sec <= 0.0
    {
        return 0.0;
    }
    let ratio = bytes_per_sec / reference_bytes_per_sec;
    if ratio.is_finite() {
        ratio.clamp(0.0, 1.0) as f32
    } else {
        0.0
    }
}

/// Throughput pressure from `bytes` moved over `elapsed_secs`.
///
/// A zero, negative, or non-finite interval has no meaningful rate and
/// reads as zero pressure.
#[must_use]
#[allow(clippy::cast_precision_loss)]
fn throughput_pressure(bytes: u64, elapsed_secs: f64) -> f32 {
    if !elapsed_secs.is_finite() || elapsed_secs <= 0.0 {
        return 0.0;
    }
    normalize_throughput(bytes as f64 / elapsed_secs, IO_REFERENCE_BYTES_PER_SEC)
}

#[cfg(test)]
mod tests {
    // The helpers return exact binary values (0.0, 0.25, 0.5, 1.0) or the
    // exact result of the documented formula, so bit equality is the point.
    #![allow(clippy::float_cmp)]

    use super::{
        IO_REFERENCE_BYTES_PER_SEC, cpu_pressure, memory_pressure, normalize_throughput,
        throughput_pressure,
    };
    use riff_load_balancer::infra::ports::LoadMonitor;
    use std::time::Duration;

    #[test]
    fn throughput_normalizes_against_the_reference_and_clamps() {
        assert_eq!(normalize_throughput(0.0, IO_REFERENCE_BYTES_PER_SEC), 0.0);
        assert_eq!(
            normalize_throughput(IO_REFERENCE_BYTES_PER_SEC / 4.0, IO_REFERENCE_BYTES_PER_SEC),
            0.25
        );
        assert_eq!(
            normalize_throughput(IO_REFERENCE_BYTES_PER_SEC, IO_REFERENCE_BYTES_PER_SEC),
            1.0
        );
        assert_eq!(
            normalize_throughput(
                IO_REFERENCE_BYTES_PER_SEC * 10.0,
                IO_REFERENCE_BYTES_PER_SEC
            ),
            1.0,
            "throughput above the reference clamps to full pressure"
        );
        assert_eq!(
            normalize_throughput(-5.0, IO_REFERENCE_BYTES_PER_SEC),
            0.0,
            "negative throughput is not pressure"
        );
    }

    #[test]
    fn non_finite_throughput_or_reference_reads_as_zero() {
        assert_eq!(
            normalize_throughput(f64::NAN, IO_REFERENCE_BYTES_PER_SEC),
            0.0
        );
        assert_eq!(
            normalize_throughput(f64::INFINITY, IO_REFERENCE_BYTES_PER_SEC),
            0.0
        );
        assert_eq!(normalize_throughput(1.0, f64::NAN), 0.0);
        assert_eq!(normalize_throughput(1.0, f64::INFINITY), 0.0);
        assert_eq!(normalize_throughput(1.0, 0.0), 0.0);
        assert_eq!(normalize_throughput(1.0, -1.0), 0.0);
        assert!(!normalize_throughput(f64::MAX, f64::MIN_POSITIVE).is_nan());
    }

    #[test]
    fn throughput_pressure_needs_a_positive_finite_interval() {
        assert_eq!(throughput_pressure(1024, 0.0), 0.0);
        assert_eq!(throughput_pressure(1024, -1.0), 0.0);
        assert_eq!(throughput_pressure(1024, f64::NAN), 0.0);
        assert_eq!(
            throughput_pressure(100 * 1024 * 1024, 1.0),
            0.5,
            "half the 200 MiB/s reference over one second reads as half pressure"
        );
    }

    #[test]
    fn memory_pressure_is_the_unavailable_share_and_zero_total_is_zero() {
        assert_eq!(
            memory_pressure(0, 0),
            0.0,
            "zero total memory is unavailable"
        );
        assert_eq!(memory_pressure(0, 1024), 0.0, "zero total can never divide");
        assert_eq!(memory_pressure(1000, 1000), 0.0);
        assert_eq!(memory_pressure(1000, 0), 1.0);
        assert_eq!(memory_pressure(1000, 250), 0.75);
        assert_eq!(
            memory_pressure(1000, 2000),
            0.0,
            "available above total clamps to zero, not negative pressure"
        );
    }

    #[test]
    fn cpu_pressure_is_a_clamped_fraction_and_non_finite_is_zero() {
        assert_eq!(cpu_pressure(0.0), 0.0);
        assert_eq!(cpu_pressure(50.0), 0.5);
        assert_eq!(cpu_pressure(100.0), 1.0);
        assert_eq!(
            cpu_pressure(250.0),
            1.0,
            "over 100% clamps to full pressure"
        );
        assert_eq!(cpu_pressure(-3.0), 0.0);
        assert_eq!(cpu_pressure(f32::NAN), 0.0);
        assert_eq!(cpu_pressure(f32::INFINITY), 0.0);
    }

    #[test]
    fn a_real_sample_is_finite_and_within_the_unit_range() {
        let monitor = super::SystemLoadMonitor::new();
        // Two samples with a real CPU window between them exercise every
        // metric's refresh path; the contract is only that the reading is
        // clamped and finite, never what the host is actually doing.
        let first = monitor.sample();
        std::thread::sleep(Duration::from_millis(210));
        let second = monitor.sample();
        for sample in [first, second] {
            for metric in [sample.cpu, sample.io, sample.memory] {
                assert!(
                    metric.is_finite() && (0.0..=1.0).contains(&metric),
                    "metric {metric} left the 0..=1 range"
                );
            }
        }
    }
}
