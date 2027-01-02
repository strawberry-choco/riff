//! The `settings` noun: read and change the exposed operational settings.
//!
//! The exposed keys form a fixed registry — [`REGISTRY`] — and nothing
//! else is reachable: the window's geometry and the tool rails' layout are
//! the frontend's own state, not operational settings, so no key names
//! them.
//!
//! Every value is a string with a fixed spelling. A boolean reads and writes
//! `true` and `false` and accepts `true`, `false`, `on`, `off`, `1` and `0`
//! on the way in. An enumeration reads and writes one of its listed names.
//! `volume` reads and writes `none` or a number. `scan_formats` reads and
//! writes a comma-separated list of lowercase extensions.
//!
//! `list` and `get` are reads and run on the lightweight view session;
//! `set` is a write and runs on the full runtime, whose settings store is
//! the mutation path. A set loads the scalar row, applies the one field, and
//! saves the row — one durable transaction for one field.

use clap::Subcommand;
use riff_backend::app::errors::StoreError;
use riff_backend::app::store::{AUDIO_EXTENSIONS, ScalarSettings};
use riff_backend::composition::AppRuntime;

use crate::command::{Command, StorePathResolver, store_path};
use crate::messages;
use crate::output::{CliError, CommandResult, Report, Table};
use crate::session::{view_session, with_runtime};

/// The `settings` noun's verbs.
#[derive(Debug, Subcommand)]
pub enum SettingsCommand {
    /// List every exposed setting with its value.
    List,
    /// Show one setting's value.
    Get {
        /// The setting key.
        #[arg(value_name = "KEY")]
        key: String,
    },
    /// Change one setting's value.
    Set {
        /// The setting key.
        #[arg(value_name = "KEY")]
        key: String,
        /// The new value.
        #[arg(value_name = "VALUE", allow_hyphen_values = true)]
        value: String,
    },
}

/// The exposed settings, in registry order.
///
/// The order is the report order: `list` answers its keys in this order,
/// and the human table follows it. One registry, so `list` and `get` can
/// never disagree about which keys exist.
pub const REGISTRY: &[Key] = &[
    Key::Volume,
    Key::Boolean("advanced_mode"),
    Key::Boolean("smart_lists_collapsed"),
    Key::Boolean("replaygain_enabled"),
    Key::Boolean("shuffle"),
    Key::Boolean("skip_hidden_files"),
    Key::Boolean("read_embedded_artwork"),
    Key::Boolean("close_quits_app"),
    Key::Boolean("replaygain_pass_track"),
    Key::Boolean("replaygain_pass_album"),
    Key::Boolean("fidelity_pass_after_scan"),
    Key::Boolean("fidelity_deep_verify"),
    Key::Boolean("reduce_motion"),
    Key::Boolean("system_notifications"),
    Key::Appearance,
    Key::ReplaygainMode,
    Key::RepeatMode,
    Key::ScanFormats,
    Key::LoadProfile,
    Key::Language,
];

/// One exposed setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// The playback volume: `none` or a number from 0 through 1.
    Volume,
    /// One of the operational booleans, named by its key.
    Boolean(&'static str),
    /// The appearance family.
    Appearance,
    /// Which `ReplayGain` pair playback levels at.
    ReplaygainMode,
    /// The repeat mode.
    RepeatMode,
    /// The enabled audio extensions.
    ScanFormats,
    /// The Background load profile.
    LoadProfile,
    /// The interface language.
    Language,
}

/// The appearance families, in their stored code order.
const APPEARANCE_NAMES: &[(&str, i64)] = &[
    ("dark", 0),
    ("light", 1),
    ("system", 2),
    ("dark-high-contrast", 3),
    ("light-high-contrast", 4),
];

/// The `ReplayGain` playback modes, in their stored code order.
const REPLAYGAIN_MODE_NAMES: &[(&str, i64)] = &[("track", 0), ("album", 1)];

/// The repeat modes, in their stored code order.
const REPEAT_MODE_NAMES: &[(&str, i64)] = &[("off", 0), ("all", 1), ("one", 2)];

/// The Background load profiles, in their stored code order.
const LOAD_PROFILE_NAMES: &[(&str, i64)] =
    &[("light", 0), ("balanced", 1), ("high", 2), ("full", 3)];

impl Key {
    /// The key's name.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Volume => "volume",
            Self::Boolean(name) => name,
            Self::Appearance => "appearance",
            Self::ReplaygainMode => "replaygain_mode",
            Self::RepeatMode => "repeat_mode",
            Self::ScanFormats => "scan_formats",
            Self::LoadProfile => "load_profile",
            Self::Language => "language",
        }
    }

    /// The key the CLI argument names, if it names one.
    #[must_use]
    pub fn lookup(name: &str) -> Option<Self> {
        REGISTRY.iter().copied().find(|key| key.name() == name)
    }

    /// The value the stored row holds for this key, in its fixed spelling.
    #[must_use]
    pub fn read(self, scalars: &ScalarSettings) -> String {
        match self {
            Self::Volume => volume_text(scalars.volume),
            Self::Boolean(_) => boolean_text(self.boolean(scalars)),
            Self::Appearance => enumeration_text(APPEARANCE_NAMES, scalars.appearance),
            Self::ReplaygainMode => {
                enumeration_text(REPLAYGAIN_MODE_NAMES, scalars.replaygain_mode)
            }
            Self::RepeatMode => enumeration_text(REPEAT_MODE_NAMES, scalars.repeat_mode),
            Self::ScanFormats => scalars.scan_formats.join(","),
            Self::LoadProfile => enumeration_text(LOAD_PROFILE_NAMES, scalars.load_profile),
            Self::Language => scalars.language.clone(),
        }
    }

    /// The boolean this key names, read from the stored row.
    fn boolean(self, scalars: &ScalarSettings) -> bool {
        match self {
            Self::Boolean("advanced_mode") => scalars.advanced_mode,
            Self::Boolean("smart_lists_collapsed") => scalars.smart_lists_collapsed,
            Self::Boolean("replaygain_enabled") => scalars.replaygain_enabled,
            Self::Boolean("shuffle") => scalars.shuffle,
            Self::Boolean("skip_hidden_files") => scalars.skip_hidden_files,
            Self::Boolean("read_embedded_artwork") => scalars.read_embedded_artwork,
            Self::Boolean("close_quits_app") => scalars.close_quits_app,
            Self::Boolean("replaygain_pass_track") => scalars.replaygain_pass_track,
            Self::Boolean("replaygain_pass_album") => scalars.replaygain_pass_album,
            Self::Boolean("fidelity_pass_after_scan") => scalars.fidelity_pass_after_scan,
            Self::Boolean("fidelity_deep_verify") => scalars.fidelity_deep_verify,
            Self::Boolean("reduce_motion") => scalars.reduce_motion,
            Self::Boolean("system_notifications") => scalars.system_notifications,
            _ => false,
        }
    }

    /// Apply `value` to this key's field of the stored row.
    ///
    /// # Errors
    ///
    /// Returns the message the user sees when the value is not one this key
    /// accepts. Nothing is written: the row is a copy the caller holds until
    /// it saves it.
    fn write(self, scalars: &mut ScalarSettings, value: &str) -> Result<(), CliError> {
        match self {
            Self::Volume => {
                scalars.volume = parse_volume(value)?;
                Ok(())
            }
            Self::Boolean(_) => {
                let enabled = parse_boolean(value).ok_or_else(|| {
                    invalid_value(self, value, "accepted values: true, false, on, off, 1, 0")
                })?;
                match self {
                    Self::Boolean("advanced_mode") => scalars.advanced_mode = enabled,
                    Self::Boolean("smart_lists_collapsed") => {
                        scalars.smart_lists_collapsed = enabled;
                    }
                    Self::Boolean("replaygain_enabled") => scalars.replaygain_enabled = enabled,
                    Self::Boolean("shuffle") => scalars.shuffle = enabled,
                    Self::Boolean("skip_hidden_files") => scalars.skip_hidden_files = enabled,
                    Self::Boolean("read_embedded_artwork") => {
                        scalars.read_embedded_artwork = enabled;
                    }
                    Self::Boolean("close_quits_app") => scalars.close_quits_app = enabled,
                    Self::Boolean("replaygain_pass_track") => {
                        scalars.replaygain_pass_track = enabled;
                    }
                    Self::Boolean("replaygain_pass_album") => {
                        scalars.replaygain_pass_album = enabled;
                    }
                    Self::Boolean("fidelity_pass_after_scan") => {
                        scalars.fidelity_pass_after_scan = enabled;
                    }
                    Self::Boolean("fidelity_deep_verify") => {
                        scalars.fidelity_deep_verify = enabled;
                    }
                    Self::Boolean("reduce_motion") => scalars.reduce_motion = enabled,
                    Self::Boolean("system_notifications") => {
                        scalars.system_notifications = enabled;
                    }
                    _ => {}
                }
                Ok(())
            }
            Self::Appearance => {
                scalars.appearance = parse_enumeration(APPEARANCE_NAMES, self, value)?;
                Ok(())
            }
            Self::ReplaygainMode => {
                scalars.replaygain_mode = parse_enumeration(REPLAYGAIN_MODE_NAMES, self, value)?;
                Ok(())
            }
            Self::RepeatMode => {
                scalars.repeat_mode = parse_enumeration(REPEAT_MODE_NAMES, self, value)?;
                Ok(())
            }
            Self::ScanFormats => {
                scalars.scan_formats = parse_scan_formats(value)?;
                Ok(())
            }
            Self::LoadProfile => {
                scalars.load_profile = parse_enumeration(LOAD_PROFILE_NAMES, self, value)?;
                Ok(())
            }
            Self::Language => {
                scalars.language = parse_language(value)?;
                Ok(())
            }
        }
    }
}

/// Run one `settings` verb.
pub fn run(
    command: &SettingsCommand,
    global: &Command,
    resolve: StorePathResolver,
) -> CommandResult {
    let store_path = store_path(global, resolve)?;
    match command {
        SettingsCommand::List => {
            let session = view_session(&store_path)?;
            let settings = session.settings.load_settings().map_err(store_error)?;
            Ok(list(&settings.scalars))
        }
        SettingsCommand::Get { key } => {
            let session = view_session(&store_path)?;
            let settings = session.settings.load_settings().map_err(store_error)?;
            get(&settings.scalars, key)
        }
        SettingsCommand::Set { key, value } => {
            with_runtime(&store_path, |runtime| set(runtime, key, value))
        }
    }
}

/// `settings list`: every exposed setting with its value.
fn list(scalars: &ScalarSettings) -> Report {
    let mut json = serde_json::Map::new();
    let mut table = Table::new();
    for key in REGISTRY.iter().copied() {
        let value = key.read(scalars);
        json.insert(
            key.name().to_string(),
            serde_json::Value::String(value.clone()),
        );
        table.push(key.name(), value);
    }
    Report::new(table.lines(), serde_json::Value::Object(json))
}

/// `settings get <KEY>`: one setting's value.
fn get(scalars: &ScalarSettings, key: &str) -> CommandResult {
    let key = Key::lookup(key).ok_or_else(|| unknown_key(key))?;
    let value = key.read(scalars);

    let json = serde_json::json!({
        "key": key.name(),
        "value": value,
    });
    let mut table = Table::new();
    table.push("Key", key.name().to_string());
    table.push("Value", value);
    Ok(Report::new(table.lines(), json))
}

/// `settings set <KEY> <VALUE>`: change one setting's value.
fn set(runtime: &mut AppRuntime, key: &str, value: &str) -> CommandResult {
    let key = Key::lookup(key).ok_or_else(|| unknown_key(key))?;

    let mut scalars = runtime
        .settings
        .load_settings()
        .map_err(store_error)?
        .scalars;
    key.write(&mut scalars, value)?;
    runtime
        .settings
        .save_scalars(&scalars)
        .map_err(store_error)?;

    let stored = key.read(&scalars);
    let json = serde_json::json!({
        "key": key.name(),
        "value": stored,
    });
    let mut table = Table::new();
    table.push("Key", key.name().to_string());
    table.push("Value", stored);
    Ok(Report::new(table.lines(), json))
}

/// The message an unknown key produces, naming the key and the registry.
fn unknown_key(key: &str) -> CliError {
    let names = REGISTRY
        .iter()
        .map(|key| key.name())
        .collect::<Vec<_>>()
        .join(", ");
    CliError::new(format!(
        "unknown setting `{key}`: the exposed settings are {names}"
    ))
}

/// The message an invalid value produces, naming the key and what it accepts.
fn invalid_value(key: Key, value: &str, accepted: &str) -> CliError {
    CliError::new(format!(
        "`{value}` is not a valid value for `{}`: {accepted}",
        key.name()
    ))
}

/// A boolean in its fixed spelling.
fn boolean_text(value: bool) -> String {
    if value { "true" } else { "false" }.to_string()
}

/// A boolean from one of its accepted spellings.
fn parse_boolean(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "on" | "1" => Some(true),
        "false" | "off" | "0" => Some(false),
        _ => None,
    }
}

/// A volume in its fixed spelling: `none`, or the number.
fn volume_text(volume: Option<f32>) -> String {
    match volume {
        None => "none".to_string(),
        Some(volume) => format!("{volume}"),
    }
}

/// A volume from `none` or a number clamped into `0..=1`.
fn parse_volume(value: &str) -> Result<Option<f32>, CliError> {
    let trimmed = value.trim();
    if trimmed.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    let parsed: f32 = trimmed.parse().map_err(|_| {
        CliError::new(format!(
            "`{value}` is not a valid value for `volume`: accepted values: none, or a number from 0 through 1"
        ))
    })?;
    if !parsed.is_finite() {
        return Err(CliError::new(format!(
            "`{value}` is not a valid value for `volume`: accepted values: none, or a number from 0 through 1"
        )));
    }
    Ok(Some(parsed.clamp(0.0, 1.0)))
}

/// An enumeration in its fixed spelling: its listed name, or the code's
/// name when the stored code is not one the registry lists.
fn enumeration_text(names: &[(&str, i64)], code: i64) -> String {
    names
        .iter()
        .find(|(_, value)| *value == code)
        .map_or_else(|| code.to_string(), |(name, _)| (*name).to_string())
}

/// An enumeration from one of its listed names.
fn parse_enumeration(names: &[(&str, i64)], key: Key, value: &str) -> Result<i64, CliError> {
    let wanted = value.trim().to_ascii_lowercase();
    names
        .iter()
        .find(|(name, _)| *name == wanted)
        .map(|(_, code)| *code)
        .ok_or_else(|| {
            let accepted = names
                .iter()
                .map(|(name, _)| *name)
                .collect::<Vec<_>>()
                .join(", ");
            invalid_value(key, value, &format!("accepted values: {accepted}"))
        })
}

/// The enabled audio extensions from a comma-separated list.
///
/// Every token must be one of the supported extensions, spelled in
/// lowercase. A duplicate is refused rather than silently collapsed: the
/// stored list is the user's choice, and a list that says the same thing
/// twice is a typo, not a choice.
fn parse_scan_formats(value: &str) -> Result<Vec<String>, CliError> {
    let mut formats: Vec<String> = Vec::new();
    for token in value.split(',') {
        let token = token.trim();
        if token.is_empty() {
            return Err(CliError::new(
                "`scan_formats` names no extension: the value is a comma-separated list of \
                 lowercase extensions",
            ));
        }
        if !AUDIO_EXTENSIONS.contains(&token) {
            let accepted = AUDIO_EXTENSIONS.join(", ");
            return Err(CliError::new(format!(
                "`{token}` is not a supported audio extension: accepted values: {accepted}"
            )));
        }
        if formats.iter().any(|format| format == token) {
            return Err(CliError::new(format!(
                "`{token}` is listed twice in `scan_formats`"
            )));
        }
        formats.push(token.to_string());
    }
    Ok(formats)
}

/// The interface language from a compiled locale tag, the empty string, or
/// `system`.
///
/// The empty string means "follow the system"; `system` is the same choice
/// under a name a script can spell without quoting an empty argument.
fn parse_language(value: &str) -> Result<String, CliError> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("system") {
        return Ok(String::new());
    }
    let locales = riff_i18n::locales();
    if locales.iter().any(|locale| locale == trimmed) {
        return Ok(trimmed.to_string());
    }
    Err(CliError::new(format!(
        "`{value}` is not a compiled language: accepted values: system (follow the system), {}",
        locales.join(", ")
    )))
}

/// A store failure, rendered as its English dictionary sentence.
fn store_error(error: StoreError) -> CliError {
    CliError::new(messages::render(&error.to_detail()).text)
}
