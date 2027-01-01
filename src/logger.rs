//! The app's log: warnings and errors from Rustman's own crates, appended to
//! `rustman.log` in the data directory and echoed to stderr. A Windows build
//! has no console, so the file is the only place they can be read.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use log::{Level, LevelFilter, Log, Metadata, Record};

const FILE: &str = "rustman.log";
const ROTATED: &str = "rustman.log.1";
/// A log past this size at startup moves to [`ROTATED`], replacing it.
const ROTATE_BYTES: u64 = 1024 * 1024;

struct Logger {
    file: Option<Mutex<File>>,
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= Level::Warn && metadata.target().starts_with("rustman")
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = format!(
            "{} {} {}: {}\n",
            jiff::ZonedDateTime::now().strftime("%Y-%m-%d %H:%M:%S%.3f"),
            record.level(),
            record.target(),
            record.args()
        );
        let _ = io::stderr().write_all(line.as_bytes());
        if let Some(Ok(mut file)) = self.file.as_ref().map(Mutex::lock) {
            let _ = file.write_all(line.as_bytes());
        }
    }

    fn flush(&self) {}
}

/// Starts logging into `data_dir`, or to stderr alone when the file can't
/// be opened.
pub fn init(data_dir: &Path) {
    static LOGGER: OnceLock<Logger> = OnceLock::new();
    let mut failed = None;
    let logger = LOGGER.get_or_init(|| Logger {
        file: open(data_dir).map(Mutex::new).map_err(|e| failed = Some(e)).ok(),
    });
    if log::set_logger(logger).is_ok() {
        log::set_max_level(LevelFilter::Warn);
    }
    if let Some(e) = failed {
        log::warn!("can't write the log in {}: {e}", data_dir.display());
    }
}

fn open(data_dir: &Path) -> io::Result<File> {
    crate::services::storage::create_private_dir(data_dir)?;
    let path = data_dir.join(FILE);
    if fs::metadata(&path).is_ok_and(|m| m.len() > ROTATE_BYTES) {
        let _ = fs::rename(&path, data_dir.join(ROTATED));
    }
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    #[test]
    fn a_log_past_its_size_moves_aside_at_startup() {
        let dir = TempDir::new("log-rotate");
        let big = vec![b'x'; usize::try_from(ROTATE_BYTES).unwrap() + 1];
        fs::write(dir.path().join(FILE), &big).unwrap();

        drop(open(dir.path()).unwrap());

        assert_eq!(fs::read(dir.path().join(ROTATED)).unwrap(), big);
        assert_eq!(fs::read(dir.path().join(FILE)).unwrap(), b"");
        drop(open(dir.path()).unwrap());
        assert_eq!(fs::read(dir.path().join(ROTATED)).unwrap().len(), big.len(), "a small log stays");
    }

    #[test]
    fn only_rustmans_own_warnings_and_errors_are_written() {
        let dir = TempDir::new("log-filter");
        let logger = Logger { file: Some(Mutex::new(open(dir.path()).unwrap())) };
        for (level, target) in [
            (Level::Warn, "rustman_store::rows"),
            (Level::Error, "rustman::app::boot"),
            (Level::Info, "rustman::app"),
            (Level::Warn, "wgpu_core::device"),
        ] {
            logger.log(&Record::builder().level(level).target(target).args(format_args!("{target}")).build());
        }

        let written = fs::read_to_string(dir.path().join(FILE)).unwrap();
        let lines: Vec<_> = written.lines().map(|l| l.split_once(' ').unwrap().1.split_once(' ').unwrap().1).collect();
        assert_eq!(
            lines,
            ["WARN rustman_store::rows: rustman_store::rows", "ERROR rustman::app::boot: rustman::app::boot"]
        );
    }
}
