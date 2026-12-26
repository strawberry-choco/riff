//! Library Path path-identity policy: stored data bits shared across crates.
//!
//! A volume's comparison rules are data carried by the Library Path record,
//! never inferred from the process OS. [`PathIdentityPolicy`] holds the two
//! rule bits; the comparison-key and membership functions that consume them
//! live in `riff_library::domain::path_identity`, where Unicode
//! normalization is available.

/// How a raw path is folded into its comparison key.
///
/// A value of this type is recorded beside a Library Path and passed
/// explicitly to every path comparison; the process OS never decides it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PathIdentityPolicy {
    /// Fold case before comparing (case-insensitive volumes).
    pub case_insensitive: bool,
    /// Compare Unicode canonical equivalents as equal (normalizing volumes).
    pub unicode_normalizing: bool,
}

impl Default for PathIdentityPolicy {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl PathIdentityPolicy {
    /// The bit pattern reserved for callers that hold no volume observation:
    /// exact bytes, no case folding, no Unicode normalization.
    pub const DEFAULT: Self = Self {
        case_insensitive: false,
        unicode_normalizing: false,
    };

    /// Pack the policy into one byte: `case_insensitive` is bit 0 and
    /// `unicode_normalizing` is bit 1.
    #[must_use]
    pub const fn bits(self) -> u8 {
        (self.case_insensitive as u8) | ((self.unicode_normalizing as u8) << 1)
    }

    /// Unpack a policy from its stored byte. Bits above the two rule bits
    /// are ignored, so older readers and newer writers do not corrupt each
    /// other's unknown flags.
    #[must_use]
    pub const fn from_bits(bits: u8) -> Self {
        Self {
            case_insensitive: bits & 1 != 0,
            unicode_normalizing: bits & 2 != 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PathIdentityPolicy;

    #[test]
    fn bits_pack_each_rule_into_its_documented_bit() {
        let cases = [
            (PathIdentityPolicy::DEFAULT, 0),
            (
                PathIdentityPolicy {
                    case_insensitive: true,
                    unicode_normalizing: false,
                },
                1,
            ),
            (
                PathIdentityPolicy {
                    case_insensitive: false,
                    unicode_normalizing: true,
                },
                2,
            ),
            (
                PathIdentityPolicy {
                    case_insensitive: true,
                    unicode_normalizing: true,
                },
                3,
            ),
        ];
        for (policy, expected) in cases {
            assert_eq!(policy.bits(), expected);
            assert_eq!(PathIdentityPolicy::from_bits(expected), policy);
        }
    }

    #[test]
    fn from_bits_ignores_unknown_high_bits() {
        for (raw, expected) in [(0xff, 3), (0x04, 0), (0xfd, 1), (0xfe, 2)] {
            assert_eq!(PathIdentityPolicy::from_bits(raw).bits(), expected);
        }
    }
}
