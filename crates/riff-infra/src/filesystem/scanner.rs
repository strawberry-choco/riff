use riff_persistence::store::ScanOptions;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use walkdir::WalkDir;

pub struct AudioFileScanner {
    cancel_flag: Arc<AtomicBool>,
}

impl AudioFileScanner {
    pub fn new(cancel_flag: Arc<AtomicBool>) -> Self {
        Self { cancel_flag }
    }

    /// Recursively collect audio files under `path`, honoring the Library
    /// Scan options (design-handoff issue 12): `skip_hidden_files` prunes
    /// dot-entries, `formats` decides which extensions are indexed.
    /// Directory entries that cannot be read (permissions etc.) are logged
    /// and skipped, so a scan never fails outright.
    pub fn scan(&self, path: &Path, options: &ScanOptions) -> Vec<PathBuf> {
        // A single file passed as the scan root (the picker can produce one)
        // stays a one-file scan; read_dir would otherwise report an error.
        if path.is_file() {
            return if is_audio_path(path, options) {
                vec![path.to_path_buf()]
            } else {
                Vec::new()
            };
        }
        // Top-level entries are the unit of parallel work. A symlink at the
        // top level falls back to the sequential walk so link-following and
        // loop handling stay exactly walkdir's.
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
                return self.scan_sequential(path, options);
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
        if roots.len() < 2 {
            return self.scan_roots_sequential(roots, options);
        }
        let workers = std::thread::available_parallelism()
            .map_or(1, std::num::NonZeroUsize::get)
            .min(8)
            .min(roots.len());
        let chunk_size = roots.len().div_ceil(workers);
        let mut files = Vec::new();
        std::thread::scope(|scope| {
            let handles: Vec<_> = roots
                .chunks(chunk_size)
                .map(|chunk| {
                    let cancel = &self.cancel_flag;
                    scope.spawn(move || scan_root_chunk(chunk, options, cancel))
                })
                .collect();
            for handle in handles {
                match handle.join() {
                    Ok(mut part) => files.append(&mut part),
                    Err(panic) => std::panic::resume_unwind(panic),
                }
            }
        });
        files
    }

    fn scan_sequential(&self, path: &Path, options: &ScanOptions) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for entry in WalkDir::new(path)
            .follow_links(true)
            .into_iter()
            // The scan root is never pruned: the user picked it explicitly,
            // so only entries inside it answer to skip-hidden (tempdir-style
            // dot-prefixed roots would otherwise empty the walk).
            .filter_entry(|e| e.depth() == 0 || !options.skip_hidden_files || !is_hidden(e))
        {
            if self.cancel_flag.load(Ordering::Relaxed) {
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

    fn scan_roots_sequential(&self, roots: Vec<RootItem>, options: &ScanOptions) -> Vec<PathBuf> {
        scan_root_chunk(&roots, options, &self.cancel_flag)
    }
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

fn scan_root_chunk(roots: &[RootItem], options: &ScanOptions, cancel: &AtomicBool) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for root in roots {
        if cancel.load(Ordering::Relaxed) {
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
            if cancel.load(Ordering::Relaxed) {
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
