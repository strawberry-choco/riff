use riff_library::app::cancel_token::CancelToken;
use riff_persistence::store::ScanOptions;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// Sequential filesystem walker for Library Scan.
///
/// There is no private worker pool: the scanner walks one root's entries in
/// order, and cancellation arrives per scan call as that root job's
/// [`CancelToken`]. Directory chunks and metadata reads are paced by the
/// shared work budget in the library application layer instead.
#[derive(Debug, Clone, Default)]
pub struct AudioFileScanner;

impl AudioFileScanner {
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    /// Recursively collect audio files under `path`, honoring the Library
    /// Scan options (design-handoff issue 12): `skip_hidden_files` prunes
    /// dot-entries, `formats` decides which extensions are indexed.
    /// Directory entries that cannot be read (permissions etc.) are logged
    /// and skipped, so a scan never fails outright.
    ///
    /// The handle is stateless (cancellation is per scan call), but keeping a
    /// `&self` receiver matches the other infra adapters composed by the
    /// Composition Root.
    #[allow(clippy::unused_self)]
    pub fn scan(&self, path: &Path, options: &ScanOptions, cancel: &CancelToken) -> Vec<PathBuf> {
        // A single file passed as the scan root (the picker can produce one)
        // stays a one-file scan; read_dir would otherwise report an error.
        if path.is_file() {
            return if is_audio_path(path, options) {
                vec![path.to_path_buf()]
            } else {
                Vec::new()
            };
        }
        // A symlink at the top level falls back to the sequential walk so
        // link-following and loop handling stay exactly walkdir's.
        let read_dir = match std::fs::read_dir(path) {
            Ok(read_dir) => read_dir,
            Err(error) => {
                tracing::warn!(
                    "Permission denied or error accessing {}: {error}",
                    path.display()
                );
                return Vec::new();
            }
        };
        let mut roots = Vec::new();
        for entry in read_dir {
            if cancel.is_cancelled() {
                return Vec::new();
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    tracing::warn!(
                        "Permission denied or error accessing {}: {error}",
                        path.display()
                    );
                    continue;
                }
            };
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(error) => {
                    tracing::warn!(
                        "Permission denied or error accessing {}: {error}",
                        entry.path().display()
                    );
                    continue;
                }
            };
            if file_type.is_symlink() {
                return scan_sequential(path, options, cancel);
            }
            let name = entry.file_name();
            if options.skip_hidden_files && is_hidden_name(&name) {
                continue;
            }
            roots.push(RootItem {
                path: entry.path(),
                is_dir: file_type.is_dir(),
            });
        }
        scan_root_chunk(&roots, options, cancel)
    }
}

fn scan_sequential(path: &Path, options: &ScanOptions, cancel: &CancelToken) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in WalkDir::new(path)
        .follow_links(true)
        .into_iter()
        // The scan root is never pruned: the user picked it explicitly,
        // so only entries inside it answer to skip-hidden (tempdir-style
        // dot-prefixed roots would otherwise empty the walk).
        .filter_entry(|e| e.depth() == 0 || !options.skip_hidden_files || !is_hidden(e))
    {
        if cancel.is_cancelled() {
            break;
        }
        match entry {
            Ok(entry) => {
                if entry.file_type().is_file() && is_audio_path(entry.path(), options) {
                    files.push(entry.into_path());
                }
            }
            Err(e) => {
                if let Some(path) = e.path() {
                    tracing::warn!(
                        "Permission denied or error accessing {}: {}",
                        path.display(),
                        e
                    );
                }
            }
        }
    }
    files
}

struct RootItem {
    path: PathBuf,
    is_dir: bool,
}

fn is_audio_path(path: &Path, options: &ScanOptions) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            options
                .formats
                .iter()
                .any(|format| format.eq_ignore_ascii_case(ext))
        })
}

fn is_hidden_name(name: &std::ffi::OsStr) -> bool {
    name.as_encoded_bytes().starts_with(b".")
}

fn scan_root_chunk(
    roots: &[RootItem],
    options: &ScanOptions,
    cancel: &CancelToken,
) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for root in roots {
        if cancel.is_cancelled() {
            break;
        }
        if !root.is_dir {
            if is_audio_path(&root.path, options) {
                files.push(root.path.clone());
            }
            continue;
        }
        for entry in WalkDir::new(&root.path)
            .follow_links(true)
            .into_iter()
            .filter_entry(|e| e.depth() == 0 || !options.skip_hidden_files || !is_hidden(e))
        {
            if cancel.is_cancelled() {
                return files;
            }
            match entry {
                Ok(entry) => {
                    if entry.file_type().is_file() && is_audio_path(entry.path(), options) {
                        files.push(entry.into_path());
                    }
                }
                Err(error) => {
                    if let Some(path) = error.path() {
                        tracing::warn!(
                            "Permission denied or error accessing {}: {}",
                            path.display(),
                            error
                        );
                    }
                }
            }
        }
    }
    files
}

fn is_hidden(entry: &walkdir::DirEntry) -> bool {
    entry.file_name().as_encoded_bytes().starts_with(b".")
}
