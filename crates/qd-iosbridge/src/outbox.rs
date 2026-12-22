//! Files the PC offers to phones, grouped into "drops" (kiriman).
//!
//! A drop is one act of sharing: the files given at start-up, or one
//! `add_drop` call while the bridge runs. Every file gets a random download
//! key, and every drop one more for the whole drop as an archive; the keys
//! are only listed to authenticated callers.
//!
//! A drop is pending until a phone has it: either every file was downloaded
//! in full, or a phone said it saved the drop (the Shortcut does that).

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::sync::watch;

use crate::{Caller, generate_token};

/// Most drops kept at once.
pub(crate) const MAX_DROPS: usize = 200;
/// Most files in one drop.
pub(crate) const MAX_DROP_ITEMS: usize = 500;

/// How far a drop has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropState {
    /// Nothing was fetched yet.
    Pending,
    /// Some of its files were downloaded.
    Partial,
    /// Every file was downloaded, or a phone confirmed that it saved the
    /// drop.
    Done,
}

impl DropState {
    /// The name used in the API.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Partial => "partial",
            Self::Done => "done",
        }
    }
}

/// One file of a drop, as seen from outside.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropItem {
    pub name: String,
    pub size: u64,
    /// How often this file was sent in full, alone or in the drop's archive.
    pub downloads: u32,
}

/// State of one drop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropInfo {
    pub id: u64,
    pub items: Vec<DropItem>,
    pub age: Duration,
    /// `None` = stays until removed.
    pub expires_in: Option<Duration>,
    /// A phone said it saved the drop.
    pub confirmed: bool,
    /// The paired devices that said so, by name. Phones on the shared token
    /// have no name and are not listed.
    pub received_by: Vec<String>,
}

impl DropInfo {
    /// Items downloaded at least once.
    pub fn fetched_items(&self) -> usize {
        self.items.iter().filter(|item| item.downloads > 0).count()
    }

    /// Every item was downloaded at least once.
    pub fn is_fetched(&self) -> bool {
        !self.items.is_empty() && self.fetched_items() == self.items.len()
    }

    pub fn state(&self) -> DropState {
        if self.confirmed || self.is_fetched() {
            DropState::Done
        } else if self.fetched_items() > 0 {
            DropState::Partial
        } else {
            DropState::Pending
        }
    }
}

/// Checksum of a file as it was when it was read, for the drop's archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileSum {
    pub crc: u32,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

/// The last checksum computed for a file, kept so a second archive of the
/// same drop need not read every file twice.
pub(crate) type SumCache = Arc<Mutex<Option<FileSum>>>;

pub(crate) struct OutboxFile {
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    pub drop_id: u64,
    pub downloads: u32,
    pub sum: SumCache,
}

/// What the archive of a drop is made from.
pub(crate) struct ArchiveSource {
    pub name: String,
    pub path: PathBuf,
    pub sum: SumCache,
}

struct DropEntry {
    created: Instant,
    expires: Option<Instant>,
    /// Download keys, in the order the files were given.
    keys: Vec<String>,
    /// Key for the whole drop as one archive.
    archive_key: String,
    /// Who said they saved the drop, with the device's name if it has one.
    confirmed_by: Vec<(Caller, Option<String>)>,
}

/// A drop with what is needed to list it to a phone.
pub(crate) struct DropView<'a> {
    pub info: DropInfo,
    pub archive_key: &'a str,
    /// `(key, file)` in the order the files were given.
    pub files: Vec<(&'a str, &'a OutboxFile)>,
}

pub(crate) struct Outbox {
    next_id: u64,
    drops: BTreeMap<u64, DropEntry>,
    files: HashMap<String, OutboxFile>,
    /// Archive key → drop.
    archives: HashMap<String, u64>,
    /// Counts every change a phone could see. Phones waiting for news
    /// (long-polling) watch it.
    version: watch::Sender<u64>,
}

impl Default for Outbox {
    fn default() -> Self {
        // Starting from the clock keeps a number a phone remembers from an
        // earlier run from matching this run's by accident.
        let start = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis() as u64);
        Self {
            next_id: 0,
            drops: BTreeMap::new(),
            files: HashMap::new(),
            archives: HashMap::new(),
            version: watch::Sender::new(start),
        }
    }
}

impl Outbox {
    pub fn drop_count(&self) -> usize {
        self.drops.len()
    }

    /// The current change count.
    pub fn version(&self) -> u64 {
        *self.version.borrow()
    }

    /// Wakes whenever [`Outbox::version`] changes.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.version.subscribe()
    }

    fn touch(&self) {
        self.version.send_modify(|version| *version += 1);
    }

    /// Adds a drop of `(name, path, size)` files. `ttl = None` keeps it until
    /// it is removed.
    pub fn add(&mut self, files: Vec<(String, PathBuf, u64)>, ttl: Option<Duration>) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        let now = Instant::now();
        let mut keys = Vec::with_capacity(files.len());
        for (name, path, size) in files {
            let key = generate_token();
            self.files.insert(
                key.clone(),
                OutboxFile {
                    name,
                    path,
                    size,
                    drop_id: id,
                    downloads: 0,
                    sum: SumCache::default(),
                },
            );
            keys.push(key);
        }
        let archive_key = generate_token();
        self.archives.insert(archive_key.clone(), id);
        self.drops.insert(
            id,
            DropEntry {
                created: now,
                expires: ttl.map(|ttl| now + ttl),
                keys,
                archive_key,
                confirmed_by: Vec::new(),
            },
        );
        self.touch();
        id
    }

    pub fn remove(&mut self, id: u64) -> bool {
        match self.drops.remove(&id) {
            Some(entry) => {
                for key in entry.keys {
                    self.files.remove(&key);
                }
                self.archives.remove(&entry.archive_key);
                self.touch();
                true
            }
            None => false,
        }
    }

    /// Removes drops past their expiry. Returns their ids.
    pub fn purge_expired(&mut self) -> Vec<u64> {
        let now = Instant::now();
        let expired: Vec<u64> = self
            .drops
            .iter()
            .filter(|(_, entry)| entry.expires.is_some_and(|at| at <= now))
            .map(|(id, _)| *id)
            .collect();
        for id in &expired {
            self.remove(*id);
        }
        expired
    }

    pub fn file(&self, key: &str) -> Option<&OutboxFile> {
        self.files.get(key)
    }

    /// The drop whose archive `key` unlocks.
    pub fn archive(&self, key: &str) -> Option<u64> {
        self.archives.get(key).copied()
    }

    /// The files of a drop, for its archive.
    pub fn archive_sources(&self, id: u64) -> Option<Vec<ArchiveSource>> {
        let entry = self.drops.get(&id)?;
        Some(
            entry
                .keys
                .iter()
                .filter_map(|key| self.files.get(key))
                .map(|file| ArchiveSource {
                    name: file.name.clone(),
                    path: file.path.clone(),
                    sum: file.sum.clone(),
                })
                .collect(),
        )
    }

    /// `(key, file)` for every file, newest drop first, in the order given
    /// within a drop.
    pub fn listing(&self) -> Vec<(&str, &OutboxFile)> {
        self.drops
            .values()
            .rev()
            .flat_map(|entry| entry.keys.iter())
            .filter_map(|key| self.files.get(key).map(|file| (key.as_str(), file)))
            .collect()
    }

    pub fn info(&self, id: u64) -> Option<DropInfo> {
        let entry = self.drops.get(&id)?;
        let now = Instant::now();
        Some(DropInfo {
            id,
            items: entry
                .keys
                .iter()
                .filter_map(|key| self.files.get(key))
                .map(|file| DropItem {
                    name: file.name.clone(),
                    size: file.size,
                    downloads: file.downloads,
                })
                .collect(),
            age: now.duration_since(entry.created),
            expires_in: entry.expires.map(|at| at.saturating_duration_since(now)),
            confirmed: !entry.confirmed_by.is_empty(),
            received_by: entry
                .confirmed_by
                .iter()
                .filter_map(|(_, name)| name.clone())
                .collect(),
        })
    }

    /// Every drop, newest first.
    pub fn infos(&self) -> Vec<DropInfo> {
        self.drops
            .keys()
            .rev()
            .filter_map(|id| self.info(*id))
            .collect()
    }

    /// Every drop with its keys, newest first.
    pub fn views(&self) -> Vec<DropView<'_>> {
        self.drops
            .iter()
            .rev()
            .filter_map(|(id, entry)| {
                Some(DropView {
                    info: self.info(*id)?,
                    archive_key: &entry.archive_key,
                    files: entry
                        .keys
                        .iter()
                        .filter_map(|key| self.files.get(key).map(|file| (key.as_str(), file)))
                        .collect(),
                })
            })
            .collect()
    }

    /// Counts a file that was sent in full. Returns the drop's id if this
    /// was the moment every file of the drop had been fetched.
    pub fn note_download(&mut self, key: &str) -> Option<u64> {
        let file = self.files.get_mut(key)?;
        file.downloads += 1;
        if file.downloads > 1 {
            return None;
        }
        let id = file.drop_id;
        self.touch();
        self.info(id).filter(DropInfo::is_fetched).map(|_| id)
    }

    /// Counts a drop whose archive was sent in full. Returns `true` if this
    /// was the moment every file of the drop had been fetched.
    pub fn note_archive_download(&mut self, id: u64) -> bool {
        let Some(entry) = self.drops.get(&id) else {
            return false;
        };
        let mut news = false;
        for key in &entry.keys {
            if let Some(file) = self.files.get_mut(key) {
                file.downloads += 1;
                news |= file.downloads == 1;
            }
        }
        if news {
            self.touch();
        }
        news
    }

    /// Records that `caller` saved the drop. `None` if there is no such
    /// drop, `Some(false)` if this caller had said so before.
    pub fn confirm(&mut self, id: u64, caller: Caller, name: Option<String>) -> Option<bool> {
        let entry = self.drops.get_mut(&id)?;
        if entry.confirmed_by.iter().any(|(who, _)| *who == caller) {
            return Some(false);
        }
        entry.confirmed_by.push((caller, name));
        self.touch();
        Some(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(names: &[&str]) -> Vec<(String, PathBuf, u64)> {
        names
            .iter()
            .map(|name| (name.to_string(), PathBuf::from(name), 10))
            .collect()
    }

    fn keys(outbox: &Outbox) -> Vec<String> {
        outbox
            .listing()
            .iter()
            .map(|(key, _)| key.to_string())
            .collect()
    }

    #[test]
    fn drops_are_listed_newest_first_and_removed_whole() {
        let mut outbox = Outbox::default();
        let first = outbox.add(files(&["a.txt", "b.txt"]), None);
        let second = outbox.add(files(&["c.txt"]), None);
        let names: Vec<&str> = outbox
            .listing()
            .iter()
            .map(|(_, f)| f.name.as_str())
            .collect();
        assert_eq!(names, vec!["c.txt", "a.txt", "b.txt"]);
        assert_eq!(
            outbox.infos().iter().map(|d| d.id).collect::<Vec<_>>(),
            vec![second, first]
        );
        let views = outbox.views();
        assert_eq!(views[0].info.id, second);
        assert_eq!(views[1].files.len(), 2);
        let archive_key = views[1].archive_key.to_string();
        assert_eq!(outbox.archive(&archive_key), Some(first));
        assert_eq!(outbox.archive_sources(first).unwrap().len(), 2);

        assert!(outbox.remove(first));
        assert!(!outbox.remove(first));
        assert_eq!(outbox.listing().len(), 1);
        assert_eq!(outbox.drop_count(), 1);
        // Its archive key went with it.
        assert_eq!(outbox.archive(&archive_key), None);
        assert!(outbox.archive_sources(first).is_none());
    }

    #[test]
    fn completion_is_reported_exactly_once() {
        let mut outbox = Outbox::default();
        let id = outbox.add(files(&["a.txt", "b.txt"]), None);
        let keys = keys(&outbox);
        assert_eq!(outbox.info(id).unwrap().state(), DropState::Pending);

        assert_eq!(outbox.note_download(&keys[0]), None);
        assert_eq!(outbox.note_download(&keys[0]), None);
        assert!(!outbox.info(id).unwrap().is_fetched());
        assert_eq!(outbox.info(id).unwrap().state(), DropState::Partial);
        assert_eq!(outbox.note_download(&keys[1]), Some(id));
        // Downloading again does not report completion again.
        assert_eq!(outbox.note_download(&keys[1]), None);
        assert_eq!(outbox.note_download("kunci-tidak-ada"), None);

        let info = outbox.info(id).unwrap();
        assert!(info.is_fetched());
        assert_eq!(info.state(), DropState::Done);
        assert_eq!(info.items[0].downloads, 2);
        // Nobody confirmed it; it was only downloaded.
        assert!(!info.confirmed);
    }

    #[test]
    fn the_archive_counts_for_every_file() {
        let mut outbox = Outbox::default();
        let id = outbox.add(files(&["a.txt", "b.txt", "c.txt"]), None);
        let keys = keys(&outbox);
        assert_eq!(outbox.note_download(&keys[0]), None);

        assert!(outbox.note_archive_download(id));
        let info = outbox.info(id).unwrap();
        assert!(info.is_fetched());
        assert_eq!(
            info.items.iter().map(|i| i.downloads).collect::<Vec<_>>(),
            vec![2, 1, 1]
        );
        // A second archive, or a file fetched afterwards, is no news.
        assert!(!outbox.note_archive_download(id));
        assert_eq!(outbox.note_download(&keys[2]), None);
        assert!(!outbox.note_archive_download(99));
    }

    #[test]
    fn confirming_finishes_a_drop_once_per_phone() {
        let mut outbox = Outbox::default();
        let id = outbox.add(files(&["a.txt", "b.txt"]), None);
        assert_eq!(outbox.confirm(99, Caller::Shared, None), None);

        assert_eq!(
            outbox.confirm(id, Caller::Device(7), Some("iPhone Uji".into())),
            Some(true)
        );
        assert_eq!(
            outbox.confirm(id, Caller::Device(7), Some("iPhone Uji".into())),
            Some(false)
        );
        let info = outbox.info(id).unwrap();
        // Done without a single download: the phone said so.
        assert_eq!(info.fetched_items(), 0);
        assert_eq!(info.state(), DropState::Done);
        assert!(info.confirmed);
        assert_eq!(info.received_by, vec!["iPhone Uji"]);

        // Another phone may confirm too; one without a name is not listed.
        assert_eq!(outbox.confirm(id, Caller::Shared, None), Some(true));
        assert_eq!(outbox.confirm(id, Caller::Shared, None), Some(false));
        assert_eq!(outbox.info(id).unwrap().received_by, vec!["iPhone Uji"]);
    }

    #[test]
    fn the_version_moves_only_when_phones_would_see_a_change() {
        let mut outbox = Outbox::default();
        let mut watcher = outbox.subscribe();
        let mut expect_change = |outbox: &Outbox, changed: bool, what: &str| {
            assert_eq!(watcher.has_changed().unwrap(), changed, "{what}");
            assert_eq!(*watcher.borrow_and_update(), outbox.version());
        };
        expect_change(&outbox, false, "nothing happened");

        let id = outbox.add(files(&["a.txt", "b.txt"]), None);
        expect_change(&outbox, true, "a drop was added");
        let keys = keys(&outbox);

        outbox.note_download(&keys[0]);
        expect_change(&outbox, true, "a file was fetched for the first time");
        outbox.note_download(&keys[0]);
        expect_change(&outbox, false, "the same file again");

        outbox.confirm(id, Caller::Shared, None);
        expect_change(&outbox, true, "a phone confirmed");
        outbox.confirm(id, Caller::Shared, None);
        expect_change(&outbox, false, "the same phone again");

        outbox.note_archive_download(id);
        expect_change(&outbox, true, "the archive fetched the other file");
        outbox.note_archive_download(id);
        expect_change(&outbox, false, "the archive again");

        outbox.purge_expired();
        expect_change(&outbox, false, "nothing had expired");
        assert!(!outbox.remove(99));
        expect_change(&outbox, false, "no such drop");
        assert!(outbox.remove(id));
        expect_change(&outbox, true, "the drop was removed");
    }

    #[test]
    fn expired_drops_disappear() {
        let mut outbox = Outbox::default();
        let gone = outbox.add(files(&["lama.txt"]), Some(Duration::ZERO));
        let kept = outbox.add(files(&["baru.txt"]), Some(Duration::from_secs(3600)));
        let forever = outbox.add(files(&["tetap.txt"]), None);
        assert_eq!(outbox.purge_expired(), vec![gone]);
        assert!(outbox.info(gone).is_none());
        assert!(outbox.info(kept).unwrap().expires_in.unwrap() > Duration::from_secs(3500));
        assert_eq!(outbox.info(forever).unwrap().expires_in, None);
        assert_eq!(outbox.listing().len(), 2);
    }
}
