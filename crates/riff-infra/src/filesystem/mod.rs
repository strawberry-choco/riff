//! Filesystem adapters: the walkdir scanner, the notify watcher, and the
//! platform volume observer, serving riff-library's scanning,
//! [`FilesystemWatch`](riff_library::infra::ports::FilesystemWatch) and
//! [`VolumeObserver`](riff_library::infra::ports::VolumeObserver) needs.

pub mod scanner;
pub mod source_stamp;
pub mod volumes;
pub mod watcher;

pub use scanner::AudioFileScanner;
pub use source_stamp::FileSourceStamps;
pub use volumes::SystemVolumeObserver;
pub use watcher::FilesystemWatcher;
