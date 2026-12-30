//! Judging a playlist name before it reaches the store.
//!
//! The store refuses a name that is already taken across both sidebar tables
//! (user playlists and custom smart playlists), and it refuses nothing else.
//! Two refusals are the application layer's job, and both the GUI and the CLI
//! make them in the same order: a name that is empty once trimmed, and a name
//! that collides with one of the six built-in smart playlists — those exist
//! only as code, so the store cannot see them.

use riff_backend::app::playlist_name::builtin_smart_list_name_conflict;

use crate::cli::output::CliError;

/// Judge a playlist name the way the app's own editor does.
///
/// Returns the trimmed name when it is usable, or the refusal the user sees.
/// The built-in collision is refused first, because "Favorites" is a
/// well-formed name that merely belongs to a list the user cannot rename.
///
/// # Errors
///
/// Returns a [`CliError`] when the name is empty once trimmed, or when it
/// collides with a built-in smart playlist's name.
pub fn judge_name(draft: &str) -> Result<String, CliError> {
    let name = draft.trim();
    if name.is_empty() {
        return Err(CliError::new("a playlist name cannot be empty"));
    }
    if let Some(conflict) = builtin_smart_list_name_conflict(name) {
        return Err(CliError::new(format!(
            "{} is a built-in smart playlist; choose another name",
            conflict.kind.display_name()
        )));
    }
    Ok(name.to_owned())
}
