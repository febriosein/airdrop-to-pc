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
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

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
    /// The volume does not have room for the file.
    NoSpace {
        needed: u64,
        available: u64,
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
            Self::NoSpace { needed, available } => {
                write!(
                    f,
                    "not enough disk space: {needed} bytes needed, {available} available"
                )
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

/// Bytes the current user can still write on the volume that holds `dir`.
/// `dir` need not exist yet; the nearest existing parent is asked.
pub fn available_space(dir: &Path) -> io::Result<u64> {
    let mut probe = dir;
    loop {
        if probe.exists() {
            return fs4::available_space(probe);
        }
        match probe.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => probe = parent,
            _ => return fs4::available_space(Path::new(".")),
        }
    }
}

/// Fails with [`SinkError::NoSpace`] unless `needed` bytes fit on the volume
/// that holds `dir` while leaving `keep_free` bytes unused.
///
/// This is an early, friendly check: it lets a transfer be refused before a
/// byte is sent. If the free space cannot be read (some network shares), the
/// check passes and a full disk shows up as a write error instead.
pub fn ensure_space(dir: &Path, needed: u64, keep_free: u64) -> Result<(), SinkError> {
    let Ok(available) = available_space(dir) else {
        return Ok(());
    };
    if needed.saturating_add(keep_free) > available {
        return Err(SinkError::NoSpace { needed, available });
    }
    Ok(())
}

/// How a finished transfer is put into the download folder.
#[derive(Debug, Clone, Copy, Default)]
pub struct FinishOptions {
    /// Modification time to give the file (e.g. when a photo was taken).
    /// Best effort: a file system that refuses it still gets the file.
    pub modified: Option<SystemTime>,
    /// If the folder already holds a file with the same name (or one of its
    /// numbered copies) and exactly the same bytes, keep that one and throw
    /// the new copy away instead of saving `name (1)`.
    pub skip_duplicate: bool,
}

/// Numbered copies (`name (1)`, `name (2)`, ...) looked at when searching for
/// a duplicate.
const MAX_DUPLICATE_CANDIDATES: u32 = 100;

/// Serializes the "pick a free name, then move the file there" step, so two
/// transfers that finish together cannot pick the same name.
static PLACEMENT: Mutex<()> = Mutex::new(());

/// Moves the complete temporary file `tmp` into `dir` under a safe, free name
/// derived from `raw_name`, and applies Mark-of-the-Web. `tmp` must be on the
/// same volume as `dir`. With `skip_duplicate`, an identical existing file
/// wins and `tmp` is deleted.
pub fn place_file(
    tmp: &Path,
    dir: &Path,
    raw_name: &str,
    options: FinishOptions,
) -> io::Result<FinishedFile> {
    let name = sanitize_file_name(raw_name);
    fs::create_dir_all(dir)?;
    if options.skip_duplicate {
        if let Some(existing) = find_duplicate(dir, &name, tmp) {
            fs::remove_file(tmp)?;
            return Ok(FinishedFile {
                path: existing,
                motw_error: None,
                duplicate: true,
            });
        }
    }
    let final_path = {
        let _guard = PLACEMENT.lock().unwrap_or_else(|e| e.into_inner());
        let final_path = unique_path(dir, &name);
        fs::rename(tmp, &final_path)?;
        final_path
    };
    let motw_error = mark_of_the_web(&final_path).err();
    // After Mark-of-the-Web: writing that stream touches the file's time.
    if let Some(modified) = options.modified {
        let _ = OpenOptions::new()
            .write(true)
            .open(&final_path)
            .and_then(|file| file.set_modified(modified));
    }
    Ok(FinishedFile {
        path: final_path,
        motw_error,
        duplicate: false,
    })
}

/// The file in `dir` named `name`, or one of its numbered copies, whose
/// content equals the file at `new`. Unreadable candidates are skipped.
fn find_duplicate(dir: &Path, name: &str, new: &Path) -> Option<PathBuf> {
    let size = fs::metadata(new).ok()?.len();
    let (stem, ext) = split_extension(name);
    for n in 0..=MAX_DUPLICATE_CANDIDATES {
        let candidate = match (n, ext) {
            (0, _) => dir.join(name),
            (n, Some(ext)) => dir.join(format!("{stem} ({n}).{ext}")),
            (n, None) => dir.join(format!("{stem} ({n})")),
        };
        let Ok(meta) = fs::metadata(&candidate) else {
            // Copies are numbered without gaps; the first free name ends them.
            return None;
        };
        if meta.is_file() && meta.len() == size && files_equal(&candidate, new).unwrap_or(false) {
            return Some(candidate);
        }
    }
    None
}

fn files_equal(a: &Path, b: &Path) -> io::Result<bool> {
    const BLOCK: usize = 256 * 1024;
    let mut file_a = File::open(a)?;
    let mut file_b = File::open(b)?;
    let mut block_a = vec![0u8; BLOCK];
    let mut block_b = vec![0u8; BLOCK];
    loop {
        let len_a = read_block(&mut file_a, &mut block_a)?;
        let len_b = read_block(&mut file_b, &mut block_b)?;
        if block_a[..len_a] != block_b[..len_b] {
            return Ok(false);
        }
        if len_a == 0 {
            return Ok(true);
        }
    }
}

/// Reads until `buffer` is full or the file ends.
fn read_block(file: &mut File, buffer: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        match file.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

/// A finished file in the download folder.
#[derive(Debug)]
pub struct FinishedFile {
    pub path: PathBuf,
    /// Error from writing Mark-of-the-Web, if any. The file is still usable.
    pub motw_error: Option<io::Error>,
    /// The folder already held this exact file, so no new copy was made;
    /// `path` is the existing file.
    pub duplicate: bool,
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
    pub fn finish(self) -> Result<FinishedFile, SinkError> {
        self.finish_with(FinishOptions::default())
    }

    /// Like [`IncomingFile::finish`], with a modification time and/or
    /// duplicate detection (see [`FinishOptions`]).
    pub fn finish_with(mut self, options: FinishOptions) -> Result<FinishedFile, SinkError> {
        if self.exact && self.written != self.announced {
            return Err(SinkError::Incomplete {
                announced: self.announced,
                received: self.written,
            });
        }
        if let Some(file) = self.file.take() {
            file.sync_all()?;
        }
        Ok(place_file(&self.tmp_path, &self.dir, &self.name, options)?)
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

    #[test]
    fn duplicates_are_detected_only_when_asked_and_identical() {
        let dir = tempfile::tempdir().unwrap();
        let send = |content: &[u8], skip_duplicate: bool| {
            let mut file =
                IncomingFile::create(dir.path(), "foto.jpg", content.len() as u64).unwrap();
            file.write_chunk(0, content).unwrap();
            file.finish_with(FinishOptions {
                skip_duplicate,
                ..FinishOptions::default()
            })
            .unwrap()
        };
        let name = |finished: &FinishedFile| {
            finished
                .path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        };

        let first = send(b"satu", true);
        assert_eq!(
            (name(&first).as_str(), first.duplicate),
            ("foto.jpg", false)
        );
        // Same name and bytes: the existing file is kept.
        let again = send(b"satu", true);
        assert_eq!((name(&again).as_str(), again.duplicate), ("foto.jpg", true));
        // Same name and size, different bytes: a numbered copy.
        let other = send(b"dua!", true);
        assert_eq!(
            (name(&other).as_str(), other.duplicate),
            ("foto (1).jpg", false)
        );
        // A duplicate of the numbered copy is found too.
        let other_again = send(b"dua!", true);
        assert_eq!(
            (name(&other_again).as_str(), other_again.duplicate),
            ("foto (1).jpg", true)
        );
        // Without the option, every transfer gets its own file.
        let plain = send(b"satu", false);
        assert_eq!(
            (name(&plain).as_str(), plain.duplicate),
            ("foto (2).jpg", false)
        );

        let mut names: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["foto (1).jpg", "foto (2).jpg", "foto.jpg"]);
    }

    #[test]
    fn finished_files_get_the_requested_modification_time() {
        let dir = tempfile::tempdir().unwrap();
        let taken = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let mut file = IncomingFile::create(dir.path(), "IMG_0001.HEIC", 3).unwrap();
        file.write_chunk(0, b"abc").unwrap();
        let finished = file
            .finish_with(FinishOptions {
                modified: Some(taken),
                ..FinishOptions::default()
            })
            .unwrap();
        let modified = fs::metadata(&finished.path).unwrap().modified().unwrap();
        let drift = modified
            .duration_since(taken)
            .or_else(|_| taken.duration_since(modified))
            .unwrap();
        // FAT keeps two-second steps; NTFS and ext4 are exact.
        assert!(drift.as_secs() <= 2, "modified time is off by {drift:?}");
    }

    #[test]
    fn placing_files_concurrently_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let threads: Vec<_> = (0..16u8)
            .map(|i| {
                let dir = dir.path().to_path_buf();
                std::thread::spawn(move || {
                    let mut file = IncomingFile::create(&dir, "sama.bin", 1).unwrap();
                    file.write_chunk(0, &[i]).unwrap();
                    file.finish().unwrap().path
                })
            })
            .collect();
        let mut paths: Vec<PathBuf> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        paths.sort();
        paths.dedup();
        assert_eq!(paths.len(), 16, "two transfers got the same path");
        let mut contents: Vec<u8> = paths.iter().map(|p| fs::read(p).unwrap()[0]).collect();
        contents.sort();
        assert_eq!(contents, (0..16u8).collect::<Vec<_>>());
    }

    #[test]
    fn space_check_refuses_what_cannot_fit() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("belum").join("ada");
        let available = available_space(&missing).unwrap();
        assert!(available > 0);
        assert!(ensure_space(&missing, 1, 0).is_ok());
        assert!(matches!(
            ensure_space(&missing, u64::MAX, 0),
            Err(SinkError::NoSpace {
                needed: u64::MAX,
                ..
            })
        ));
        // The reserve counts against the request, without overflowing.
        assert!(matches!(
            ensure_space(&missing, 1, u64::MAX),
            Err(SinkError::NoSpace { needed: 1, .. })
        ));
    }
}
