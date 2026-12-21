//! Files the PC offers to phones, grouped into "drops" (kiriman).
//!
//! A drop is one act of sharing: the files given at start-up, or one
//! `add_drop` call while the bridge runs. Every file gets a random download
//! key; the keys are only listed to authenticated callers.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::generate_token;

/// Most drops kept at once.
pub(crate) const MAX_DROPS: usize = 200;
/// Most files in one drop.
pub(crate) const MAX_DROP_ITEMS: usize = 500;

/// One file of a drop, as seen from outside.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropItem {
    pub name: String,
    pub size: u64,
    /// How often a download of this file was started from its first byte.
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
}

pub(crate) struct OutboxFile {
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    pub drop_id: u64,
    downloads: u32,
}

struct DropEntry {
    created: Instant,
    expires: Option<Instant>,
    /// Download keys, in the order the files were given.
    keys: Vec<String>,
}

#[derive(Default)]
pub(crate) struct Outbox {
    next_id: u64,
    drops: BTreeMap<u64, DropEntry>,
    files: HashMap<String, OutboxFile>,
}

impl Outbox {
    pub fn drop_count(&self) -> usize {
        self.drops.len()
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
                },
            );
            keys.push(key);
        }
        self.drops.insert(
            id,
            DropEntry {
                created: now,
                expires: ttl.map(|ttl| now + ttl),
                keys,
            },
        );
        id
    }

    pub fn remove(&mut self, id: u64) -> bool {
        match self.drops.remove(&id) {
            Some(entry) => {
                for key in entry.keys {
                    self.files.remove(&key);
                }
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

    /// Counts a download that started at the first byte. Returns the drop's
    /// id if this was the moment every file of the drop had been fetched.
    pub fn note_download(&mut self, key: &str) -> Option<u64> {
        let file = self.files.get_mut(key)?;
        file.downloads += 1;
        if file.downloads > 1 {
            return None;
        }
        let id = file.drop_id;
        self.info(id).filter(DropInfo::is_fetched).map(|_| id)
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

        assert!(outbox.remove(first));
        assert!(!outbox.remove(first));
        assert_eq!(outbox.listing().len(), 1);
        assert_eq!(outbox.drop_count(), 1);
    }

    #[test]
    fn completion_is_reported_exactly_once() {
        let mut outbox = Outbox::default();
        let id = outbox.add(files(&["a.txt", "b.txt"]), None);
        let keys: Vec<String> = outbox
            .listing()
            .iter()
            .map(|(k, _)| k.to_string())
            .collect();

        assert_eq!(outbox.note_download(&keys[0]), None);
        assert_eq!(outbox.note_download(&keys[0]), None);
        assert!(!outbox.info(id).unwrap().is_fetched());
        assert_eq!(outbox.note_download(&keys[1]), Some(id));
        // Downloading again does not report completion again.
        assert_eq!(outbox.note_download(&keys[1]), None);
        assert_eq!(outbox.note_download("kunci-tidak-ada"), None);

        let info = outbox.info(id).unwrap();
        assert!(info.is_fetched());
        assert_eq!(info.items[0].downloads, 2);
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
