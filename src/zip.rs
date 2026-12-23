//! A minimal ZIP reader and writer, enough for skill packages: stored and
//! deflate entries, UTF-8 names, no zip64, no encryption. The module
//! depends on nothing else in the program, so `build.rs` can use the
//! writer to embed the built-in skills.
//!
//! The writer's output is byte-deterministic (fixed DOS timestamp), so
//! identical content produces identical packages and they can be diffed.

use std::fmt;
use std::path::{Path, PathBuf};

use miniz_oxide::deflate::compress_to_vec;
use miniz_oxide::inflate::decompress_to_vec_with_limit;

/// One file of an archive. Paths use `/` as the separator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipEntry {
    pub path: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZipError {
    NotArchive,
    Corrupt,
    /// The archive uses zip64, which this reader does not support.
    Zip64,
    /// A compression method other than stored (0) and deflate (8).
    UnsupportedMethod(u16, String),
    /// An entry that cannot be inflated, or one larger than the limit.
    BadEntry(String),
    /// The archive is sound, but a file of it cannot be written: the
    /// system's message.
    CannotWrite(String),
    /// An entry path that must not be written: what is wrong, and the path.
    Unsafe(&'static str, String),
    /// An archive too large for the format as this writer uses it.
    TooLarge,
}

impl fmt::Display for ZipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ZipError::NotArchive => {
                write!(f, "not a zip archive (end-of-central-directory not found)")
            }
            ZipError::Corrupt => write!(f, "corrupt zip archive (bad central directory)"),
            ZipError::Zip64 => write!(f, "zip64 archives are not supported"),
            ZipError::UnsupportedMethod(method, name) => write!(
                f,
                "unsupported zip compression method {method} (entry: {name})"
            ),
            ZipError::BadEntry(name) => {
                write!(f, "corrupt zip archive (entry cannot be read: {name})")
            }
            ZipError::CannotWrite(message) => {
                write!(f, "cannot create a file of the archive ({message})")
            }
            ZipError::Unsafe(what, path) => write!(f, "unsafe zip entry ({what}): {path}"),
            ZipError::TooLarge => write!(f, "zip archive exceeds the 4 GB format limit"),
        }
    }
}

impl std::error::Error for ZipError {}

/// The largest entry this reader inflates. Skill packages are far smaller.
const MAX_ENTRY_BYTES: usize = 256 * 1024 * 1024;

/// The CRC-32 of `bytes`, as zip files record it.
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in bytes {
        crc = (crc >> 8) ^ CRC_TABLE[((crc ^ u32::from(*byte)) & 0xFF) as usize];
    }
    !crc
}

static CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[n] = c;
        n += 1;
    }
    table
};

fn push_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

/// Writes the files as a zip archive, in the given order. Deflate is used
/// when it makes an entry smaller; the timestamp is fixed at 1980-01-01.
pub fn create_zip(files: &[ZipEntry]) -> Result<Vec<u8>, ZipError> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    let mut offset: u64 = 0;
    for file in files {
        let name = file.path.replace('\\', "/").into_bytes();
        let crc = crc32(&file.data);
        let deflated = compress_to_vec(&file.data, 9);
        let (method, payload) = if deflated.len() < file.data.len() {
            (8u16, deflated)
        } else {
            (0u16, file.data.clone())
        };
        let name_len = u16::try_from(name.len()).map_err(|_| ZipError::TooLarge)?;
        let sizes = |bytes: &[u8]| u32::try_from(bytes.len()).map_err(|_| ZipError::TooLarge);
        let compressed = sizes(&payload)?;
        let uncompressed = sizes(&file.data)?;

        push_u32(&mut out, 0x0403_4B50);
        push_u16(&mut out, 20);
        push_u16(&mut out, 0x0800); // UTF-8 names
        push_u16(&mut out, method);
        push_u16(&mut out, 0); // time
        push_u16(&mut out, 0x21); // date: 1980-01-01
        push_u32(&mut out, crc);
        push_u32(&mut out, compressed);
        push_u32(&mut out, uncompressed);
        push_u16(&mut out, name_len);
        push_u16(&mut out, 0);
        out.extend_from_slice(&name);
        out.extend_from_slice(&payload);

        push_u32(&mut central, 0x0201_4B50);
        push_u16(&mut central, 20);
        push_u16(&mut central, 20);
        push_u16(&mut central, 0x0800);
        push_u16(&mut central, method);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0x21);
        push_u32(&mut central, crc);
        push_u32(&mut central, compressed);
        push_u32(&mut central, uncompressed);
        push_u16(&mut central, name_len);
        // Extra field length, comment length, disk number start and
        // internal attributes: all zero.
        push_u32(&mut central, 0);
        push_u32(&mut central, 0);
        // External file attributes.
        push_u32(&mut central, 0);
        push_u32(
            &mut central,
            u32::try_from(offset).map_err(|_| ZipError::TooLarge)?,
        );
        central.extend_from_slice(&name);

        offset += u64::from(30 + name_len) + u64::from(compressed);
    }

    let entries = u16::try_from(files.len()).map_err(|_| ZipError::TooLarge)?;
    let central_size = u32::try_from(central.len()).map_err(|_| ZipError::TooLarge)?;
    let central_offset = u32::try_from(offset).map_err(|_| ZipError::TooLarge)?;
    out.extend_from_slice(&central);
    push_u32(&mut out, 0x0605_4B50);
    push_u16(&mut out, 0); // disk number
    push_u16(&mut out, 0); // disk with the central directory
    push_u16(&mut out, entries);
    push_u16(&mut out, entries);
    push_u32(&mut out, central_size);
    push_u32(&mut out, central_offset);
    push_u16(&mut out, 0); // comment length
    Ok(out)
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// Reads every entry, directories included (their names end with `/`).
pub fn read_zip(bytes: &[u8]) -> Result<Vec<ZipEntry>, ZipError> {
    // The end of the central directory sits at the end of the file, after
    // an optional comment of at most 65535 bytes.
    let last = bytes.len().checked_sub(22).ok_or(ZipError::NotArchive)?;
    let first = last.saturating_sub(65_535);
    let eocd = (first..=last)
        .rev()
        .find(|&at| u32_at(bytes, at) == Some(0x0605_4B50))
        .ok_or(ZipError::NotArchive)?;
    let count = u16_at(bytes, eocd + 10).ok_or(ZipError::Corrupt)?;
    let directory = u32_at(bytes, eocd + 16).ok_or(ZipError::Corrupt)?;
    if count == 0xFFFF || directory == 0xFFFF_FFFF {
        return Err(ZipError::Zip64);
    }

    let mut entries = Vec::new();
    let mut at = directory as usize;
    for _ in 0..count {
        if at + 46 > bytes.len() || u32_at(bytes, at) != Some(0x0201_4B50) {
            return Err(ZipError::Corrupt);
        }
        let method = u16_at(bytes, at + 10).ok_or(ZipError::Corrupt)?;
        let compressed_size = u32_at(bytes, at + 20).ok_or(ZipError::Corrupt)?;
        let name_len = u16_at(bytes, at + 28).ok_or(ZipError::Corrupt)? as usize;
        let extra_len = u16_at(bytes, at + 30).ok_or(ZipError::Corrupt)? as usize;
        let comment_len = u16_at(bytes, at + 32).ok_or(ZipError::Corrupt)? as usize;
        let local = u32_at(bytes, at + 42).ok_or(ZipError::Corrupt)? as usize;
        let name_start = at + 46;
        let name = String::from_utf8_lossy(
            bytes
                .get(name_start..name_start + name_len)
                .ok_or(ZipError::Corrupt)?,
        )
        .into_owned();

        // The local header's name and extra field may differ in length
        // from the central directory's, so they are read again.
        let local_name_len = u16_at(bytes, local + 26).ok_or(ZipError::Corrupt)? as usize;
        let local_extra_len = u16_at(bytes, local + 28).ok_or(ZipError::Corrupt)? as usize;
        let data_start = local + 30 + local_name_len + local_extra_len;
        let raw = bytes
            .get(data_start..data_start + compressed_size as usize)
            .ok_or(ZipError::Corrupt)?;
        let data = match method {
            0 => raw.to_vec(),
            8 => decompress_to_vec_with_limit(raw, MAX_ENTRY_BYTES)
                .map_err(|_| ZipError::BadEntry(name.clone()))?,
            other => return Err(ZipError::UnsupportedMethod(other, name)),
        };
        entries.push(ZipEntry { path: name, data });
        at += 46 + name_len + extra_len + comment_len;
    }
    Ok(entries)
}

/// Where a zip entry goes under `dest_dir`. `Ok(None)` for a directory
/// entry, which is created with its files. Absolute paths, drive letters
/// and `..` are refused.
pub fn safe_join_zip_path(dest_dir: &Path, zip_path: &str) -> Result<Option<PathBuf>, ZipError> {
    let normalized = zip_path.replace('\\', "/");
    if normalized.ends_with('/') {
        return Ok(None);
    }
    let drive_letter = normalized
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphabetic)
        && normalized.as_bytes().get(1) == Some(&b':');
    if normalized.starts_with('/') || drive_letter {
        return Err(ZipError::Unsafe("absolute path", zip_path.to_string()));
    }
    let parts: Vec<&str> = normalized
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty() || parts.contains(&"..") {
        return Err(ZipError::Unsafe("path traversal", zip_path.to_string()));
    }
    Ok(Some(
        parts
            .iter()
            .fold(dest_dir.to_path_buf(), |path, part| path.join(part)),
    ))
}

/// Extracts every entry into `dest_dir`, creating directories as needed,
/// and returns the files written. Every path is checked before the first
/// byte is written, so one unsafe entry rejects the whole archive.
pub fn extract_zip(bytes: &[u8], dest_dir: &Path) -> Result<Vec<PathBuf>, ZipError> {
    let entries = read_zip(bytes)?;
    let mut files = Vec::new();
    for entry in &entries {
        if let Some(path) = safe_join_zip_path(dest_dir, &entry.path)? {
            files.push((path, &entry.data));
        }
    }
    let mut written = Vec::new();
    for (path, data) in files {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| ZipError::CannotWrite(err.to_string()))?;
        }
        std::fs::write(&path, data).map_err(|err| ZipError::CannotWrite(err.to_string()))?;
        written.push(path);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, data: &[u8]) -> ZipEntry {
        ZipEntry {
            path: path.to_string(),
            data: data.to_vec(),
        }
    }

    #[test]
    fn roundtrips_text_and_binary_content_through_create_read_and_extract() {
        let files = [
            entry("skills/demo/SKILL.md", b"---\nname: demo\n---\n# Demo"),
            entry(
                "skills/demo/assets/logo.bin",
                &[0, 1, 2, 255, 254, 0, 137, 80],
            ),
            entry("skills/demo/empty.txt", b""),
        ];
        let zip = create_zip(&files).unwrap();
        let entries = read_zip(&zip).unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].path, "skills/demo/SKILL.md");
        assert_eq!(entries[0].data, files[0].data);
        assert_eq!(entries[1].data, files[1].data);
        // Empty and short files are stored; the compressible one deflated.
        assert_eq!(entries[2].data, b"");

        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        let written = extract_zip(&zip, &out).unwrap();
        assert_eq!(written.len(), 3);
        assert_eq!(
            std::fs::read(out.join("skills/demo/SKILL.md")).unwrap(),
            files[0].data
        );
        assert_eq!(
            std::fs::read(out.join("skills/demo/assets/logo.bin")).unwrap(),
            files[1].data
        );
    }

    #[test]
    fn produces_deterministic_bytes_for_identical_input() {
        let files = [entry("a.txt", b"hello")];
        assert_eq!(create_zip(&files).unwrap(), create_zip(&files).unwrap());
    }

    #[test]
    fn uses_deflate_for_compressible_content() {
        let big = "AutoClaw skill payload. ".repeat(1000);
        let zip = create_zip(&[entry("big.txt", big.as_bytes())]).unwrap();
        let entries = read_zip(&zip).unwrap();
        assert_eq!(entries[0].data, big.as_bytes());
        // The entry is stored deflated: the archive is far smaller.
        assert!(zip.len() < big.len() / 4, "{} bytes", zip.len());
        let names = zip
            .windows(4)
            .filter(|w| *w == 0x0201_4B50u32.to_le_bytes())
            .count();
        assert_eq!(names, 1);
        // Compression method 8 in the central directory.
        let at = zip
            .windows(4)
            .position(|w| w == 0x0201_4B50u32.to_le_bytes())
            .unwrap();
        assert_eq!(u16_at(&zip, at + 10), Some(8));
    }

    #[test]
    fn rejects_non_zip_input() {
        let err = read_zip(b"definitely not a zip").unwrap_err();
        assert!(err.to_string().contains("not a zip"), "{err}");
    }

    #[test]
    fn rejects_traversal_entries() {
        let err = safe_join_zip_path(Path::new("/tmp/x"), "../evil.txt").unwrap_err();
        assert!(err.to_string().contains("path traversal"), "{err}");
        let err =
            safe_join_zip_path(Path::new("/tmp/x"), "skills/demo/../../../evil.txt").unwrap_err();
        assert!(err.to_string().contains("path traversal"), "{err}");
    }

    #[test]
    fn rejects_absolute_and_drive_letter_entries() {
        let err = safe_join_zip_path(Path::new("/tmp/x"), "/etc/evil.txt").unwrap_err();
        assert!(err.to_string().contains("absolute"), "{err}");
        let err = safe_join_zip_path(Path::new("/tmp/x"), "C:\\Windows\\evil.txt").unwrap_err();
        assert!(err.to_string().contains("absolute"), "{err}");
    }

    #[test]
    fn directory_entries_are_skipped_and_one_unsafe_entry_rejects_the_archive() {
        assert_eq!(
            safe_join_zip_path(Path::new("/tmp/x"), "skills/demo/").unwrap(),
            None
        );
        let dir = tempfile::tempdir().unwrap();
        let zip = create_zip(&[
            entry("skills/demo/SKILL.md", b"ok"),
            entry("../evil.txt", b"bad"),
        ])
        .unwrap();
        let err = extract_zip(&zip, dir.path()).unwrap_err();
        assert!(err.to_string().contains("path traversal"), "{err}");
        // Nothing is written when the archive is rejected.
        assert!(!dir.path().join("skills").exists());
    }

    #[test]
    fn a_file_that_cannot_be_written_is_not_a_corrupt_archive() {
        let dir = tempfile::tempdir().unwrap();
        let zip = create_zip(&[entry("skills/demo/SKILL.md", b"ok")]).unwrap();
        // A file where the destination should be: nothing can be created in it.
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, b"").unwrap();
        let err = extract_zip(&zip, &blocker).unwrap_err();
        assert!(
            err.to_string()
                .starts_with("cannot create a file of the archive ("),
            "{err}"
        );
    }
}
