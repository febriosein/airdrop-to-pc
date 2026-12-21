//! Paired devices and the one-time codes that pair them.
//!
//! Pairing: the PC shows a QR code holding a one-time code. The phone
//! exchanges the code for its own token (`POST /api/v2/pair`). From then on
//! the phone is one entry in this store, and removing that entry revokes
//! exactly that phone.
//!
//! Only the SHA-256 of each token is kept, in memory and on disk, so the
//! file does not let anyone act as a paired phone. Tokens are 256 random
//! bits, which makes a plain hash sufficient.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// Most devices that can be paired at once.
pub const MAX_DEVICES: usize = 50;
/// Longest device name kept, in characters.
const MAX_NAME_CHARS: usize = 40;
/// "Last seen" is written to disk at most this often per device.
const LAST_SEEN_GRANULARITY: u64 = 10 * 60;
const FILE_VERSION: u32 = 1;

/// A paired device, as shown to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub id: u64,
    pub name: String,
    pub created_unix: u64,
    pub last_seen_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredDevice {
    id: u64,
    name: String,
    token_sha256: String,
    created_unix: u64,
    last_seen_unix: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct StoredFile {
    version: u32,
    next_id: u64,
    devices: Vec<StoredDevice>,
}

impl From<&StoredDevice> for DeviceInfo {
    fn from(device: &StoredDevice) -> Self {
        Self {
            id: device.id,
            name: device.name.clone(),
            created_unix: device.created_unix,
            last_seen_unix: device.last_seen_unix,
        }
    }
}

/// Why a pairing code was not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedeemError {
    /// No code is active, the code is wrong, or it has expired. Deliberately
    /// one case: the caller must not learn which.
    Invalid,
    /// [`MAX_DEVICES`] are already paired.
    Full,
}

struct PairingCode {
    code: String,
    expires: Instant,
}

struct Inner {
    next_id: u64,
    /// Token hash → device.
    devices: HashMap<String, StoredDevice>,
    pairing: Option<PairingCode>,
    /// In-memory "last seen" is newer than the file.
    dirty: bool,
}

pub(crate) struct DeviceStore {
    path: PathBuf,
    inner: Mutex<Inner>,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn random_base64(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    rand::rngs::OsRng.fill_bytes(&mut buffer);
    URL_SAFE_NO_PAD.encode(buffer)
}

fn token_hash(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn clean_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        "Perangkat".to_string()
    } else {
        cleaned.to_string()
    }
}

impl DeviceStore {
    /// Loads the store. A missing file is an empty store. A file that cannot
    /// be read is an error: silently starting empty would un-pair every
    /// phone and hide the cause.
    pub fn load(path: &Path) -> io::Result<Self> {
        let stored: StoredFile = match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{} rusak: {e}", path.display()),
                )
            })?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => StoredFile::default(),
            Err(e) => return Err(e),
        };
        let next_id = stored
            .devices
            .iter()
            .map(|device| device.id + 1)
            .max()
            .unwrap_or(1)
            .max(stored.next_id)
            .max(1);
        Ok(Self {
            path: path.to_path_buf(),
            inner: Mutex::new(Inner {
                next_id,
                devices: stored
                    .devices
                    .into_iter()
                    .map(|device| (device.token_sha256.clone(), device))
                    .collect(),
                pairing: None,
                dirty: false,
            }),
        })
    }

    /// Writes the store through a temporary file, so a crash cannot leave a
    /// half-written one.
    fn save(&self, inner: &mut Inner) -> io::Result<()> {
        let mut devices: Vec<StoredDevice> = inner.devices.values().cloned().collect();
        devices.sort_by_key(|device| device.id);
        let stored = StoredFile {
            version: FILE_VERSION,
            next_id: inner.next_id,
            devices,
        };
        if let Some(dir) = self.path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        let temporary = self.path.with_extension("json.tmp");
        std::fs::write(
            &temporary,
            serde_json::to_vec_pretty(&stored).map_err(io::Error::other)?,
        )?;
        std::fs::rename(&temporary, &self.path)?;
        inner.dirty = false;
        Ok(())
    }

    /// Writes pending "last seen" updates, if any.
    pub fn flush(&self) -> io::Result<()> {
        let mut inner = self.inner.lock().expect("device lock");
        if inner.dirty {
            self.save(&mut inner)?;
        }
        Ok(())
    }

    /// Paired devices, oldest first.
    pub fn list(&self) -> Vec<DeviceInfo> {
        let inner = self.inner.lock().expect("device lock");
        let mut devices: Vec<DeviceInfo> = inner.devices.values().map(DeviceInfo::from).collect();
        devices.sort_by_key(|device| device.id);
        devices
    }

    /// Starts accepting a new one-time code for `ttl`, replacing any earlier
    /// code. Returns the code (128 random bits).
    pub fn start_pairing(&self, ttl: Duration) -> String {
        let code = random_base64(16);
        self.inner.lock().expect("device lock").pairing = Some(PairingCode {
            code: code.clone(),
            expires: Instant::now() + ttl,
        });
        code
    }

    /// Stops accepting the current code. Returns whether one was active.
    pub fn cancel_pairing(&self) -> bool {
        let mut inner = self.inner.lock().expect("device lock");
        inner
            .pairing
            .take()
            .is_some_and(|pairing| pairing.expires > Instant::now())
    }

    /// Time left on the current code.
    pub fn pairing_time_left(&self) -> Option<Duration> {
        let inner = self.inner.lock().expect("device lock");
        let pairing = inner.pairing.as_ref()?;
        let left = pairing.expires.saturating_duration_since(Instant::now());
        (!left.is_zero()).then_some(left)
    }

    /// Exchanges the current code for a new device and its token. The code
    /// is used up by a successful exchange; a wrong guess leaves it active.
    pub fn redeem(&self, code: &str, name: &str) -> Result<(DeviceInfo, String), RedeemError> {
        let mut inner = self.inner.lock().expect("device lock");
        let valid = inner.pairing.as_ref().is_some_and(|pairing| {
            pairing.expires > Instant::now()
                && bool::from(pairing.code.as_bytes().ct_eq(code.as_bytes()))
        });
        if !valid {
            return Err(RedeemError::Invalid);
        }
        if inner.devices.len() >= MAX_DEVICES {
            return Err(RedeemError::Full);
        }
        inner.pairing = None;

        let token = random_base64(32);
        let now = now_unix();
        let device = StoredDevice {
            id: inner.next_id,
            name: clean_name(name),
            token_sha256: token_hash(&token),
            created_unix: now,
            last_seen_unix: now,
        };
        inner.next_id += 1;
        let info = DeviceInfo::from(&device);
        inner.devices.insert(device.token_sha256.clone(), device);
        if let Err(e) = self.save(&mut inner) {
            // The device works until the next restart; say so in the log.
            tracing::warn!("gagal menyimpan daftar perangkat: {e}");
        }
        Ok((info, token))
    }

    /// The device this token belongs to. Updates its "last seen" time.
    pub fn authenticate(&self, token: &str) -> Option<DeviceInfo> {
        if token.is_empty() {
            return None;
        }
        let hash = token_hash(token);
        let mut inner = self.inner.lock().expect("device lock");
        let now = now_unix();
        let device = inner.devices.get_mut(&hash)?;
        let stale = now.saturating_sub(device.last_seen_unix) >= LAST_SEEN_GRANULARITY;
        if stale {
            device.last_seen_unix = now;
        }
        let info = DeviceInfo::from(&*device);
        if stale {
            inner.dirty = true;
        }
        Some(info)
    }

    /// Removes a device; its token stops working at once.
    pub fn revoke(&self, id: u64) -> io::Result<Option<DeviceInfo>> {
        let mut inner = self.inner.lock().expect("device lock");
        let hash = inner
            .devices
            .iter()
            .find(|(_, device)| device.id == id)
            .map(|(hash, _)| hash.clone());
        let Some(hash) = hash else {
            return Ok(None);
        };
        let removed = inner
            .devices
            .remove(&hash)
            .map(|device| DeviceInfo::from(&device));
        self.save(&mut inner)?;
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TTL: Duration = Duration::from_secs(300);

    #[test]
    fn pairing_code_is_single_use_and_wrong_guesses_keep_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = DeviceStore::load(&dir.path().join("devices.json")).unwrap();
        assert_eq!(
            store.redeem("apa-saja", "iPhone"),
            Err(RedeemError::Invalid)
        );

        let code = store.start_pairing(TTL);
        assert_eq!(code.len(), 22);
        assert!(store.pairing_time_left().unwrap() > Duration::from_secs(290));
        assert_eq!(store.redeem("tebakan", "iPhone"), Err(RedeemError::Invalid));
        assert_eq!(
            store.redeem(&code[..21], "iPhone"),
            Err(RedeemError::Invalid)
        );

        let (device, token) = store.redeem(&code, "  iPhone\u{7} Andi  ").unwrap();
        assert_eq!(device.name, "iPhone Andi");
        assert_eq!(device.id, 1);
        assert_eq!(token.len(), 43);
        // Used up.
        assert_eq!(store.redeem(&code, "lain"), Err(RedeemError::Invalid));
        assert_eq!(store.pairing_time_left(), None);

        assert_eq!(store.authenticate(&token).unwrap().id, 1);
        assert_eq!(store.authenticate("token-lain"), None);
        assert_eq!(store.authenticate(""), None);
        // The code itself is not a token.
        assert_eq!(store.authenticate(&code), None);
    }

    #[test]
    fn expired_and_cancelled_codes_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let store = DeviceStore::load(&dir.path().join("devices.json")).unwrap();
        let expired = store.start_pairing(Duration::ZERO);
        assert_eq!(store.redeem(&expired, "x"), Err(RedeemError::Invalid));
        assert!(!store.cancel_pairing(), "an expired code is not active");

        let cancelled = store.start_pairing(TTL);
        assert!(store.cancel_pairing());
        assert_eq!(store.redeem(&cancelled, "x"), Err(RedeemError::Invalid));

        // A new code replaces the previous one.
        let first = store.start_pairing(TTL);
        let second = store.start_pairing(TTL);
        assert_eq!(store.redeem(&first, "x"), Err(RedeemError::Invalid));
        assert!(store.redeem(&second, "x").is_ok());
    }

    #[test]
    fn devices_survive_a_restart_and_revocation_is_immediate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("devices.json");
        let store = DeviceStore::load(&path).unwrap();
        let (first, first_token) = store.redeem(&store.start_pairing(TTL), "iPhone").unwrap();
        let (second, second_token) = store.redeem(&store.start_pairing(TTL), "iPad").unwrap();

        // The file holds hashes, never tokens.
        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert!(!on_disk.contains(&first_token) && !on_disk.contains(&second_token));
        assert!(on_disk.contains("token_sha256"));

        let reloaded = DeviceStore::load(&path).unwrap();
        let names: Vec<String> = reloaded.list().into_iter().map(|d| d.name).collect();
        assert_eq!(names, vec!["iPhone", "iPad"]);
        assert_eq!(reloaded.authenticate(&first_token).unwrap().id, first.id);

        assert_eq!(reloaded.revoke(first.id).unwrap().unwrap().name, "iPhone");
        assert_eq!(reloaded.authenticate(&first_token), None);
        assert_eq!(reloaded.authenticate(&second_token).unwrap().id, second.id);
        assert_eq!(reloaded.revoke(first.id).unwrap(), None);

        // Ids are not reused after a revocation and a restart.
        let again = DeviceStore::load(&path).unwrap();
        let (third, _) = again.redeem(&again.start_pairing(TTL), "Mac").unwrap();
        assert_eq!(third.id, 3);
    }

    #[test]
    fn a_damaged_file_is_an_error_not_an_empty_store() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devices.json");
        std::fs::write(&path, b"{ bukan json").unwrap();
        let error = DeviceStore::load(&path).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn the_number_of_devices_is_capped() {
        let dir = tempfile::tempdir().unwrap();
        let store = DeviceStore::load(&dir.path().join("devices.json")).unwrap();
        for i in 0..MAX_DEVICES {
            store
                .redeem(&store.start_pairing(TTL), &format!("hp {i}"))
                .unwrap();
        }
        let code = store.start_pairing(TTL);
        assert_eq!(store.redeem(&code, "satu lagi"), Err(RedeemError::Full));
        // The code is still usable once there is room.
        store.revoke(1).unwrap();
        assert!(store.redeem(&code, "satu lagi").is_ok());
    }

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name(""), "Perangkat");
        assert_eq!(clean_name(" \n\t "), "Perangkat");
        assert_eq!(clean_name(&"é".repeat(100)).chars().count(), MAX_NAME_CHARS);
    }
}
