//! Where QuickDrop keeps its files, and the secret that authenticates
//! control clients.

use std::io;
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngCore;
use subtle::ConstantTimeEq;

fn env_dir(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// `QUICKDROP_HOME` moves all of QuickDrop's files into one folder and gives the
/// control pipe its own name, so a test instance never touches the real one.
fn home_override() -> Option<PathBuf> {
    env_dir("QUICKDROP_HOME")
}

/// Suffix for the control pipe name when `QUICKDROP_HOME` is set.
pub fn instance_suffix() -> Option<String> {
    let home = home_override()?;
    let name: String = home
        .file_name()?
        .to_string_lossy()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(32)
        .collect();
    (!name.is_empty()).then_some(name)
}

/// Per-user data that is not meant to be edited: `%LOCALAPPDATA%\QuickDrop`.
pub fn data_dir() -> PathBuf {
    if let Some(home) = home_override() {
        return home;
    }
    env_dir("LOCALAPPDATA")
        .map(|dir| dir.join("QuickDrop"))
        .unwrap_or_else(|| PathBuf::from(".quickdrop"))
}

/// Per-user settings: `%APPDATA%\QuickDrop`.
pub fn config_dir() -> PathBuf {
    if let Some(home) = home_override() {
        return home;
    }
    env_dir("APPDATA")
        .map(|dir| dir.join("QuickDrop"))
        .unwrap_or_else(|| PathBuf::from(".quickdrop"))
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

/// The file through which a running daemon shares its control secret with
/// clients of the same user.
pub fn secret_path() -> PathBuf {
    data_dir().join("ipc-secret")
}

/// A fresh 256-bit secret (base64url).
pub fn new_secret() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn write_secret(path: &Path, secret: &str) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, secret)
}

pub fn read_secret(path: &Path) -> io::Result<String> {
    Ok(std::fs::read_to_string(path)?.trim().to_string())
}

/// Constant-time comparison.
pub fn secrets_match(given: &str, expected: &str) -> bool {
    bool::from(given.as_bytes().ct_eq(expected.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("ipc-secret");
        let secret = new_secret();
        assert_eq!(secret.len(), 43);
        assert_ne!(secret, new_secret());
        write_secret(&path, &secret).unwrap();
        assert_eq!(read_secret(&path).unwrap(), secret);
        assert!(secrets_match(&secret, &read_secret(&path).unwrap()));
        assert!(!secrets_match("", &secret));
        assert!(!secrets_match(&secret[..42], &secret));
    }
}
