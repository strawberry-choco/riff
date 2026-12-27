use std::error::Error as StdError;
use std::fmt;

use crate::messages::{CommonKey, DetailMessage, Key};

/// Failures at the persistence boundary: the `SQLite` Application Store.
///
/// The store raises [`StoreError::InvalidOperation`] for every kind of fault
/// it can encounter — connection setup, migration execution, transaction
/// errors, constraint violations, and IO failures on the database file. The
/// variant carries a human-readable reason string so no infrastructure error
/// type leaks into the application layer.
#[derive(Debug, Clone)]
pub enum StoreError {
    InvalidOperation(String),
}

impl StoreError {
    /// The translation key for this failure's user-facing sentence.
    #[must_use]
    pub fn key(&self) -> Key {
        match self {
            Self::InvalidOperation(_) => CommonKey::InvalidOperation.into(),
        }
    }

    /// The opaque third-party detail, never translated.
    #[must_use]
    pub fn detail(&self) -> &str {
        match self {
            Self::InvalidOperation(detail) => detail,
        }
    }

    /// The keyed sentence plus this failure's opaque detail.
    #[must_use]
    pub fn to_detail(&self) -> DetailMessage {
        DetailMessage::new(self.key(), self.detail())
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::InvalidOperation(msg) => write!(f, "Invalid operation: {msg}"),
        }
    }
}

impl StdError for StoreError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::CommonKey;

    #[test]
    fn invalid_operation_carries_its_key_detail_and_english_display() {
        let error = StoreError::InvalidOperation("sqlite is busy".to_owned());
        assert_eq!(error.key(), Key::Common(CommonKey::InvalidOperation));
        assert_eq!(error.detail(), "sqlite is busy");
        assert_eq!(
            error.to_detail(),
            DetailMessage::new(CommonKey::InvalidOperation, "sqlite is busy")
        );
        assert_eq!(error.to_string(), "Invalid operation: sqlite is busy");
    }
}
