//! Library paths from the platform: the folder picker, the drop handler,
//! and the one acceptance rule both share.
//!
//! The acceptance rules: a candidate must exist and be a directory, the
//! canonical form is what registers, a re-drop of a registered root never
//! rescans, and a refusal reads as the standard sentence. Every accepted root
//! indexes immediately, whether it came from the picker, the typed field, or a
//! drop.

use std::path::{Path, PathBuf};

use nsh_core::prelude::*;
use riff_backend::app::MutexExt;
use riff_backend::app::events::NoticeSeverity;
use riff_backend::domain::messages::{DetailMessage, MenusKey, SettingsKey};

use riff_gui_bridge::UiModel;
use riff_gui_bridge::state::UiState;
use riff_gui_model::display_path;
use riff_gui_model::i18n::{error_text, tr, tr_args, tr_plural};

/// One typed path refusal: the keyed sentence plus the candidate's own path.
pub(crate) type Refusal = DetailMessage;

/// The shared acceptance judgment: the canonical directory, or the standard
/// refusal sentence. The candidate path is the refusal's opaque detail —
/// it is the user's own text, never translated.
///
/// The accepted value is the canonicalize-then-peel spelling: `canonicalize`
/// returns Windows' verbatim form, and the plain form is what riff stores.
/// `accept_paths` uses this same value for its dedupe, registration and
/// scan request, so all three agree.
pub fn judge(path: &Path) -> Result<PathBuf, Refusal> {
    if !path.exists() {
        return Err(DetailMessage::new(
            MenusKey::RefusalMissingPath,
            path.display().to_string(),
        ));
    }
    if !path.is_dir() {
        return Err(DetailMessage::new(
            MenusKey::RefusalNotDirectory,
            path.display().to_string(),
        ));
    }
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    Ok(PathBuf::from(riff_backend::app::peel_verbatim_prefix(
        &canonical.to_string_lossy(),
    )))
}

/// Register every accepted candidate, deduping against the session, and
/// request each new root's scan. Refusals win the status line. The return
/// value is how many roots the batch added. The typed-path field clears its
/// draft on a registration and keeps the text on a refusal.
pub fn accept_paths(model: Stored<UiModel>, state: UiState, candidates: &[PathBuf]) -> usize {
    let mut registered = Vec::new();
    let mut rejections = Vec::new();
    for candidate in candidates {
        match judge(candidate) {
            Err(refusal) => rejections.push(refusal),
            Ok(canonical) => {
                let known = model.with(|m| {
                    m.rt.library
                        .lock_or_recover()
                        .library_paths
                        .paths()
                        .contains(&canonical)
                });
                if known {
                    continue;
                }
                model.with(|m| {
                    let mut library = m.rt.library.lock_or_recover();
                    library
                        .library_paths
                        .register(canonical.clone(), m.rt.settings.as_mut());
                });
                model.with(|m| m.rt.scans.request_manual(canonical.clone()));
                registered.push(canonical);
            }
        }
    }
    if !registered.is_empty() {
        // The acceptance rule owns the typed-path field's draft: a
        // registration clears it, a refusal leaves the text for correction.
        // Only the typed field writes this signal, so the picker and the drop
        // handler see it empty and the clear is a no-op there.
        state.library_add_draft.set(String::new());
        for path in &registered {
            riff_gui_bridge::toasts::push(
                state,
                NoticeSeverity::Success,
                tr(MenusKey::ToastFolderAddedTitle),
                tr_args(
                    MenusKey::ToastFolderAddedBody,
                    &[("path", display_path(path))],
                ),
            );
        }
        state.settings_status.set(Some(tr_plural(
            MenusKey::StatusFoldersAdded,
            registered.len() as u64,
            &[],
        )));
    }
    for refusal in rejections {
        riff_gui_bridge::toasts::push(
            state,
            NoticeSeverity::Warning,
            tr(MenusKey::ToastFolderNotAddedTitle),
            error_text(&refusal),
        );
        state.settings_status.set(Some(error_text(&refusal)));
    }
    registered.len()
}

/// The folder picker's failure sentence: the platform's error plus the
/// typed-path fallback, the one body every picker failure toast carries.
#[must_use]
pub fn picker_failure_body(error: &dyn std::fmt::Display) -> String {
    error_text(&DetailMessage::new(
        MenusKey::ToastPickerFailedBody,
        error.to_string(),
    ))
}

/// Report a picker failure: the one Warning toast every platform error
/// carries, before the typed-path fallback opens.
pub fn report_picker_failure(state: UiState, error: &dyn std::fmt::Display) {
    riff_gui_bridge::toasts::push(
        state,
        NoticeSeverity::Warning,
        tr(MenusKey::ToastPickerFailedTitle),
        picker_failure_body(error),
    );
}

/// Open the system folder picker. A platform whose dialog errors lands on
/// the typed-path fallback: the Settings Library page, whose field takes the
/// same path.
pub fn pick_folders(model: Stored<UiModel>, state: UiState) {
    spawn(async move {
        let answer = file_dialog()
            .title(tr(MenusKey::DialogAddFolders))
            .open_folders()
            .await;
        match answer {
            Ok(paths) => {
                let _ = accept_paths(model, state, &paths);
            }
            Err(e) => {
                report_picker_failure(state, &e);
                riff_gui_screens::settings::open_library(model, state);
            }
        }
    });
}

/// Open the system folder picker for Library Path `id`'s Locate action. The
/// chosen folder resolves through the Locate rule in the Settings surface;
/// a cancelled dialog changes nothing, and a platform whose dialog errors
/// reports the standard picker-failure toast and lands on Settings → Library.
pub fn pick_locate_folder(model: Stored<UiModel>, state: UiState, id: String, label: String) {
    spawn(async move {
        let answer = file_dialog()
            .title(tr_args(
                SettingsKey::LibraryLocateHeading,
                &[("label", label.clone())],
            ))
            .open_folder()
            .await;
        match answer {
            Ok(Some(path)) => {
                let canonical = std::fs::canonicalize(&path).unwrap_or(path);
                let candidate = PathBuf::from(riff_backend::app::peel_verbatim_prefix(
                    &canonical.to_string_lossy(),
                ));
                riff_gui_screens::settings::choose_locate_candidate(
                    model, state, id, label, candidate,
                );
            }
            Ok(None) => {}
            Err(error) => {
                report_picker_failure(state, &error);
                riff_gui_screens::settings::open_library(model, state);
            }
        }
    });
}

/// Accept one drop's `file:` URIs.
pub fn accept_drop(model: Stored<UiModel>, state: UiState, uris: &[String]) {
    let paths: Vec<PathBuf> = uris.iter().filter_map(|uri| path_from_uri(uri)).collect();
    let _ = accept_paths(model, state, &paths);
}

/// A `file:` URI as a local path: the scheme stripped, percent escapes
/// decoded, and Windows' leading slash before the drive letter dropped.
#[must_use]
pub fn path_from_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let decoded = percent_decode(rest);
    #[cfg(windows)]
    let decoded = decoded.strip_prefix('/').unwrap_or(&decoded).to_owned();
    Some(PathBuf::from(decoded))
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%'
            && at + 2 < bytes.len()
            && let (Some(high), Some(low)) = (hex(bytes[at + 1]), hex(bytes[at + 2]))
        {
            out.push(high * 16 + low);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_uri_decodes_to_a_path() {
        let path = path_from_uri("file:///music/My%20Album").expect("a file uri parses");
        assert!(path.to_string_lossy().contains("My Album"));
        assert!(path_from_uri("https://example.com/x").is_none());
    }
}
