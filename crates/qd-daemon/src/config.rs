//! Daemon settings (`%APPDATA%\QuickDrop\config.toml`) and the bridge token.

use std::io;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};

use qd_ipc::VisibilityMode;
use serde::{Deserialize, Serialize};

const HEADER: &str = "# Pengaturan QuickDrop. Perubahan berlaku setelah daemon dijalankan ulang.\n\
                      # visibility: \"off\", \"ten-minutes\", atau \"always\" (Quick Share saat daemon mulai).\n\
                      # keep_free_mb: ruang disk (MB) yang tidak boleh dipakai kiriman masuk.\n\n";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DaemonConfig {
    /// Name shown on phones.
    pub device_name: String,
    /// Where received files are saved.
    pub download_dir: PathBuf,
    /// Run the Quick Share receiver (Android).
    pub quick_share: bool,
    /// Quick Share visibility when the daemon starts.
    pub visibility: VisibilityMode,
    /// TCP port of the iPhone bridge. Fixed, so Shortcuts keep working.
    pub iphone_port: u16,
    /// Ask before accepting each upload from a paired iPhone.
    pub confirm_uploads: bool,
    /// Free space (MB) to leave alone on the download folder's drive.
    /// Transfers that would cut into it are refused.
    pub keep_free_mb: u64,
    /// Advertise over mDNS. Tests turn it off.
    #[serde(skip)]
    pub mdns: bool,
    /// Address to listen on. Tests use loopback.
    #[serde(skip)]
    pub bind: IpAddr,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        let device_name = std::env::var("COMPUTERNAME")
            .ok()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| "PC QuickDrop".to_string());
        let download_dir = std::env::var_os("USERPROFILE")
            .map(|home| PathBuf::from(home).join("Downloads").join("QuickDrop"))
            .unwrap_or_else(|| PathBuf::from("QuickDrop"));
        Self {
            device_name,
            download_dir,
            quick_share: true,
            visibility: VisibilityMode::Off,
            iphone_port: qd_iosbridge::DEFAULT_PORT,
            confirm_uploads: false,
            keep_free_mb: 1024,
            mdns: true,
            bind: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        }
    }
}

impl DaemonConfig {
    /// Reads the settings file. If it does not exist, writes one with the
    /// defaults so there is something to edit.
    pub fn load_or_create(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                toml::from_str(&text).map_err(|e| format!("{} tidak valid: {e}", path.display()))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let config = Self::default();
                // Not fatal: the daemon still runs with defaults.
                if let Err(e) = config.save(path) {
                    tracing::warn!("gagal menulis {}: {e}", path.display());
                }
                Ok(config)
            }
            Err(e) => Err(format!("gagal membaca {}: {e}", path.display())),
        }
    }

    /// [`DaemonConfig::keep_free_mb`] in bytes.
    pub fn keep_free_bytes(&self) -> u64 {
        self.keep_free_mb.saturating_mul(1024 * 1024)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        let body = toml::to_string_pretty(self).map_err(io::Error::other)?;
        std::fs::write(path, format!("{HEADER}{body}"))
    }
}

/// Tokens are base64url, at least 128 bits.
pub fn is_valid_token(token: &str) -> bool {
    token.len() >= 22
        && token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Where the iPhone bridge token is kept between runs.
pub fn bridge_token_path() -> PathBuf {
    qd_ipc::paths::data_dir().join("bridge-token")
}

/// Loads the saved bridge token, or creates and saves a new one. With
/// `rotate`, a new token replaces the old one (paired phones must re-pair).
pub fn load_or_create_bridge_token(path: &Path, rotate: bool) -> io::Result<String> {
    if !rotate {
        if let Ok(saved) = std::fs::read_to_string(path) {
            let saved = saved.trim();
            if is_valid_token(saved) {
                return Ok(saved.to_string());
            }
        }
    }
    let token = qd_iosbridge::generate_token();
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, &token)?;
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_is_created_with_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("config.toml");
        let config = DaemonConfig::load_or_create(&path).unwrap();
        assert_eq!(config, DaemonConfig::default());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# Pengaturan QuickDrop"));
        assert!(text.contains("visibility = \"off\""));
        // What was written loads back to the same settings.
        assert_eq!(DaemonConfig::load_or_create(&path).unwrap(), config);
    }

    #[test]
    fn partial_files_keep_defaults_and_bad_files_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "device_name = \"Laptop Kantor\"\nvisibility = \"ten-minutes\"\nlain = 1\n",
        )
        .unwrap();
        let config = DaemonConfig::load_or_create(&path).unwrap();
        assert_eq!(config.device_name, "Laptop Kantor");
        assert_eq!(config.visibility, VisibilityMode::TenMinutes);
        assert_eq!(config.iphone_port, qd_iosbridge::DEFAULT_PORT);
        assert!(config.mdns);

        std::fs::write(&path, "visibility = \"kadang-kadang\"\n").unwrap();
        let error = DaemonConfig::load_or_create(&path).unwrap_err();
        assert!(error.contains("tidak valid"), "{error}");
    }

    #[test]
    fn bridge_token_is_kept_until_rotated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bridge-token");
        let first = load_or_create_bridge_token(&path, false).unwrap();
        assert!(is_valid_token(&first));
        assert_eq!(load_or_create_bridge_token(&path, false).unwrap(), first);
        assert_ne!(load_or_create_bridge_token(&path, true).unwrap(), first);

        // A damaged file is replaced instead of being used.
        std::fs::write(&path, "pendek").unwrap();
        assert!(is_valid_token(
            &load_or_create_bridge_token(&path, false).unwrap()
        ));
        assert!(!is_valid_token("ada spasi di dalam token ini"));
    }
}
