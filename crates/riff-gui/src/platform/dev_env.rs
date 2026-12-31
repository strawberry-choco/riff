//! Development data isolation.
//!
//! A development build keeps its Application Store and every cache under the
//! workspace's `.tmp`, so a debug run never touches the production data in the
//! platform's data-local directory. The `.env` at the workspace root overrides
//! where that is, and a release build ignores the file entirely.
//!
//! The file is read as data, never applied to the process environment:
//! `std::env::set_var` is `unsafe` under edition 2024 and this crate forbids
//! unsafe code, so a pair is read out of the file when the caller asks for it.
//! Nothing here can change what another thread sees in its environment.

use std::path::PathBuf;

/// The key a `.env` uses to point a development run at its own data directory.
pub const DATA_DIR_KEY: &str = "RIFF_DATA_DIR";

/// The workspace root this build was compiled in, two levels above the
/// frontend's manifest (`crates/riff-gui`).
///
/// `None` in a release build: a packaged binary's working directory is whatever
/// the launcher chose, so the build tree is never consulted there.
#[must_use]
pub fn dev_workspace_root() -> Option<PathBuf> {
    if !cfg!(debug_assertions) {
        return None;
    }
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .map(std::path::Path::to_path_buf)
}

/// Where a development build keeps the store and the caches: `<workspace>/.tmp`.
///
/// `None` in a release build, where the platform's data-local directory is the
/// only location.
#[must_use]
pub fn dev_data_dir() -> Option<PathBuf> {
    dev_workspace_root().map(|root| root.join(".tmp"))
}

/// One key's value from the workspace `.env`, if the file has it.
///
/// A missing file, an unreadable one and a malformed line all answer `None`:
/// the `.env` is a development convenience, and a bad one must not stop the app
/// from starting.
#[must_use]
pub fn env_file_value(key: &str) -> Option<String> {
    let path = dev_workspace_root()?.join(".env");
    read_env_file_value(&path, key)
}

/// [`env_file_value`] over an explicit file, so a test can drive the reader
/// without a workspace `.env`.
///
/// Compiled only under the `dev-env` feature: a release build
/// (`--no-default-features`) drops the `dotenvy` dependency entirely, and the
/// `.env` is never consulted there — [`dev_workspace_root`] answers `None` and
/// so does the reader.
#[cfg(feature = "dev-env")]
fn read_env_file_value(path: &std::path::Path, key: &str) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let pairs = dotenvy::from_read_iter(std::io::BufReader::new(file));
    pairs
        .filter_map(Result::ok)
        .find(|(name, _)| name == key)
        .map(|(_, value)| value)
}

/// The release build's reader: the `.env` is ignored entirely.
#[cfg(not(feature = "dev-env"))]
fn read_env_file_value(_path: &std::path::Path, _key: &str) -> Option<String> {
    None
}

#[cfg(all(test, feature = "dev-env"))]
mod tests {
    use super::read_env_file_value;
    use std::io::Write;

    fn scratch(name: &str, contents: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join("riff-dev-env-tests");
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        let path = dir.join(name);
        let mut file = std::fs::File::create(&path).expect("the scratch file is writable");
        file.write_all(contents.as_bytes())
            .expect("the scratch file writes");
        path
    }

    #[test]
    fn a_key_in_the_file_comes_back_with_its_value() {
        let path = scratch("value.env", "RIFF_DATA_DIR=/tmp/riff-dev\nOTHER=1\n");
        assert_eq!(
            read_env_file_value(&path, "RIFF_DATA_DIR").as_deref(),
            Some("/tmp/riff-dev")
        );
    }

    #[test]
    fn an_absent_key_and_an_absent_file_both_answer_none() {
        let path = scratch("absent.env", "OTHER=1\n");
        assert_eq!(read_env_file_value(&path, "RIFF_DATA_DIR"), None);
        assert_eq!(
            read_env_file_value(
                std::path::Path::new("/nonexistent/riff.env"),
                "RIFF_DATA_DIR"
            ),
            None
        );
    }

    #[test]
    fn the_reader_does_not_touch_the_process_environment() {
        let path = scratch("isolated.env", "RIFF_DATA_DIR=/tmp/riff-dev\n");
        let _ = read_env_file_value(&path, "RIFF_DATA_DIR");
        assert!(
            std::env::var_os("RIFF_DATA_DIR").is_none(),
            "reading the .env must not apply its pairs to the process environment"
        );
    }
}
