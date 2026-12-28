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
/// A variant marked `@plural` names a plural family: its dictionary keys are
/// `base.zero`, `base.one`, `base.two`, `base.few`, `base.many` and
/// `base.other`. [`Self::dictionary_keys`] expands it; [`Self::as_str`] keeps
/// returning the base. The variant cannot exist without its key string, so
/// the code-side key set is always total and duplicate-checkable.
macro_rules! key_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $($entries:tt)*
        }
    ) => {
        key_enum!(@collect $name [] [] [] [] $($entries)*);
    };

    // Collect a plain variant.
    (
        @collect $name:ident
        [$($declared:tt)*]
        [$($all:tt)*]
        [$($as_arms:tt)*]
        [$($plural_arms:tt)*]
        $(#[$variant_meta:meta])*
        $variant:ident => $key:literal,
        $($rest:tt)*
    ) => {
        key_enum!(
            @collect $name
            [$($declared)* $(#[$variant_meta])* $variant,]
            [$($all)* Self::$variant,]
            [$($as_arms)* Self::$variant => $key,]
            [$($plural_arms)* Self::$variant => false,]
            $($rest)*
        );
    };

    // Collect a plural-family variant.
    (
        @collect $name:ident
        [$($declared:tt)*]
        [$($all:tt)*]
        [$($as_arms:tt)*]
        [$($plural_arms:tt)*]
        $(#[$variant_meta:meta])*
        @plural $variant:ident => $key:literal,
        $($rest:tt)*
    ) => {
        key_enum!(
            @collect $name
            [$($declared)* $(#[$variant_meta])* $variant,]
            [$($all)* Self::$variant,]
            [$($as_arms)* Self::$variant => $key,]
            [$($plural_arms)* Self::$variant => true,]
            $($rest)*
        );
    };

    // Emit the enum and its methods.
    (
        @collect $name:ident
        [$($declared:tt)*]
        [$($all:tt)*]
        [$($as_arms:tt)*]
        [$($plural_arms:tt)*]
    ) => {
        #[allow(
            clippy::enum_variant_names,
            reason = "key variants are grouped by namespace or page prefix at call sites"
        )]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum $name {
            $($declared)*
        }

        impl $name {
            /// Every variant in this namespace, in declaration order.
            pub const ALL: &'static [Self] = &[$($all)*];

            /// The dotted dictionary key this variant names.
            ///
            /// For a plural family this is the base key without a category
            /// suffix; [`Self::dictionary_keys`] expands the six entries.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $($as_arms)*
                }
            }

            /// Whether this key names a plural family.
            #[must_use]
            pub const fn is_plural(self) -> bool {
                match self {
                    $($plural_arms)*
                }
            }

            /// Every dictionary key this variant covers, in category order.
            ///
            /// A plain key covers itself; a plural family covers its six
            /// `base.<category>` entries.
            #[must_use]
            pub fn dictionary_keys(self) -> Vec<String> {
                const SUFFIXES: [&str; 6] = [".zero", ".one", ".two", ".few", ".many", ".other"];
                let base = self.as_str();
                if self.is_plural() {
                    SUFFIXES
                        .iter()
                        .map(|suffix| format!("{base}{suffix}"))
                        .collect()
                } else {
                    vec![base.to_owned()]
                }
            }
        }
    };
}

pub mod common;
pub mod components;
pub mod fidelity;
pub mod library;
pub mod menus;
pub mod model;
pub mod settings;
pub mod shell;
pub mod smart;

pub use common::CommonKey;
pub use components::ComponentsKey;
pub use fidelity::FidelityKey;
pub use library::LibraryKey;
pub use menus::MenusKey;
pub use model::ModelKey;
pub use settings::SettingsKey;
pub use shell::ShellKey;
pub use smart::SmartKey;

/// Every translation key in every namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Key {
    /// Keys shared across notices, outcomes and status lines.
    Common(CommonKey),
    /// Keys for the Settings screen and its pages.
    Settings(SettingsKey),
    /// Keys for the view vocabulary: tabs, tag fields, status wording.
    Model(ModelKey),
    /// Keys for the shared frontend components.
    Components(ComponentsKey),
    /// Keys for the shell chrome and Properties inspector.
    Shell(ShellKey),
    /// Keys for the Fidelity surfaces.
    Fidelity(FidelityKey),
    /// Keys for the menus and the platform layer's copy.
    Menus(MenusKey),
    /// Keys for the Library and playback screens, duplicates and the tag
    /// editor.
    Library(LibraryKey),
    /// Keys for the Smart Playlists screens and rule editor.
    Smart(SmartKey),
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

impl From<ModelKey> for Key {
    fn from(key: ModelKey) -> Self {
        Self::Model(key)
    }
}

impl From<ComponentsKey> for Key {
    fn from(key: ComponentsKey) -> Self {
        Self::Components(key)
    }
}

impl From<ShellKey> for Key {
    fn from(key: ShellKey) -> Self {
        Self::Shell(key)
    }
}

impl From<FidelityKey> for Key {
    fn from(key: FidelityKey) -> Self {
        Self::Fidelity(key)
    }
}

impl From<MenusKey> for Key {
    fn from(key: MenusKey) -> Self {
        Self::Menus(key)
    }
}

impl From<LibraryKey> for Key {
    fn from(key: LibraryKey) -> Self {
        Self::Library(key)
    }
}

impl From<SmartKey> for Key {
    fn from(key: SmartKey) -> Self {
        Self::Smart(key)
    }
}

impl Key {
    /// The dotted dictionary key this variant names.
    ///
    /// For a plural family this is the base key without a category suffix.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Common(key) => key.as_str(),
            Self::Settings(key) => key.as_str(),
            Self::Model(key) => key.as_str(),
            Self::Components(key) => key.as_str(),
            Self::Shell(key) => key.as_str(),
            Self::Fidelity(key) => key.as_str(),
            Self::Menus(key) => key.as_str(),
            Self::Library(key) => key.as_str(),
            Self::Smart(key) => key.as_str(),
        }
    }

    /// Whether this key names a plural family.
    #[must_use]
    pub const fn is_plural(self) -> bool {
        match self {
            Self::Common(key) => key.is_plural(),
            Self::Settings(key) => key.is_plural(),
            Self::Model(key) => key.is_plural(),
            Self::Components(key) => key.is_plural(),
            Self::Shell(key) => key.is_plural(),
            Self::Fidelity(key) => key.is_plural(),
            Self::Menus(key) => key.is_plural(),
            Self::Library(key) => key.is_plural(),
            Self::Smart(key) => key.is_plural(),
        }
    }

    /// Every dictionary key this variant covers, in category order.
    ///
    /// A plain key covers itself; a plural family covers its six
    /// `base.<category>` entries.
    #[must_use]
    pub fn dictionary_keys(self) -> Vec<String> {
        match self {
            Self::Common(key) => key.dictionary_keys(),
            Self::Settings(key) => key.dictionary_keys(),
            Self::Model(key) => key.dictionary_keys(),
            Self::Components(key) => key.dictionary_keys(),
            Self::Shell(key) => key.dictionary_keys(),
            Self::Fidelity(key) => key.dictionary_keys(),
            Self::Menus(key) => key.dictionary_keys(),
            Self::Library(key) => key.dictionary_keys(),
            Self::Smart(key) => key.dictionary_keys(),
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
            .chain(ModelKey::ALL.iter().copied().map(Self::from))
            .chain(ComponentsKey::ALL.iter().copied().map(Self::from))
            .chain(ShellKey::ALL.iter().copied().map(Self::from))
            .chain(FidelityKey::ALL.iter().copied().map(Self::from))
            .chain(MenusKey::ALL.iter().copied().map(Self::from))
            .chain(LibraryKey::ALL.iter().copied().map(Self::from))
            .chain(SmartKey::ALL.iter().copied().map(Self::from))
            .collect::<Vec<_>>()
            .into_iter()
    }
}

/// A piece of UI text that is either user data or a translation key.
///
/// Backend domain types hand this across the boundary when a value may fall
/// back to a keyed word (`Unknown Artist`) instead of user data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextOrKey {
    /// Data shown verbatim.
    Text(String),
    /// A key the frontend renders in the active locale.
    Key(Key),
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
    /// The counted fact when the key is a plural family.
    pub count: Option<u64>,
    /// Named `%{name}` arguments to substitute when rendering.
    pub args: Vec<(&'static str, String)>,
}

impl Message {
    /// A message with no arguments.
    #[must_use]
    pub fn new(key: impl Into<Key>) -> Self {
        Self {
            key: key.into(),
            count: None,
            args: Vec::new(),
        }
    }

    /// A plural-family message rendered from `count`.
    ///
    /// The frontend picks the active language's ICU category for `count`;
    /// `%{count}` is supplied automatically.
    #[must_use]
    pub fn plural(key: impl Into<Key>, count: u64) -> Self {
        Self {
            key: key.into(),
            count: Some(count),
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
