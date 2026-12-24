//! Fidelity source-stamp reader: a file's length and nanosecond modification
//! time, read from filesystem metadata without opening or decoding the audio.

use riff_library::app::errors::LibraryError;
use riff_library::infra::ports::{FidelitySourceStamps, SourceStamp};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// The filesystem-backed [`FidelitySourceStamps`] adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct FileSourceStamps;

impl FileSourceStamps {
    /// Build the source-stamp reader.
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl FidelitySourceStamps for FileSourceStamps {
    fn stamp(&self, path: &Path) -> Result<SourceStamp, LibraryError> {
        let metadata = std::fs::metadata(path)
            .map_err(|e| fidelity_error(path, format!("cannot read metadata: {e}")))?;
        let modified = metadata
            .modified()
            .map_err(|e| fidelity_error(path, format!("cannot read modification time: {e}")))?;
        let mtime_nanos =
            system_time_to_nanos(modified).map_err(|reason| fidelity_error(path, reason))?;
        Ok(SourceStamp {
            len: metadata.len(),
            mtime_nanos,
        })
    }
}

fn system_time_to_nanos(time: SystemTime) -> Result<i64, &'static str> {
    const OUT_OF_RANGE: &str = "modification time is out of range";
    let nanos: i128 = match time.duration_since(UNIX_EPOCH) {
        Ok(elapsed) => i128::try_from(elapsed.as_nanos()).map_err(|_| OUT_OF_RANGE)?,
        Err(before) => -i128::try_from(before.duration().as_nanos()).map_err(|_| OUT_OF_RANGE)?,
    };
    i64::try_from(nanos).map_err(|_| OUT_OF_RANGE)
}

fn fidelity_error(path: &Path, reason: impl std::fmt::Display) -> LibraryError {
    LibraryError::Fidelity(format!("{}: {reason}", path.display()))
}
