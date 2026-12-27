//! Typed translation-key vocabulary and the message-carrying base type.
//!
//! These live in the `std`-only contract crate so a backend crate can name a
//! key or hand a [`Message`] across a crate boundary without depending on
//! `riff-i18n` (which only the frontend may import). The dictionaries and the
//! rendering live in the frontend and `riff-i18n`; the code-side key strings
//! live here.
//!
//! Adding a namespace is mechanical: write its submodule beside `settings.rs`
//! with [`key_enum!`], add a `Key` variant and its `From` impl, and add one
//! `Key::all()` chain entry.

/// Defines a namespace key enum whose variants each carry their dotted
/// dictionary key string.
///
/// The variant cannot exist without its key string, so the code-side key set
/// is always total and duplicate-checkable.
macro_rules! key_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $(
                $(#[$variant_meta:meta])*
                $variant:ident => $key:literal,
            )*
        }
    ) => {
        $(#[$meta])*
        #[allow(
            clippy::enum_variant_names,
            reason = "key variants are grouped by namespace or page prefix at call sites"
        )]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum $name {
            $(
                $(#[$variant_meta])*
                $variant,
            )*
        }

        impl $name {
            /// Every variant in this namespace, in declaration order.
            pub const ALL: &'static [Self] = &[
                $(Self::$variant,)*
            ];

            /// The dotted dictionary key this variant names.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $key,)*
                }
            }
        }
    };
}

pub mod common;
pub mod settings;

pub use common::CommonKey;
pub use settings::SettingsKey;

/// Every translation key in every namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Key {
    /// Keys shared across notices, outcomes and status lines.
    Common(CommonKey),
    /// Keys for the Settings screen and its pages.
    Settings(SettingsKey),
}

impl From<CommonKey> for Key {
    fn from(key: CommonKey) -> Self {
        Self::Common(key)
    }
}

impl From<SettingsKey> for Key {
    fn from(key: SettingsKey) -> Self {
        Self::Settings(key)
    }
}

impl Key {
    /// The dotted dictionary key this variant names.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Common(key) => key.as_str(),
            Self::Settings(key) => key.as_str(),
        }
    }

    /// Every key across every namespace, in declaration order.
    #[must_use]
    pub fn all() -> std::vec::IntoIter<Self> {
        CommonKey::ALL
            .iter()
            .copied()
            .map(Self::from)
            .chain(SettingsKey::ALL.iter().copied().map(Self::from))
            .collect::<Vec<_>>()
            .into_iter()
    }
}

/// A message carrying a typed [`Key`] plus the facts that fill its
/// placeholder arguments.
///
/// Backend code hands this across the crate boundary instead of a rendered
/// sentence; the frontend renders the key in the user's active locale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// The dictionary key to render.
    pub key: Key,
    /// Named `%{name}` arguments to substitute when rendering.
    pub args: Vec<(&'static str, String)>,
}

impl Message {
    /// A message with no arguments.
    #[must_use]
    pub fn new(key: impl Into<Key>) -> Self {
        Self {
            key: key.into(),
            args: Vec::new(),
        }
    }

    /// This message with one named `%{name}` argument added.
    #[must_use]
    pub fn arg(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.args.push((name, value.into()));
        self
    }
}

/// A keyed sentence whose remaining text is opaque third-party detail.
///
/// The detail is a decoder's, the filesystem's or the OS's own text: it is
/// never translated, only inserted into the keyed sentence at render time.
/// Ticket 03 reuses this for `LibraryError` and `PlaybackError`; the playback
/// notice channel already carries it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailMessage {
    /// The dictionary key for the sentence that wraps the detail.
    pub key: Key,
    /// The untranslated third-party detail.
    pub detail: String,
}

impl DetailMessage {
    /// A keyed sentence over one opaque detail.
    #[must_use]
    pub fn new(key: impl Into<Key>, detail: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            detail: detail.into(),
        }
    }
}
