//! The CLI's command grammar: the clap tree every noun contributes to.
//!
//! Two levels, a noun and then a verb, every name lowercase. The global
//! `--json` and `--store` flags are accepted before or after the
//! subcommand.

use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};

use crate::output::CliError;

/// Resolves the Application Store path when the command carries no `--store`
/// override.
///
/// The `riff` binary owns the store-location rules (the env-file override,
/// the development data directory, the platform default) and hands the CLI
/// this function as a parameter, so the CLI never reaches back into the app
/// crate for it. `--store` still takes precedence: the resolver is consulted
/// only when the flag is absent.
///
/// The resolver answers a CLI error on failure — the binary maps the
/// backend's store-location error to a rendered message — so the command
/// path reports it through the same `error: <message>` channel as every
/// other failure.
pub type StorePathResolver = fn() -> Result<PathBuf, CliError>;

use crate::{
    cover, duplicate, fidelity, fingerprint, library, path, playlist, replaygain, scan, settings,
    smart, tag,
};

/// The `riff` command-line grammar.
#[derive(Debug, Parser)]
#[command(
    name = "riff",
    version,
    about = "One-shot commands for the riff music library.",
    long_about = "One-shot commands for the riff music library.\n\n\
                  Run `riff` with no arguments to open the desktop app."
)]
pub struct Command {
    /// Print one parseable JSON document on stdout instead of human text.
    #[arg(long, global = true)]
    pub json: bool,

    /// The Application Store file to work against. Defaults to the app's own
    /// store-location rules.
    #[arg(long, value_name = "PATH", global = true)]
    pub store: Option<PathBuf>,

    /// The noun and verb to run.
    #[command(subcommand)]
    pub noun: Noun,
}

/// The noun level of the grammar: one module per noun owns its own verbs.
#[derive(Debug, Subcommand)]
pub enum Noun {
    /// Read and manage the catalogued collection.
    #[command(subcommand)]
    Library(library::LibraryCommand),
    /// Manage the Library Paths: the folders riff tracks.
    #[command(subcommand)]
    Path(path::PathCommand),
    /// Scan Library Paths to completion.
    Scan(scan::ScanArgs),
    /// Manage the user playlists.
    #[command(subcommand)]
    Playlist(playlist::PlaylistCommand),
    /// Manage the built-in and custom smart playlists.
    #[command(subcommand)]
    Smart(smart::SmartCommand),
    /// Write descriptive tags for one track.
    #[command(subcommand)]
    Tag(tag::TagCommand),
    /// Run `ReplayGain` passes.
    #[command(subcommand)]
    Replaygain(replaygain::ReplaygainCommand),
    /// Run the Fidelity Pass and inspect one track.
    #[command(subcommand)]
    Fidelity(fidelity::FidelityCommand),
    /// Run and clear acoustic fingerprinting.
    #[command(subcommand)]
    Fingerprint(fingerprint::FingerprintCommand),
    /// Read and resolve duplicate groups.
    #[command(subcommand)]
    Duplicate(duplicate::DuplicateCommand),
    /// Manage the Thumbnail cache.
    #[command(subcommand)]
    Cover(cover::CoverCommand),
    /// Read and change the exposed operational settings.
    #[command(subcommand)]
    Settings(settings::SettingsCommand),
}

/// The on/off spellings the CLI accepts for the on/off switches.
///
/// One vocabulary for every switch that turns something on or off, so
/// `path watch` and `library favorite` speak the same spellings.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ToggleArg {
    /// On.
    On,
    /// Off.
    Off,
}

impl ToggleArg {
    /// Whether this spelling turns the switch on.
    #[must_use]
    pub fn enabled(self) -> bool {
        matches!(self, Self::On)
    }
}

/// The store path the command works against: the `--store` override when
/// given, else the store-location resolver the binary handed the CLI.
///
/// `--store` is answered without calling the resolver, so an explicit path
/// never consults the environment or the platform.
///
/// # Errors
///
/// Returns the resolver's error — a store-location failure, rendered as a
/// CLI error rather than a process exit.
pub fn store_path(command: &Command, resolve: StorePathResolver) -> Result<PathBuf, CliError> {
    match &command.store {
        Some(path) => Ok(path.clone()),
        None => resolve(),
    }
}
