//! Filesystem adapters: the walkdir scanner and the notify watcher, serving
//! riff-library's scanning and [`FilesystemWatch`](riff_library::infra::ports::FilesystemWatch)
//! needs.

pub mod scanner;
pub mod source_stamp;
pub mod watcher;

pub use scanner::AudioFileScanner;
pub use source_stamp::FileSourceStamps;
pub use watcher::FilesystemWatcher;
