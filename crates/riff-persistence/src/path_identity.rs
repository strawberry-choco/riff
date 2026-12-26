//! Library Path path-identity policy: the per-root comparison rules a path key
//! is derived under.
//!
//! This module is pure data and `std`-only. It carries no normalization
//! logic: the key derivation and membership predicates live in
//! `riff-library::domain::path_identity`, where Unicode normalization is
//! available.

/// The path-identity policy of a volume: which comparison rules its path key
/// uses. A policy is data recorded with a Library Path, never inferred from
/// the process OS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PathIdentityPolicy {
    /// Fold case when comparing paths (case-insensitive volume).
    pub case_insensitive: bool,
    /// Apply Unicode canonical equivalence when comparing paths (a
    /// normalizing volume).
    pub unicode_normalizing: bool,
}

impl PathIdentityPolicy {
    /// The strict policy: case-sensitive and no Unicode normalization.
    pub const DEFAULT: Self = Self {
        case_insensitive: false,
        unicode_normalizing: false,
    };

    /// The policy as a two-bit value: bit 0 is `case_insensitive`, bit 1 is
    /// `unicode_normalizing`.
    #[must_use]
    pub const fn bits(self) -> u8 {
        (self.case_insensitive as u8) | ((self.unicode_normalizing as u8) << 1)
    }

    /// The policy encoded in the low two bits of `bits`.
    #[must_use]
    pub const fn from_bits(bits: u8) -> Self {
        Self {
            case_insensitive: bits & 0b01 != 0,
            unicode_normalizing: bits & 0b10 != 0,
        }
    }
}
