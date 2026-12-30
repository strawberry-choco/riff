//! The one-shot console front end of the `riff` binary.
//!
//! The binary dispatches before any UI initialisation: no arguments starts
//! the GUI exactly as it always did, one or more arguments runs one command
//! to completion and exits. The CLI never initialises the nsh engine, never
//! opens a window, and never touches the UI thread.
//!
//! The module tree mirrors the command tree: one module per noun ([`library`],
//! [`path`], [`scan`], [`playlist`], [`smart`], [`tag`], [`replaygain`],
//! [`fidelity`], [`fingerprint`], [`duplicate`], [`cover`], [`settings`]),
//! plus the shared
//! modules every noun draws on — [`output`] for the report and the two table
//! styles, [`messages`] for the backend's keyed sentences, [`session`] for
//! the two session kinds, [`poll`] for the submit-and-poll wait, [`track`]
//! for the one track rendering, [`names`] for the playlist-name judgement.
//! The clap tree in [`command::Command`] is the single place the grammar
//! lives; every noun module contributes its own verbs and nothing else.
//!
//! ## Exit codes
//!
//! - `0` — the command succeeded.
//! - `1` — the command ran and failed (a runtime failure, or a report that
//!   carries failed items).
//! - `2` — the arguments were wrong: a usage error, printed by clap on
//!   stderr.

pub mod command;
pub mod cover;
pub mod duplicate;
pub mod fidelity;
pub mod fingerprint;
pub mod library;
pub mod messages;
pub mod names;
pub mod output;
pub mod path;
pub mod playlist;
pub mod poll;
pub mod replaygain;
pub mod scan;
pub mod session;
pub mod settings;
pub mod smart;
pub mod tag;
pub mod track;

use clap::Parser;

use crate::cli::command::Command;
use crate::cli::output::{CommandResult, print_error, print_report};

/// The exit codes the CLI answers with.
pub mod exit_code {
    /// The command succeeded.
    pub const SUCCESS: u8 = 0;
    /// The command ran and failed.
    pub const FAILURE: u8 = 1;
    /// The arguments were wrong.
    pub const USAGE: u8 = 2;
}

/// Run the CLI over `args` and return the process's exit code.
///
/// `args` is the process's own argument vector, program name first: clap
/// reads the first element as the binary name it prints in its usage lines.
/// Usage errors print clap's own message on stderr and answer the usage exit
/// code; a runtime failure prints `error: <message>` on stderr and answers
/// the failure exit code.
///
/// The command's result — human text or JSON — goes to stdout; every
/// diagnostic goes to stderr.
pub fn run(args: impl IntoIterator<Item = std::ffi::OsString>) -> u8 {
    let command = match Command::try_parse_from(args) {
        Ok(command) => command,
        Err(error) => {
            // clap prints `--help` and `--version` to stdout and every usage
            // error — including a bare noun that is missing its required verb —
            // to stderr, and it owns the usage exit code.
            let _ = error.print();
            return match error.kind() {
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion => {
                    exit_code::SUCCESS
                }
                _ => exit_code::USAGE,
            };
        }
    };

    let json = command.json;
    match dispatch(&command) {
        Ok(report) => {
            if print_report(&report, json) {
                exit_code::SUCCESS
            } else {
                exit_code::FAILURE
            }
        }
        Err(error) => {
            print_error(&error.message);
            exit_code::FAILURE
        }
    }
}

/// Run the command the grammar parsed.
fn dispatch(command: &Command) -> CommandResult {
    match &command.noun {
        command::Noun::Library(library) => library::run(library, command),
        command::Noun::Path(path) => path::run(path, command),
        command::Noun::Scan(scan) => scan::run(scan, command),
        command::Noun::Playlist(playlist) => playlist::run(playlist, command),
        command::Noun::Smart(smart) => smart::run(smart, command),
        command::Noun::Tag(tag) => tag::run(tag, command),
        command::Noun::Replaygain(replaygain) => replaygain::run(replaygain, command),
        command::Noun::Fidelity(fidelity) => fidelity::run(fidelity, command),
        command::Noun::Fingerprint(fingerprint) => fingerprint::run(fingerprint, command),
        command::Noun::Duplicate(duplicate) => duplicate::run(duplicate, command),
        command::Noun::Cover(cover) => cover::run(cover, command),
        command::Noun::Settings(settings) => settings::run(settings, command),
    }
}
