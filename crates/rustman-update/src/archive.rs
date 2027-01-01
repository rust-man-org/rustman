use std::fs::OpenOptions;
use std::io::{Read as _, Write as _};
use std::path::Path;

use crate::error::UpdateError;

/// The executable inside a release archive.
#[cfg(not(target_os = "windows"))]
const BIN_NAME: &str = "rustman";
#[cfg(target_os = "windows")]
const BIN_NAME: &str = "rustman.exe";

/// The most a release binary may expand to once decompressed. A release
/// binary is around 30 MB; the archive download is already capped at the same
/// size, so anything past it is a decompression bomb.
const MAX_BINARY_BYTES: u64 = 256 * 1024 * 1024;

/// Unpacks the binary from a downloaded archive and swaps it in for the
/// running executable. Blocking: decompression and file I/O.
pub(crate) fn replace_running_binary(archive: &[u8]) -> Result<(), UpdateError> {
    let current = std::env::current_exe()?;
    let tmp = current
        .parent()
        .ok_or(UpdateError::NoExeDir)?
        .join(".rustman-update.tmp");
    let result: Result<(), UpdateError> = (|| {
        extract_binary(archive, &tmp)?;
        verify_binary(&tmp)?;
        self_replace::self_replace(&tmp)?;
        Ok(())
    })();
    remove_temp(&tmp, result.is_ok());
    result
}

/// Writes a downloaded `AppImage` over the `AppImage` file the app is running
/// from. Renaming over it leaves the running mount's inode alone; the next
/// launch runs the new file.
pub(crate) fn replace_appimage(appimage: &[u8]) -> Result<(), UpdateError> {
    let path = std::env::var_os("APPIMAGE")
        .filter(|path| !path.is_empty())
        .map(std::path::PathBuf::from)
        .ok_or(UpdateError::NotInAppImage)?;
    replace_appimage_at(&path, appimage)
}

fn replace_appimage_at(path: &Path, appimage: &[u8]) -> Result<(), UpdateError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or(UpdateError::NoAppImageDir)?;
    let tmp = parent.join(".rustman-appimage-update.tmp");
    let result: Result<(), UpdateError> = (|| {
        let mut file = create_temp(&tmp)?;
        file.write_all(appimage)?;
        drop(file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
        }
        verify_binary(&tmp)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Removes a temp file, warning only when an update otherwise succeeded and
/// the leftover could matter. Not finding it is normal: `self_replace` moves
/// the binary into place on some platforms.
fn remove_temp(tmp: &Path, succeeded: bool) {
    if let Err(e) = std::fs::remove_file(tmp)
        && e.kind() != std::io::ErrorKind::NotFound
        && succeeded
    {
        log::warn!("could not remove {}: {e}", tmp.display());
    }
}

/// Creates a fresh temp file, refusing to follow or replace whatever is
/// already at `path`. A leftover from a killed update is unlinked (a symlink
/// is removed, never followed) and creation tried once more.
fn create_temp(path: &Path) -> std::io::Result<std::fs::File> {
    match open_exclusive(path) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let _ = std::fs::remove_file(path);
            open_exclusive(path)
        }
        other => other,
    }
}

fn open_exclusive(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o700);
    }
    options.open(path)
}

/// Refuses anything that doesn't start like an ELF, Mach-O or PE binary.
/// Reads only the four magic bytes; the file can be hundreds of megabytes.
fn verify_binary(path: &Path) -> Result<(), UpdateError> {
    let mut file = std::fs::File::open(path)?;
    let mut magic = [0u8; 4];
    match file.read_exact(&mut magic) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
            return Err(UpdateError::TooSmall);
        }
        Err(e) => return Err(e.into()),
    }
    match magic {
        [0x7f, b'E', b'L', b'F']
        | [0xcf, 0xfa, 0xed, 0xfe]
        | [0xca, 0xfe, 0xba, 0xbe]
        | [0xbe, 0xba, 0xfe, 0xca]
        | [b'M', b'Z', _, _] => Ok(()),
        other => Err(UpdateError::NotABinary(other)),
    }
}

#[cfg(not(target_os = "windows"))]
fn extract_binary(archive: &[u8], out: &Path) -> Result<(), UpdateError> {
    extract_binary_capped(archive, out, MAX_BINARY_BYTES)
}

#[cfg(target_os = "windows")]
fn extract_binary(archive: &[u8], out: &Path) -> Result<(), UpdateError> {
    extract_binary_capped(archive, out, MAX_BINARY_BYTES)
}

#[cfg(not(target_os = "windows"))]
fn extract_binary_capped(archive: &[u8], out: &Path, limit: u64) -> Result<(), UpdateError> {
    use std::os::unix::fs::PermissionsExt;

    let result: Result<(), UpdateError> = (|| {
        let mut tarball = tar::Archive::new(flate2::read::GzDecoder::new(archive));
        for entry in tarball.entries()? {
            let entry = entry?;
            // The Linux tarball opens with a `rustman/` directory entry, whose
            // file name is also `rustman`.
            let is_binary = entry.header().entry_type().is_file()
                && entry
                    .path()
                    .is_ok_and(|p| p.file_name() == Some(std::ffi::OsStr::new(BIN_NAME)));
            if !is_binary {
                continue;
            }
            let declared = entry.header().size()?;
            if declared > limit {
                return Err(UpdateError::ExtractedTooLarge(declared));
            }
            let mut file = create_temp(out)?;
            let copied = std::io::copy(&mut entry.take(limit.saturating_add(1)), &mut file)?;
            if copied > limit {
                return Err(UpdateError::ExtractedTooLarge(copied));
            }
            file.flush()?;
            drop(file);
            std::fs::set_permissions(out, std::fs::Permissions::from_mode(0o755))?;
            return Ok(());
        }
        Err(UpdateError::NotInArchive(BIN_NAME))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(out);
    }
    result
}

#[cfg(target_os = "windows")]
fn extract_binary_capped(archive: &[u8], out: &Path, limit: u64) -> Result<(), UpdateError> {
    let archive_error = |e: zip::result::ZipError| UpdateError::Archive(e.to_string());
    let result: Result<(), UpdateError> = (|| {
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive)).map_err(archive_error)?;
        for i in 0..zip.len() {
            let entry = zip.by_index(i).map_err(archive_error)?;
            let is_binary = entry
                .name()
                .is_ok_and(|name| name.rsplit(['/', '\\']).next() == Some(BIN_NAME));
            if !is_binary {
                continue;
            }
            let declared = entry.size();
            if declared > limit {
                return Err(UpdateError::ExtractedTooLarge(declared));
            }
            let mut file = create_temp(out)?;
            let copied = std::io::copy(&mut entry.take(limit.saturating_add(1)), &mut file)?;
            if copied > limit {
                return Err(UpdateError::ExtractedTooLarge(copied));
            }
            file.flush()?;
            return Ok(());
        }
        Err(UpdateError::NotInArchive(BIN_NAME))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(out);
    }
    result
}

#[cfg(all(test, not(target_os = "windows")))]
mod tests {
    use std::io::Write;

    use super::*;

    fn tarball(name: &str, content: &[u8]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append_data(&mut header, name, content).unwrap();
        let tar = builder.into_inner().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&tar).unwrap();
        gz.finish().unwrap()
    }

    /// A file path of the test's own under the temp dir, removed on drop so a
    /// failing test leaves nothing behind.
    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            Self(std::env::temp_dir().join(format!("rustman-update-{name}-{}", std::process::id())))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn the_binary_is_found_anywhere_in_the_tarball() {
        let out = Scratch::new("found");
        let archive = tarball("rustman/rustman", b"\x7fELF and the rest");
        extract_binary(&archive, &out.0).unwrap();
        verify_binary(&out.0).unwrap();
        assert_eq!(std::fs::read(&out.0).unwrap(), b"\x7fELF and the rest");
    }

    /// Laid out the way release.yml packs Linux builds: the `rustman/`
    /// directory entry first, then the binary inside it.
    #[test]
    fn the_binary_is_found_after_its_directory_entry() {
        let mut builder = tar::Builder::new(Vec::new());
        let mut dir = tar::Header::new_gnu();
        dir.set_entry_type(tar::EntryType::Directory);
        dir.set_size(0);
        dir.set_mode(0o755);
        builder
            .append_data(&mut dir, "rustman/", std::io::empty())
            .unwrap();
        let binary = b"\x7fELF and the rest";
        let mut file = tar::Header::new_gnu();
        file.set_size(binary.len() as u64);
        file.set_mode(0o755);
        builder
            .append_data(&mut file, "rustman/rustman", &binary[..])
            .unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&builder.into_inner().unwrap()).unwrap();

        let out = Scratch::new("after-dir");
        extract_binary(&gz.finish().unwrap(), &out.0).unwrap();
        assert_eq!(std::fs::read(&out.0).unwrap(), binary);
    }

    #[test]
    fn an_archive_without_the_binary_is_an_error() {
        let out = Scratch::new("missing");
        let err = extract_binary(&tarball("rustman/README", b"hi"), &out.0).unwrap_err();
        assert_eq!(err.to_string(), "'rustman' not found in archive");
    }

    #[test]
    fn a_binary_past_the_extraction_limit_is_refused_and_leaves_no_temp_file() {
        let out = Scratch::new("too-big");
        let archive = tarball("rustman/rustman", b"\x7fELF and the rest");
        let err = extract_binary_capped(&archive, &out.0, 8).unwrap_err();
        assert!(matches!(err, UpdateError::ExtractedTooLarge(_)), "{err}");
        assert!(!out.0.exists());
    }

    /// A directory of the test's own under the temp dir, removed on drop.
    struct ScratchDir(std::path::PathBuf);

    impl ScratchDir {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("rustman-update-dir-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn an_appimage_replaces_the_file_and_stays_executable() {
        use std::os::unix::fs::PermissionsExt;

        let dir = ScratchDir::new("appimage");
        let path = dir.0.join("Rustman-linux-x86_64.AppImage");
        std::fs::write(&path, b"old appimage").unwrap();

        replace_appimage_at(&path, b"\x7fELFnew appimage").unwrap();

        assert_eq!(std::fs::read(&path).unwrap(), b"\x7fELFnew appimage");
        assert_ne!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o111,
            0
        );
        assert!(!dir.0.join(".rustman-appimage-update.tmp").exists());
    }

    #[test]
    fn a_non_elf_appimage_is_refused_and_leaves_the_old_file() {
        let dir = ScratchDir::new("appimage-bad");
        let path = dir.0.join("Rustman-linux-x86_64.AppImage");
        std::fs::write(&path, b"old appimage").unwrap();

        let err = replace_appimage_at(&path, b"<html>").unwrap_err();

        assert!(matches!(err, UpdateError::NotABinary(_)));
        assert_eq!(std::fs::read(&path).unwrap(), b"old appimage");
        assert!(!dir.0.join(".rustman-appimage-update.tmp").exists());
    }

    #[test]
    fn a_leftover_temp_symlink_is_not_followed() {
        let dir = ScratchDir::new("appimage-symlink");
        let path = dir.0.join("Rustman-linux-x86_64.AppImage");
        let victim = dir.0.join("victim");
        std::fs::write(&path, b"old appimage").unwrap();
        std::fs::write(&victim, b"untouched").unwrap();
        std::os::unix::fs::symlink(&victim, dir.0.join(".rustman-appimage-update.tmp")).unwrap();

        replace_appimage_at(&path, b"\x7fELFnew appimage").unwrap();

        assert_eq!(std::fs::read(&path).unwrap(), b"\x7fELFnew appimage");
        assert_eq!(std::fs::read(&victim).unwrap(), b"untouched");
    }

    #[test]
    fn non_binaries_are_refused() {
        let out = Scratch::new("refused");
        std::fs::write(&out.0, b"<html>").unwrap();
        assert!(matches!(
            verify_binary(&out.0),
            Err(UpdateError::NotABinary(_))
        ));
        std::fs::write(&out.0, b"MZ").unwrap();
        assert!(matches!(verify_binary(&out.0), Err(UpdateError::TooSmall)));
    }
}
