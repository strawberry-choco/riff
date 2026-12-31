use riff_load_balancer::app::cancel_token::CancelToken;
use riff_load_balancer::app::work_budget::{WorkBudget, WorkPermit};
use riff_persistence::store::ScanOptions;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// Sequential filesystem walker for Library Scan.
///
/// There is no private worker pool: the scanner walks one root's entries in
/// order, and cancellation arrives per scan call as that root job's
/// [`CancelToken`]. Every top-level directory chunk acquires one background
/// permit from the shared [`WorkBudget`] before it is walked and drops it
/// after; metadata reads are paced the same way by the Library Scan service.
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
    /// Each top-level directory chunk takes one background permit from
    /// `budget` around its walk (`acquire_background`), checking `cancel`
    /// before and after the wait and dropping the permit before the next
    /// chunk. A cancelled or zero-permit budget wait stops the walk and
    /// returns the files found so far; the caller's token check turns that
    /// into a cancelled scan. The single-file root and the top-level symlink
    /// fallback walk each count as one chunk.
    #[allow(clippy::unused_self)]
    pub fn scan(
        &self,
        path: &Path,
        options: &ScanOptions,
        cancel: &CancelToken,
        budget: &WorkBudget,
    ) -> Vec<PathBuf> {
        let mut applied_qos = None;
        let mut gate = || -> Option<WorkPermit> {
            if cancel.is_cancelled() {
                return None;
            }
            let permit = budget.acquire_background(cancel).ok()?;
            if cancel.is_cancelled() {
                return None;
            }
            // Re-evaluate the live profile's scheduling class for this
            // background walk chunk, so a profile change takes effect mid-walk.
            applied_qos = Some(budget.refresh_thread_qos(applied_qos));
            Some(permit)
        };
        self.scan_with_gate(path, options, cancel, &mut gate)
    }

    #[allow(clippy::unused_self)]
    fn scan_with_gate(
        &self,
        path: &Path,
        options: &ScanOptions,
        cancel: &CancelToken,
        gate: &mut dyn FnMut() -> Option<WorkPermit>,
    ) -> Vec<PathBuf> {
        // A single file passed as the scan root (the picker can produce one)
        // stays a one-file scan; read_dir would otherwise report an error.
        if path.is_file() {
            let Some(_chunk) = gate() else {
                return Vec::new();
            };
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
                let Some(_chunk) = gate() else {
                    return Vec::new();
                };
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
        // Walk each top-level chunk under its own background permit, in root
        // order, so the file order is identical to the unbudgeted walk.
        let mut files = Vec::new();
        for root in &roots {
            let Some(_permit) = gate() else {
                break;
            };
            if cancel.is_cancelled() {
                break;
            }
            collect_root(root, options, cancel, &mut files);
        }
        files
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

/// Append every audio file under one top-level root item to `files`, in
/// walkdir order.
fn collect_root(
    root: &RootItem,
    options: &ScanOptions,
    cancel: &CancelToken,
    files: &mut Vec<PathBuf>,
) {
    if cancel.is_cancelled() {
        return;
    }
    if !root.is_dir {
        if is_audio_path(&root.path, options) {
            files.push(root.path.clone());
        }
        return;
    }
    for entry in WalkDir::new(&root.path)
        .follow_links(true)
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || !options.skip_hidden_files || !is_hidden(e))
    {
        if cancel.is_cancelled() {
            return;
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

fn is_hidden(entry: &walkdir::DirEntry) -> bool {
    entry.file_name().as_encoded_bytes().starts_with(b".")
}

#[cfg(test)]
mod tests {
    use super::*;
    use riff_load_balancer::app::work_budget::LoadProfile;
    use riff_load_balancer::domain::load::LoadSample;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    fn options() -> ScanOptions {
        ScanOptions::default()
    }

    fn zero_permit_budget() -> WorkBudget {
        let budget = WorkBudget::with_cores(LoadProfile::Light, 4);
        budget.set_sample(LoadSample::new(1.0, 1.0, 1.0));
        budget
    }

    #[test]
    fn scan_with_zero_permits_and_a_cancelled_token_returns_empty_promptly() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("a")).unwrap();
        std::fs::write(dir.path().join("a").join("one.flac"), "x").unwrap();
        std::fs::create_dir(dir.path().join("b")).unwrap();
        std::fs::write(dir.path().join("b").join("two.flac"), "x").unwrap();
        let budget = zero_permit_budget();
        let cancel = CancelToken::new();
        cancel.cancel();
        let started = Instant::now();
        let found = AudioFileScanner::new().scan(dir.path(), &options(), &cancel, &budget);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "a cancelled zero-permit walk returns promptly"
        );
        assert!(found.is_empty(), "no chunk ran without a permit");
    }

    #[test]
    fn scan_chunks_take_and_release_a_permit_per_top_level_entry() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a", "b"] {
            std::fs::create_dir(dir.path().join(name)).unwrap();
            std::fs::write(dir.path().join(name).join("t.flac"), "x").unwrap();
        }
        // One background permit: the sequential chunk loop takes and releases
        // it for each top-level entry, so the walk completes rather than
        // deadlocking on a second acquisition.
        let budget = WorkBudget::with_cores(LoadProfile::Light, 4);
        assert_eq!(budget.background_limit(), 1);
        let cancel = CancelToken::new();
        let mut found = AudioFileScanner::new().scan(dir.path(), &options(), &cancel, &budget);
        found.sort();
        assert_eq!(found.len(), 2);
        assert!(
            budget.acquire_background(&CancelToken::new()).is_ok(),
            "every chunk permit was released"
        );
    }

    #[test]
    fn scan_token_observing_a_raised_stop_aborts_the_chunk_walk() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("a")).unwrap();
        std::fs::write(dir.path().join("a").join("one.flac"), "x").unwrap();
        let budget = zero_permit_budget();
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = CancelToken::new();
        cancel.observe_stop(Arc::clone(&stop));
        // The stop lever alone, with no token cancel, reads as cancellation.
        stop.store(true, Ordering::Relaxed);
        let started = Instant::now();
        let found = AudioFileScanner::new().scan(dir.path(), &options(), &cancel, &budget);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "a stop raised on the observed lever aborts the chunk wait promptly"
        );
        assert_eq!(found, [] as [std::path::PathBuf; 0]);
    }

    #[test]
    fn scan_keeps_file_order_and_format_filter_across_chunks() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("z.mp3"), "x").unwrap();
        std::fs::create_dir(dir.path().join("a")).unwrap();
        std::fs::write(dir.path().join("a").join("inner.flac"), "x").unwrap();
        std::fs::write(dir.path().join("a").join("notes.txt"), "x").unwrap();
        std::fs::write(dir.path().join(".hidden.mp3"), "x").unwrap();
        let budget = WorkBudget::default();
        let cancel = CancelToken::new();
        let single = AudioFileScanner::new().scan(dir.path(), &options(), &cancel, &budget);
        let budget2 = WorkBudget::default();
        let multi = AudioFileScanner::new().scan(dir.path(), &options(), &cancel, &budget2);
        assert_eq!(single, multi, "same file order for a given root");
        let names: Vec<String> = single
            .iter()
            .map(|p| {
                p.strip_prefix(dir.path())
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(
            names.len(),
            2,
            "hidden and non-audio files stay out: {names:?}"
        );
        assert!(names.contains(&"z.mp3".to_string()));
        let nested = format!("a{}inner.flac", std::path::MAIN_SEPARATOR);
        assert!(names.contains(&nested));
    }
}
