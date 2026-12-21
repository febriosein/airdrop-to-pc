//! Safe handling of files received from untrusted peers.
//!
//! Every byte that arrives over Quick Share, the iPhone bridge or AirDrop is
//! written through this crate:
//! - [`sanitize_file_name`] turns a peer-supplied name into a safe Windows name;
//! - [`IncomingFile`] writes to a temporary file, enforces the announced size and
//!   order of chunks, and only moves the file into place when it is complete;
//! - [`mark_of_the_web`] tags the finished file so Windows SmartScreen treats it as
//!   downloaded from the internet.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Longest file name (in characters) we produce. Leaves room for the folder path.
pub const MAX_NAME_CHARS: usize = 200;

const RESERVED_SUPERSCRIPT_NAMES: [&str; 6] = ["COM¹", "COM²", "COM³", "LPT¹", "LPT²", "LPT³"];

const RESERVED_NAMES: [&str; 24] = [
    "COM0", "LPT0", "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6",
    "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

const DANGEROUS_EXTENSIONS: &[&str] = &[
    "exe",
    "msi",
    "msix",
    "msixbundle",
    "appx",
    "appxbundle",
    "appinstaller",
    "bat",
    "cmd",
    "com",
    "scr",
    "pif",
    "cpl",
    "dll",
    "sys",
    "ps1",
    "psm1",
    "psd1",
    "vbs",
    "vbe",
    "js",
    "jse",
    "wsf",
    "wsh",
    "ws",
    "hta",
    "lnk",
    "url",
    "reg",
    "jar",
    "chm",
    "msc",
    "inf",
    "scf",
    "iso",
    "img",
    "vhd",
    "vhdx",
    "application",
    "gadget",
    "library-ms",
    "search-ms",
    "settingcontent-ms",
];

/// Characters that are invisible but reorder or hide text, e.g. U+202E makes
/// `photo\u{202E}gpj.exe` look like `photoexe.jpg`.
fn is_invisible_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2069}'
            | '\u{061C}'
            | '\u{FEFF}'
    )
}

fn is_forbidden_char(c: char) -> bool {
    c.is_control()
        || is_invisible_format_char(c)
        || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
}

/// Turns a file name supplied by a remote device into a name that is safe to
/// create inside the download folder.
///
/// Only the last path component is kept, so `..\..\Windows\evil.dll` becomes
/// `evil.dll`. The result is never empty, never a reserved device name and never
/// longer than [`MAX_NAME_CHARS`].
pub fn sanitize_file_name(raw: &str) -> String {
    let last = raw.rsplit(['/', '\\']).next().unwrap_or_default();
    let cleaned: String = last.chars().filter(|c| !is_forbidden_char(*c)).collect();
    let name = fit_length(cleaned.trim_start_matches(' '));

    // The reserved-name check must run on the final shape: cutting to length
    // and trimming can turn a harmless name into a reserved one, e.g.
    // "CON" + 197 spaces + "zzz" is cut to "CON" + spaces and trimmed to
    // "CON". The `_` prefix cannot be removed by fitting again, and a stem
    // starting with `_` is never reserved, so one more pass is enough.
    if is_reserved_name(stem_of(&name)) {
        fit_length(&format!("_{name}"))
    } else {
        name
    }
}

/// Cuts `name` to [`MAX_NAME_CHARS`] and strips trailing dots and spaces,
/// before and after cutting: Windows silently drops them, so the saved name
/// would otherwise differ from the one that was checked. Never empty.
fn fit_length(name: &str) -> String {
    let trimmed = name.trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        return "file".to_string();
    }
    let truncated = truncate_preserving_extension(trimmed, MAX_NAME_CHARS);
    match truncated.trim_end_matches(['.', ' ']) {
        "" => "file".to_string(),
        fitted => fitted.to_string(),
    }
}

/// The part Windows compares against device names: up to the first dot,
/// without trailing spaces (`CON .txt` is the device `CON`).
fn stem_of(name: &str) -> &str {
    name.split('.').next().unwrap_or_default().trim_end()
}

/// Device names Windows reserves, with or without an extension.
fn is_reserved_name(stem: &str) -> bool {
    RESERVED_NAMES.iter().any(|r| r.eq_ignore_ascii_case(stem))
        || RESERVED_SUPERSCRIPT_NAMES.iter().any(|r| {
            let (prefix, digit) = r.split_at(3);
            stem.len() == r.len()
                && stem.is_char_boundary(3)
                && stem[..3].eq_ignore_ascii_case(prefix)
                && &stem[3..] == digit
        })
}

fn split_extension(name: &str) -> (&str, Option<&str>) {
    match name.rfind('.') {
        Some(0) | None => (name, None),
        Some(i) => (&name[..i], Some(&name[i + 1..])),
    }
}

fn truncate_preserving_extension(name: &str, max_chars: usize) -> String {
    if name.chars().count() <= max_chars {
        return name.to_string();
    }
    let (stem, ext) = split_extension(name);
    match ext {
        Some(ext) if ext.chars().count() <= 16 => {
            let keep = max_chars - ext.chars().count() - 1;
            let stem: String = stem.chars().take(keep).collect();
            format!("{stem}.{ext}")
        }
        _ => name.chars().take(max_chars).collect(),
    }
}

/// True when opening the file could run code. The UI should warn before the
/// user opens such a file.
pub fn is_potentially_dangerous(file_name: &str) -> bool {
    match split_extension(file_name).1 {
        Some(ext) => DANGEROUS_EXTENSIONS
            .iter()
            .any(|d| d.eq_ignore_ascii_case(ext)),
        None => false,
    }
}

/// Returns `dir/name`, or `dir/name (1).ext`, `dir/name (2).ext`, ... if the
/// name is taken.
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let (stem, ext) = split_extension(name);
    for n in 1..10_000u32 {
        let numbered = match ext {
            Some(ext) => format!("{stem} ({n}).{ext}"),
            None => format!("{stem} ({n})"),
        };
        let candidate = dir.join(numbered);
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!(
        "{stem} ({:016x}){}",
        rand::random::<u64>(),
        ext.map(|e| format!(".{e}")).unwrap_or_default()
    ))
}

/// Tags a file as downloaded from the internet (zone 3), so Windows SmartScreen
/// and Office Protected View apply to it. Fails on file systems without
/// alternate data streams (FAT32/exFAT); callers should log and continue.
#[cfg(windows)]
pub fn mark_of_the_web(path: &Path) -> io::Result<()> {
    let mut stream = path.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    fs::write(PathBuf::from(stream), b"[ZoneTransfer]\r\nZoneId=3\r\n")
}

/// No-op outside Windows.
#[cfg(not(windows))]
pub fn mark_of_the_web(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Why writing an incoming file failed.
#[derive(Debug)]
pub enum SinkError {
    /// A chunk did not start where the previous one ended.
    OutOfOrder {
        expected: u64,
        got: u64,
    },
    /// More bytes arrived than the sender announced.
    TooLarge {
        announced: u64,
    },
    /// The transfer ended before all announced bytes arrived.
    Incomplete {
        announced: u64,
        received: u64,
    },
    Io(io::Error),
}

impl fmt::Display for SinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutOfOrder { expected, got } => {
                write!(
                    f,
                    "chunk out of order: expected offset {expected}, got {got}"
                )
            }
            Self::TooLarge { announced } => {
                write!(f, "peer sent more than the announced {announced} bytes")
            }
            Self::Incomplete {
                announced,
                received,
            } => {
                write!(f, "file incomplete: {received} of {announced} bytes")
            }
            Self::Io(e) => write!(f, "I/O error: {e}"),
        }
    }
}

impl std::error::Error for SinkError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for SinkError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// A finished file in the download folder.
#[derive(Debug)]
pub struct FinishedFile {
    pub path: PathBuf,
    /// Error from writing Mark-of-the-Web, if any. The file is still usable.
    pub motw_error: Option<io::Error>,
}

/// A file being received. Bytes go to a temporary `.qdpart` file that is
/// deleted unless [`IncomingFile::finish`] succeeds.
#[derive(Debug)]
pub struct IncomingFile {
    dir: PathBuf,
    name: String,
    tmp_path: PathBuf,
    file: Option<File>,
    written: u64,
    /// Exact size (when `exact`) or upper limit.
    announced: u64,
    exact: bool,
}

impl IncomingFile {
    /// Creates the temporary file for a transfer of exactly `announced` bytes.
    pub fn create(dir: &Path, raw_name: &str, announced: u64) -> io::Result<Self> {
        Self::open(dir, raw_name, announced, true)
    }

    /// Creates the temporary file for a transfer whose size is not known in
    /// advance (e.g. a multipart upload). Writing more than `max_bytes` fails.
    pub fn create_with_limit(dir: &Path, raw_name: &str, max_bytes: u64) -> io::Result<Self> {
        Self::open(dir, raw_name, max_bytes, false)
    }

    fn open(dir: &Path, raw_name: &str, announced: u64, exact: bool) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let name = sanitize_file_name(raw_name);
        let tmp_path = dir.join(format!(".{:016x}.qdpart", rand::random::<u64>()));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        Ok(Self {
            dir: dir.to_path_buf(),
            name,
            tmp_path,
            file: Some(file),
            written: 0,
            announced,
            exact,
        })
    }

    /// The sanitized name the file will get.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn written(&self) -> u64 {
        self.written
    }

    pub fn announced(&self) -> u64 {
        self.announced
    }

    /// Appends a chunk. `offset` must equal the number of bytes written so far.
    pub fn write_chunk(&mut self, offset: u64, data: &[u8]) -> Result<(), SinkError> {
        if offset != self.written {
            return Err(SinkError::OutOfOrder {
                expected: self.written,
                got: offset,
            });
        }
        let new_len = self
            .written
            .checked_add(data.len() as u64)
            .ok_or(SinkError::TooLarge {
                announced: self.announced,
            })?;
        if new_len > self.announced {
            return Err(SinkError::TooLarge {
                announced: self.announced,
            });
        }
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("file already closed"))?;
        file.write_all(data)?;
        self.written = new_len;
        Ok(())
    }

    /// Checks that every announced byte arrived (for exact-size files), moves
    /// the file into the download folder under a free name and applies
    /// Mark-of-the-Web.
    pub fn finish(mut self) -> Result<FinishedFile, SinkError> {
        if self.exact && self.written != self.announced {
            return Err(SinkError::Incomplete {
                announced: self.announced,
                received: self.written,
            });
        }
        if let Some(file) = self.file.take() {
            file.sync_all()?;
        }
        let final_path = unique_path(&self.dir, &self.name);
        fs::rename(&self.tmp_path, &final_path)?;
        let motw_error = mark_of_the_web(&final_path).err();
        Ok(FinishedFile {
            path: final_path,
            motw_error,
        })
    }
}

impl Drop for IncomingFile {
    fn drop(&mut self) {
        if self.tmp_path.exists() {
            self.file.take();
            let _ = fs::remove_file(&self.tmp_path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_last_component() {
        assert_eq!(sanitize_file_name(r"..\..\Windows\evil.dll"), "evil.dll");
        assert_eq!(sanitize_file_name("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_file_name("C:evil.txt"), "Cevil.txt");
    }

    #[test]
    fn strips_forbidden_and_invisible_chars() {
        assert_eq!(sanitize_file_name("a<b>c:d\"e|f?g*h.txt"), "abcdefgh.txt");
        assert_eq!(sanitize_file_name("photo\u{202E}gpj.exe"), "photogpj.exe");
        assert_eq!(sanitize_file_name("tab\there.txt"), "tabhere.txt");
    }

    #[test]
    fn handles_reserved_and_empty_names() {
        assert_eq!(sanitize_file_name("CON"), "_CON");
        assert_eq!(sanitize_file_name("nul.txt"), "_nul.txt");
        assert_eq!(sanitize_file_name("com1.tar.gz"), "_com1.tar.gz");
        assert_eq!(sanitize_file_name(""), "file");
        assert_eq!(sanitize_file_name(".."), "file");
        assert_eq!(sanitize_file_name("name. . ."), "name");
        assert_eq!(sanitize_file_name(".gitignore"), ".gitignore");
    }

    #[test]
    fn truncates_long_names_keeping_extension() {
        let long = format!("{}.jpeg", "a".repeat(500));
        let out = sanitize_file_name(&long);
        assert_eq!(out.chars().count(), MAX_NAME_CHARS);
        assert!(out.ends_with(".jpeg"));
    }

    // Found by the daily cargo-fuzz run (20 Dec 2026): truncation followed by
    // trimming used to turn these into the bare device name.
    #[test]
    fn truncation_cannot_produce_reserved_name() {
        for device in ["CON", "nul", "COM1", "LPT9", "COM¹", "aux"] {
            let raw = format!("{device}{}zzz", " ".repeat(MAX_NAME_CHARS));
            assert_eq!(sanitize_file_name(&raw), format!("_{device}"), "{raw:?}");

            // Same with an extension longer than 16 characters, which is cut
            // instead of kept.
            let raw = format!("{device}{}.{}", " ".repeat(MAX_NAME_CHARS), "e".repeat(20));
            assert_eq!(sanitize_file_name(&raw), format!("_{device}"), "{raw:?}");
        }
        // A reserved stem with a long extension stays within the limit.
        let raw = format!("CON.{}", "x".repeat(MAX_NAME_CHARS));
        let out = sanitize_file_name(&raw);
        assert!(out.starts_with("_CON."), "{out:?}");
        assert_eq!(out.chars().count(), MAX_NAME_CHARS);
    }

    #[test]
    fn sanitizing_is_idempotent() {
        let samples = [
            format!("CON{}zzz", " ".repeat(300)),
            format!("CON.{}", "x".repeat(300)),
            format!("{}.{}", ".".repeat(250), "y".repeat(20)),
            format!("{} tail", "a".repeat(199)),
            "  .gitignore. ".to_string(),
        ];
        for raw in samples {
            let once = sanitize_file_name(&raw);
            assert_eq!(sanitize_file_name(&once), once, "{raw:?}");
        }
    }

    #[test]
    fn flags_dangerous_extensions() {
        assert!(is_potentially_dangerous("setup.EXE"));
        assert!(is_potentially_dangerous("link.lnk"));
        assert!(!is_potentially_dangerous("photo.jpg"));
        assert!(!is_potentially_dangerous("README"));
    }

    #[test]
    fn unique_path_appends_counter() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), b"x").unwrap();
        fs::write(dir.path().join("a (1).txt"), b"x").unwrap();
        assert_eq!(
            unique_path(dir.path(), "a.txt"),
            dir.path().join("a (2).txt")
        );
        assert_eq!(unique_path(dir.path(), "b"), dir.path().join("b"));
    }

    #[test]
    fn incoming_file_happy_path() {
        let dir = tempfile::tempdir().unwrap();
        let mut f = IncomingFile::create(dir.path(), "hello.txt", 11).unwrap();
        f.write_chunk(0, b"hello ").unwrap();
        f.write_chunk(6, b"world").unwrap();
        let done = f.finish().unwrap();
        assert_eq!(done.path, dir.path().join("hello.txt"));
        assert_eq!(fs::read(&done.path).unwrap(), b"hello world");
        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".qdpart"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn incoming_file_with_limit_accepts_any_size_up_to_limit() {
        let dir = tempfile::tempdir().unwrap();
        let mut f = IncomingFile::create_with_limit(dir.path(), "notes.txt", 10).unwrap();
        f.write_chunk(0, b"abc").unwrap();
        assert!(matches!(
            f.write_chunk(3, b"12345678"),
            Err(SinkError::TooLarge { announced: 10 })
        ));
        let done = f.finish().unwrap();
        assert_eq!(fs::read(done.path).unwrap(), b"abc");
    }

    #[test]
    fn incoming_file_rejects_bad_chunks_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let mut f = IncomingFile::create(dir.path(), "x.bin", 4).unwrap();
        assert!(matches!(
            f.write_chunk(2, b"ab"),
            Err(SinkError::OutOfOrder {
                expected: 0,
                got: 2
            })
        ));
        assert!(matches!(
            f.write_chunk(0, b"abcde"),
            Err(SinkError::TooLarge { announced: 4 })
        ));
        f.write_chunk(0, b"ab").unwrap();
        assert!(matches!(
            f.finish(),
            Err(SinkError::Incomplete {
                announced: 4,
                received: 2
            })
        ));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
