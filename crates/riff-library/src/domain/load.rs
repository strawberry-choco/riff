//! Background load profiles and the pressure policy that bounds them.
//!
//! [`LoadProfile`] is the listener's choice of how much of the machine
//! background work may use. [`LoadSample`] is one observation of CPU, disk
//! I/O, and memory pressure. [`effective_background_permits`] turns the two
//! into a permit count; it is the one place the thresholds live, so tuning
//! them never touches a worker.
//!
//! The policy only limits background work. Interactive work has its own
//! fixed reserve ([`INTERACTIVE_PERMIT_LIMIT`]) that neither the profile nor
//! the load sample can lower, and playback never asks this module for a
//! permit at all.

/// How much of the machine background work may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LoadProfile {
    /// The smallest footprint: one background permit, paused under load.
    Light,
    /// The default share: half the logical cores, scaled by pressure.
    #[default]
    Balanced,
    /// Three quarters of the logical cores, scaled by pressure above 0.5.
    High,
    /// Every logical core, ignoring system pressure.
    Full,
}

impl LoadProfile {
    /// Every profile, in escalating order.
    pub const ALL: [LoadProfile; 4] = [
        LoadProfile::Light,
        LoadProfile::Balanced,
        LoadProfile::High,
        LoadProfile::Full,
    ];

    /// The integer persisted in the Application Store's settings row.
    #[must_use]
    pub fn store_code(self) -> i64 {
        match self {
            LoadProfile::Light => 0,
            LoadProfile::Balanced => 1,
            LoadProfile::High => 2,
            LoadProfile::Full => 3,
        }
    }

    /// The profile for a persisted code. Unknown codes read as
    /// [`LoadProfile::Balanced`], the default.
    #[must_use]
    pub fn from_store_code(code: i64) -> Self {
        match code {
            0 => LoadProfile::Light,
            2 => LoadProfile::High,
            3 => LoadProfile::Full,
            _ => LoadProfile::Balanced,
        }
    }
}

/// One observation of system pressure, each metric in `0.0..=1.0`.
///
/// Higher is busier. [`LoadSample::new`] clamps out-of-range metrics and maps
/// non-finite ones to `0.0`, so a misbehaving monitor cannot stall work.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LoadSample {
    /// CPU pressure.
    pub cpu: f32,
    /// Disk I/O pressure.
    pub io: f32,
    /// Memory pressure.
    pub memory: f32,
}

impl LoadSample {
    /// No pressure on any metric.
    pub const ZERO: Self = Self {
        cpu: 0.0,
        io: 0.0,
        memory: 0.0,
    };

    /// Build a sample, clamping every metric to `0.0..=1.0` and mapping
    /// non-finite values to `0.0`.
    #[must_use]
    pub fn new(cpu: f32, io: f32, memory: f32) -> Self {
        Self {
            cpu: clamp_metric(cpu),
            io: clamp_metric(io),
            memory: clamp_metric(memory),
        }
    }

    /// The highest of the three clamped metrics.
    #[must_use]
    pub fn max_pressure(self) -> f32 {
        clamp_metric(self.cpu)
            .max(clamp_metric(self.io))
            .max(clamp_metric(self.memory))
    }
}

/// Number of permits reserved for interactive work.
///
/// The reserve is fixed: no load profile and no load sample can lower it, so
/// a targeted Track command or the Fidelity inspector never queues behind
/// background work.
pub const INTERACTIVE_PERMIT_LIMIT: usize = 2;

/// Pressure at and above which `Light` stops granting its single permit.
const LIGHT_PRESSURE_CUTOFF: f32 = 0.35;
/// Pressure at and below which `High` grants its full ceiling.
const HIGH_PRESSURE_CUTOFF: f32 = 0.5;

/// The profile's ceiling on background permits for `cores` logical cores.
///
/// `cores` is treated as at least one. The ceiling is the hard cap; the
/// pressure response in [`effective_background_permits`] can only lower it.
#[must_use]
pub fn background_ceiling(profile: LoadProfile, cores: usize) -> usize {
    let cores = cores.max(1);
    match profile {
        LoadProfile::Light => 1,
        LoadProfile::Balanced => (cores / 2).max(1),
        LoadProfile::High => (cores.saturating_mul(3) / 4).max(1),
        LoadProfile::Full => cores,
    }
}

/// The background permits granted right now for `profile`, `cores`, and the
/// latest load `sample`, clamped to `0..=ceiling`.
///
/// A result of zero means background work waits. `Full` ignores pressure.
#[must_use]
pub fn effective_background_permits(
    profile: LoadProfile,
    cores: usize,
    sample: LoadSample,
) -> usize {
    let ceiling = background_ceiling(profile, cores);
    let pressure = sample.max_pressure();
    let effective = match profile {
        LoadProfile::Light => usize::from(pressure < LIGHT_PRESSURE_CUTOFF),
        LoadProfile::Balanced => scaled_permits(ceiling, 1.0 - f64::from(pressure)),
        LoadProfile::High => {
            if pressure <= HIGH_PRESSURE_CUTOFF {
                ceiling
            } else {
                scaled_permits(ceiling, 2.0 * (1.0 - f64::from(pressure)))
            }
        }
        LoadProfile::Full => ceiling,
    };
    effective.min(ceiling)
}

/// `floor(ceiling * factor)`, computed in `f64`.
///
/// `factor` is in `0.0..=2.0` (the pressure-derived scales the policy
/// builds), so the product is finite and non-negative; both casts are
/// deliberate and lossy only beyond any real logical-core count.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn scaled_permits(ceiling: usize, factor: f64) -> usize {
    let permits = (ceiling as f64) * factor;
    permits.floor().clamp(0.0, ceiling as f64) as usize
}

fn clamp_metric(metric: f32) -> f32 {
    if metric.is_finite() {
        metric.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::{
        INTERACTIVE_PERMIT_LIMIT, LoadProfile, LoadSample, background_ceiling,
        effective_background_permits,
    };

    const CORES: [usize; 5] = [1, 2, 3, 4, 8];
    const PRESSURES: [f32; 7] = [0.0, 0.34, 0.35, 0.5, 0.51, 0.99, 1.0];

    fn uniform(pressure: f32) -> LoadSample {
        LoadSample::new(pressure, pressure, pressure)
    }

    #[test]
    fn ceilings_follow_the_profile_table() {
        let expected: &[(LoadProfile, [usize; 5])] = &[
            (LoadProfile::Light, [1, 1, 1, 1, 1]),
            (LoadProfile::Balanced, [1, 1, 1, 2, 4]),
            (LoadProfile::High, [1, 1, 2, 3, 6]),
            (LoadProfile::Full, [1, 2, 3, 4, 8]),
        ];
        for &(profile, ceilings) in expected {
            for (index, &cores) in CORES.iter().enumerate() {
                assert_eq!(
                    background_ceiling(profile, cores),
                    ceilings[index],
                    "{profile:?} ceiling at {cores} cores"
                );
            }
        }
    }

    #[test]
    fn ceilings_treat_zero_cores_as_one() {
        for profile in LoadProfile::ALL {
            assert_eq!(
                background_ceiling(profile, 0),
                background_ceiling(profile, 1),
                "{profile:?} with zero cores"
            );
        }
    }

    #[test]
    fn effective_permits_follow_the_policy_table() {
        let expected: &[(LoadProfile, usize, [usize; 7])] = &[
            (LoadProfile::Light, 1, [1, 1, 0, 0, 0, 0, 0]),
            (LoadProfile::Light, 2, [1, 1, 0, 0, 0, 0, 0]),
            (LoadProfile::Light, 3, [1, 1, 0, 0, 0, 0, 0]),
            (LoadProfile::Light, 4, [1, 1, 0, 0, 0, 0, 0]),
            (LoadProfile::Light, 8, [1, 1, 0, 0, 0, 0, 0]),
            (LoadProfile::Balanced, 1, [1, 0, 0, 0, 0, 0, 0]),
            (LoadProfile::Balanced, 2, [1, 0, 0, 0, 0, 0, 0]),
            (LoadProfile::Balanced, 3, [1, 0, 0, 0, 0, 0, 0]),
            (LoadProfile::Balanced, 4, [2, 1, 1, 1, 0, 0, 0]),
            (LoadProfile::Balanced, 8, [4, 2, 2, 2, 1, 0, 0]),
            (LoadProfile::High, 1, [1, 1, 1, 1, 0, 0, 0]),
            (LoadProfile::High, 2, [1, 1, 1, 1, 0, 0, 0]),
            (LoadProfile::High, 3, [2, 2, 2, 2, 1, 0, 0]),
            (LoadProfile::High, 4, [3, 3, 3, 3, 2, 0, 0]),
            (LoadProfile::High, 8, [6, 6, 6, 6, 5, 0, 0]),
            (LoadProfile::Full, 1, [1, 1, 1, 1, 1, 1, 1]),
            (LoadProfile::Full, 2, [2, 2, 2, 2, 2, 2, 2]),
            (LoadProfile::Full, 3, [3, 3, 3, 3, 3, 3, 3]),
            (LoadProfile::Full, 4, [4, 4, 4, 4, 4, 4, 4]),
            (LoadProfile::Full, 8, [8, 8, 8, 8, 8, 8, 8]),
        ];
        for &(profile, cores, values) in expected {
            let actual = PRESSURES
                .map(|pressure| effective_background_permits(profile, cores, uniform(pressure)));
            assert_eq!(
                actual, values,
                "{profile:?} effective permits at {cores} cores"
            );
        }
    }

    #[test]
    fn effective_permits_never_exceed_the_ceiling() {
        for profile in LoadProfile::ALL {
            for cores in CORES {
                let ceiling = background_ceiling(profile, cores);
                for pressure in PRESSURES {
                    let effective = effective_background_permits(profile, cores, uniform(pressure));
                    assert!(
                        effective <= ceiling,
                        "{profile:?} at {cores} cores and pressure {pressure}"
                    );
                }
            }
        }
    }

    #[test]
    fn max_pressure_uses_the_highest_metric() {
        let sample = LoadSample::new(0.2, 0.7, 0.4);
        assert!((sample.max_pressure() - 0.7).abs() < f32::EPSILON);
        assert!(LoadSample::ZERO.max_pressure().abs() < f32::EPSILON);
    }

    #[test]
    fn load_sample_clamps_and_discards_non_finite_metrics() {
        let sample = LoadSample::new(2.0, -1.0, f32::NAN);
        assert!((sample.cpu - 1.0).abs() < f32::EPSILON);
        assert!(sample.io.abs() < f32::EPSILON);
        assert!(sample.memory.abs() < f32::EPSILON);

        let sample = LoadSample::new(f32::INFINITY, f32::NEG_INFINITY, 0.5);
        assert!(sample.cpu.abs() < f32::EPSILON);
        assert!(sample.io.abs() < f32::EPSILON);
        assert!((sample.memory - 0.5).abs() < f32::EPSILON);

        // Fields constructed directly are clamped when consumed too.
        let unclamped = LoadSample {
            cpu: 9.0,
            io: -3.0,
            memory: f32::NAN,
        };
        assert!((unclamped.max_pressure() - 1.0).abs() < f32::EPSILON);
        assert_eq!(
            effective_background_permits(LoadProfile::Balanced, 4, unclamped),
            0
        );
    }

    #[test]
    fn full_ignores_pressure() {
        for cores in CORES {
            let ceiling = background_ceiling(LoadProfile::Full, cores);
            for pressure in PRESSURES {
                assert_eq!(
                    effective_background_permits(LoadProfile::Full, cores, uniform(pressure)),
                    ceiling,
                    "Full at {cores} cores and pressure {pressure}"
                );
            }
        }
    }

    #[test]
    fn interactive_reserve_is_two() {
        assert_eq!(INTERACTIVE_PERMIT_LIMIT, 2);
    }

    #[test]
    fn store_codes_round_trip_and_unknown_falls_back_to_balanced() {
        assert_eq!(LoadProfile::ALL.map(LoadProfile::store_code), [0, 1, 2, 3]);
        for (code, profile) in [
            (0, LoadProfile::Light),
            (1, LoadProfile::Balanced),
            (2, LoadProfile::High),
            (3, LoadProfile::Full),
        ] {
            assert_eq!(LoadProfile::from_store_code(code), profile);
        }
        for code in [-1, 4, i64::MIN, i64::MAX] {
            assert_eq!(LoadProfile::from_store_code(code), LoadProfile::Balanced);
        }
        assert_eq!(LoadProfile::default(), LoadProfile::Balanced);
    }
}
