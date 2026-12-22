//! A ZIP archive written as a stream, without compression.
//!
//! Sizes and checksums are known before an entry is sent, so the archive has
//! an exact length from its first byte and uses the plainest form of the
//! format: no data descriptors, and ZIP64 records only where a value does
//! not fit in 32 bits. That is the form every unpacker reads.

use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

const LOCAL_SIGNATURE: u32 = 0x0403_4b50;
const CENTRAL_SIGNATURE: u32 = 0x0201_4b50;
const END_SIGNATURE: u32 = 0x0605_4b50;
const END64_SIGNATURE: u32 = 0x0606_4b50;
const LOCATOR64_SIGNATURE: u32 = 0x0706_4b50;

/// A 32-bit field holding this value says "look in the ZIP64 record".
const LIMIT32: u64 = 0xFFFF_FFFF;
/// The same for the 16-bit entry counts.
const LIMIT16: u64 = 0xFFFF;
/// Bit 11: names are UTF-8.
const FLAGS: u16 = 0x0800;
const VERSION_PLAIN: u16 = 20;
const VERSION_ZIP64: u16 = 45;
/// "Made by" a Unix system, so the attributes are read as a file mode.
const MADE_BY_UNIX: u16 = 3 << 8;
/// A regular file, `rw-r--r--`.
const UNIX_MODE: u32 = 0o100_644 << 16;
const ZIP64_EXTRA: u16 = 0x0001;
/// "Extended timestamp": the modification time in seconds since 1970, UTC.
const TIME_EXTRA: u16 = 0x5455;

const LOCAL_FIXED: u64 = 30;
const CENTRAL_FIXED: u64 = 46;
const END_FIXED: u64 = 22;
const END64_FIXED: u64 = 56;
const LOCATOR64_FIXED: u64 = 20;
/// Header and one 4-byte time.
const TIME_EXTRA_LEN: u64 = 9;
/// Longest name the format can hold, in bytes.
const MAX_NAME: usize = 0xFFFF;

/// One file of the archive.
#[derive(Debug, Clone)]
pub(crate) struct Entry {
    /// Without folders. Made unique by [`Layout::new`].
    pub name: String,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

struct Placed {
    name: String,
    size: u64,
    /// Where the entry's local header starts.
    offset: u64,
    unix_time: Option<u32>,
    dos_time: u16,
    dos_date: u16,
}

impl Placed {
    fn big_size(&self) -> bool {
        self.size >= LIMIT32
    }

    fn big_offset(&self) -> bool {
        self.offset >= LIMIT32
    }

    fn time_extra_len(&self) -> u64 {
        if self.unix_time.is_some() {
            TIME_EXTRA_LEN
        } else {
            0
        }
    }

    fn local_extra_len(&self) -> u64 {
        let zip64 = if self.big_size() { 4 + 16 } else { 0 };
        zip64 + self.time_extra_len()
    }

    fn central_zip64_len(&self) -> u64 {
        let fields = if self.big_size() { 16 } else { 0 } + if self.big_offset() { 8 } else { 0 };
        if fields == 0 { 0 } else { 4 + fields }
    }

    fn central_extra_len(&self) -> u64 {
        self.central_zip64_len() + self.time_extra_len()
    }

    fn local_len(&self) -> u64 {
        LOCAL_FIXED + self.name.len() as u64 + self.local_extra_len()
    }

    fn central_len(&self) -> u64 {
        CENTRAL_FIXED + self.name.len() as u64 + self.central_extra_len()
    }

    fn time_extra(&self, out: &mut Out) {
        if let Some(seconds) = self.unix_time {
            out.u16(TIME_EXTRA);
            out.u16(5);
            // Bit 0: the modification time follows.
            out.bytes(&[1]);
            out.u32(seconds);
        }
    }
}

/// Where everything goes in the archive. It depends only on names, sizes and
/// times, never on file contents, so the length is known before any file is
/// read.
pub(crate) struct Layout {
    entries: Vec<Placed>,
    directory_offset: u64,
    total: u64,
}

impl Layout {
    /// `local_offset` gives the seconds the PC's clock is ahead of UTC at a
    /// moment (in seconds since 1970). The format's own time fields hold
    /// local time, and unpackers that do not know the extended timestamp
    /// show them as they are.
    pub fn new(entries: Vec<Entry>, local_offset: impl Fn(u64) -> i64) -> Self {
        let names = unique_names(entries.iter().map(|entry| entry.name.as_str()));
        let mut placed = Vec::with_capacity(entries.len());
        let mut offset = 0u64;
        for (entry, name) in entries.into_iter().zip(names) {
            let seconds = entry
                .modified
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|since| since.as_secs());
            let (dos_time, dos_date) =
                dos_datetime(seconds.map(|utc| utc.saturating_add_signed(local_offset(utc))));
            let item = Placed {
                name,
                size: entry.size,
                offset,
                unix_time: seconds.and_then(|s| u32::try_from(s).ok()),
                dos_time,
                dos_date,
            };
            offset += item.local_len() + item.size;
            placed.push(item);
        }
        let directory: u64 = placed.iter().map(Placed::central_len).sum();
        let mut layout = Self {
            entries: placed,
            directory_offset: offset,
            total: 0,
        };
        layout.total = offset + directory + layout.end_len(directory);
        layout
    }

    /// Length of the whole archive in bytes.
    pub fn total(&self) -> u64 {
        self.total
    }

    fn needs_end64(&self, directory: u64) -> bool {
        self.entries.len() as u64 >= LIMIT16
            || directory >= LIMIT32
            || self.directory_offset >= LIMIT32
    }

    fn end_len(&self, directory: u64) -> u64 {
        if self.needs_end64(directory) {
            END64_FIXED + LOCATOR64_FIXED + END_FIXED
        } else {
            END_FIXED
        }
    }

    /// What precedes the contents of entry `index`.
    pub fn local_header(&self, index: usize, crc: u32) -> Vec<u8> {
        let entry = &self.entries[index];
        let mut out = Out::with_capacity(entry.local_len());
        let big = entry.big_size();
        out.u32(LOCAL_SIGNATURE);
        out.u16(if big { VERSION_ZIP64 } else { VERSION_PLAIN });
        out.u16(FLAGS);
        out.u16(0); // stored, not compressed
        out.u16(entry.dos_time);
        out.u16(entry.dos_date);
        out.u32(crc);
        out.u32(clamp32(entry.size)); // compressed size
        out.u32(clamp32(entry.size));
        out.u16(entry.name.len() as u16);
        out.u16(entry.local_extra_len() as u16);
        out.bytes(entry.name.as_bytes());
        if big {
            out.u16(ZIP64_EXTRA);
            out.u16(16);
            out.u64(entry.size);
            out.u64(entry.size); // compressed size
        }
        entry.time_extra(&mut out);
        debug_assert_eq!(out.0.len() as u64, entry.local_len());
        out.0
    }

    /// What follows the last entry: the central directory and the end
    /// records. `crcs` holds one checksum per entry, in order.
    pub fn directory(&self, crcs: &[u32]) -> Vec<u8> {
        assert_eq!(crcs.len(), self.entries.len(), "one checksum per entry");
        let directory: u64 = self.entries.iter().map(Placed::central_len).sum();
        let mut out = Out::with_capacity(directory + self.end_len(directory));
        for (entry, crc) in self.entries.iter().zip(crcs) {
            let zip64 = entry.central_zip64_len() > 0;
            let version = if zip64 { VERSION_ZIP64 } else { VERSION_PLAIN };
            out.u32(CENTRAL_SIGNATURE);
            out.u16(MADE_BY_UNIX | version);
            out.u16(version);
            out.u16(FLAGS);
            out.u16(0);
            out.u16(entry.dos_time);
            out.u16(entry.dos_date);
            out.u32(*crc);
            out.u32(clamp32(entry.size));
            out.u32(clamp32(entry.size));
            out.u16(entry.name.len() as u16);
            out.u16(entry.central_extra_len() as u16);
            out.u16(0); // comment
            out.u16(0); // disk
            out.u16(0); // internal attributes
            out.u32(UNIX_MODE);
            out.u32(clamp32(entry.offset));
            out.bytes(entry.name.as_bytes());
            if zip64 {
                // Only the values that did not fit, in this fixed order.
                out.u16(ZIP64_EXTRA);
                out.u16((entry.central_zip64_len() - 4) as u16);
                if entry.big_size() {
                    out.u64(entry.size);
                    out.u64(entry.size);
                }
                if entry.big_offset() {
                    out.u64(entry.offset);
                }
            }
            entry.time_extra(&mut out);
        }
        debug_assert_eq!(out.0.len() as u64, directory);

        let count = self.entries.len() as u64;
        if self.needs_end64(directory) {
            out.u32(END64_SIGNATURE);
            out.u64(END64_FIXED - 12); // size of the rest of this record
            out.u16(MADE_BY_UNIX | VERSION_ZIP64);
            out.u16(VERSION_ZIP64);
            out.u32(0); // this disk
            out.u32(0); // disk with the directory
            out.u64(count);
            out.u64(count);
            out.u64(directory);
            out.u64(self.directory_offset);

            out.u32(LOCATOR64_SIGNATURE);
            out.u32(0);
            out.u64(self.directory_offset + directory);
            out.u32(1); // number of disks
        }
        out.u32(END_SIGNATURE);
        out.u16(0);
        out.u16(0);
        out.u16(count.min(LIMIT16) as u16);
        out.u16(count.min(LIMIT16) as u16);
        out.u32(clamp32(directory));
        out.u32(clamp32(self.directory_offset));
        out.u16(0); // comment
        debug_assert_eq!(self.directory_offset + out.0.len() as u64, self.total);
        out.0
    }
}

fn clamp32(value: u64) -> u32 {
    value.min(LIMIT32) as u32
}

/// Little-endian output.
struct Out(Vec<u8>);

impl Out {
    fn with_capacity(bytes: u64) -> Self {
        Self(Vec::with_capacity(bytes as usize))
    }

    fn u16(&mut self, value: u16) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    fn u32(&mut self, value: u32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    fn u64(&mut self, value: u64) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    fn bytes(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }
}

/// `(time, date)` in the format's own encoding, for a moment given in
/// seconds since 1970 with the local offset already added. The format
/// starts in 1980, ends in 2107 and counts seconds in twos; unpackers that
/// know the extended timestamp use that instead.
fn dos_datetime(unix_seconds: Option<u64>) -> (u16, u16) {
    const EARLIEST: (u16, u16) = (0, (1 << 5) | 1);
    let Some(seconds) = unix_seconds else {
        return EARLIEST;
    };
    let (year, month, day) = civil_from_days(seconds / 86_400);
    if year < 1980 {
        return EARLIEST;
    }
    if year > 2107 {
        return ((23 << 11) | (59 << 5) | 29, (127 << 9) | (12 << 5) | 31);
    }
    let in_day = seconds % 86_400;
    let (hour, minute, second) = (in_day / 3600, in_day % 3600 / 60, in_day % 60);
    let time = (hour << 11) | (minute << 5) | (second / 2);
    let date = ((year - 1980) << 9) | (month << 5) | day;
    (time as u16, date as u16)
}

/// Year, month and day of a day counted from 1970-01-01 (the proleptic
/// Gregorian calendar; Howard Hinnant's `civil_from_days`).
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let day_of_era = shifted % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

/// Makes names usable side by side in one archive: no folders, not too
/// long, and no two alike. Upper and lower case count as alike, because
/// phones and PCs unpack onto file systems that treat them so.
fn unique_names<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut taken = HashSet::new();
    names
        .map(|name| {
            let name = flat_name(name);
            let mut candidate = name.clone();
            let mut number = 1;
            while !taken.insert(candidate.to_lowercase()) {
                candidate = numbered(&name, number);
                number += 1;
            }
            candidate
        })
        .collect()
}

fn flat_name(name: &str) -> String {
    let mut flat: String = name
        .chars()
        .map(|c| if matches!(c, '/' | '\\') { '_' } else { c })
        .collect();
    // Room for a number added by `numbered`.
    while flat.len() > MAX_NAME - 16 {
        flat.pop();
    }
    if flat.is_empty() {
        flat.push_str("file");
    }
    flat
}

/// `foto.jpg` → `foto (2).jpg`.
fn numbered(name: &str, number: u32) -> String {
    match name.rfind('.') {
        Some(dot) if dot > 0 => format!("{} ({number}){}", &name[..dot], &name[dot..]),
        _ => format!("{name} ({number})"),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, Cursor, Read, Seek, SeekFrom};
    use std::time::Duration;

    use super::*;

    fn at(unix_seconds: u64) -> Option<SystemTime> {
        Some(UNIX_EPOCH + Duration::from_secs(unix_seconds))
    }

    fn entry(name: &str, size: u64, modified: Option<SystemTime>) -> Entry {
        Entry {
            name: name.to_string(),
            size,
            modified,
        }
    }

    /// A layout for a PC whose clock is on UTC.
    fn utc(entries: Vec<Entry>) -> Layout {
        Layout::new(entries, |_| 0)
    }

    /// The whole archive for small files held in memory.
    fn build(files: &[(&str, &[u8], Option<SystemTime>)]) -> (Layout, Vec<u8>) {
        let layout = utc(files
            .iter()
            .map(|(name, data, modified)| entry(name, data.len() as u64, *modified))
            .collect());
        let mut archive = Vec::new();
        let mut crcs = Vec::new();
        for (index, (_, data, _)) in files.iter().enumerate() {
            let crc = crc32fast::hash(data);
            archive.extend(layout.local_header(index, crc));
            archive.extend_from_slice(data);
            crcs.push(crc);
        }
        archive.extend(layout.directory(&crcs));
        (layout, archive)
    }

    #[test]
    fn archive_reads_back_with_names_contents_and_times() {
        let files: [(&str, &[u8], Option<SystemTime>); 4] = [
            ("catatan.txt", b"halo dari PC", at(1_700_000_000)),
            ("kosong.bin", b"", None),
            (
                "Foto Liburan \u{1F334} é.jpg",
                &[7u8; 70_000],
                at(1_750_000_001),
            ),
            ("tua.txt", b"sebelum 1980", at(86_400)),
        ];
        let (layout, archive) = build(&files);
        // The length was known before any checksum was.
        assert_eq!(layout.total(), archive.len() as u64);

        let mut zip = ::zip::ZipArchive::new(Cursor::new(archive)).unwrap();
        assert_eq!(zip.len(), files.len());
        for (index, (name, data, modified)) in files.iter().enumerate() {
            let mut file = zip.by_index(index).unwrap();
            assert_eq!(file.name(), *name);
            assert_eq!(file.size(), data.len() as u64);
            assert_eq!(file.compression(), ::zip::CompressionMethod::Stored);
            assert_eq!(file.unix_mode(), Some(0o100_644));
            let seconds = modified.map(|t| t.duration_since(UNIX_EPOCH).unwrap().as_secs() as u32);
            let stamped = file.extra_data_fields().find_map(|field| match field {
                ::zip::ExtraField::ExtendedTimestamp(time) => time.mod_time(),
                _ => None,
            });
            assert_eq!(stamped, seconds, "{name}");
            // Reading to the end also checks the CRC.
            let mut content = Vec::new();
            file.read_to_end(&mut content).unwrap();
            assert_eq!(content, *data, "{name}");
        }

        // 2023-11-14 22:13:20 UTC.
        let dated = zip.by_index(0).unwrap().last_modified().unwrap();
        assert_eq!((dated.year(), dated.month(), dated.day()), (2023, 11, 14));
        assert_eq!((dated.hour(), dated.minute(), dated.second()), (22, 13, 20));
        // Without a time, and before the format's first year: 1980-01-01.
        for index in [1, 3] {
            let dated = zip.by_index(index).unwrap().last_modified().unwrap();
            assert_eq!((dated.year(), dated.month(), dated.day()), (1980, 1, 1));
        }
    }

    #[test]
    fn classic_times_are_local_and_the_extended_time_is_utc() {
        let stamps = |unix_seconds: u64, offset: i64| {
            let layout = Layout::new(vec![entry("a.txt", 0, at(unix_seconds))], move |_| offset);
            let mut archive = layout.local_header(0, 0);
            archive.extend(layout.directory(&[0]));
            let mut zip = ::zip::ZipArchive::new(Cursor::new(archive)).unwrap();
            let file = zip.by_index(0).unwrap();
            let classic = file.last_modified().unwrap();
            let extended = file.extra_data_fields().find_map(|field| match field {
                ::zip::ExtraField::ExtendedTimestamp(time) => time.mod_time(),
                _ => None,
            });
            (
                (classic.year(), classic.month(), classic.day()),
                (classic.hour(), classic.minute(), classic.second()),
                extended,
            )
        };
        // 2023-11-14 22:13:20 UTC is 05:13:20 the next day at UTC+7, and
        // still the 14th at UTC-5.
        let moment = 1_700_000_000;
        assert_eq!(
            stamps(moment, 7 * 3600),
            ((2023, 11, 15), (5, 13, 20), Some(1_700_000_000))
        );
        assert_eq!(
            stamps(moment, -5 * 3600),
            ((2023, 11, 14), (17, 13, 20), Some(1_700_000_000))
        );
        // An offset that would reach before 1970 stops there, which is
        // before the format's first year anyway.
        assert_eq!(
            stamps(3600, -5 * 3600),
            ((1980, 1, 1), (0, 0, 0), Some(3600))
        );
    }

    #[test]
    fn an_archive_without_files_is_still_an_archive() {
        let (layout, archive) = build(&[]);
        assert_eq!(layout.total(), 22);
        assert_eq!(
            ::zip::ZipArchive::new(Cursor::new(archive)).unwrap().len(),
            0
        );
    }

    #[test]
    fn names_alike_are_numbered() {
        let names = unique_names(
            [
                "foto.jpg",
                "FOTO.JPG",
                "foto.jpg",
                "catatan",
                "catatan",
                ".profil",
                ".profil",
                "a/b\\c.txt",
                "",
                "foto (1).jpg",
            ]
            .into_iter(),
        );
        assert_eq!(
            names,
            [
                "foto.jpg",
                "FOTO (1).JPG",
                "foto (2).jpg",
                "catatan",
                "catatan (1)",
                ".profil",
                ".profil (1)",
                "a_b_c.txt",
                "file",
                "foto (1) (1).jpg",
            ]
        );
    }

    #[test]
    fn calendar_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(59), (1970, 3, 1));
        // Leap days: 2000 was a leap year, 2100 will not be.
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
        assert_eq!(civil_from_days(11_017), (2000, 3, 1));
        assert_eq!(civil_from_days(47_540), (2100, 2, 28));
        assert_eq!(civil_from_days(47_541), (2100, 3, 1));
        assert_eq!(civil_from_days(20_809), (2026, 12, 22));

        let date = |y: u16, m: u16, d: u16| ((y - 1980) << 9) | (m << 5) | d;
        assert_eq!(dos_datetime(None), (0, date(1980, 1, 1)));
        assert_eq!(dos_datetime(Some(0)), (0, date(1980, 1, 1)));
        // 1980-01-01 00:00:00 itself, and one odd second later.
        assert_eq!(dos_datetime(Some(315_532_800)), (0, date(1980, 1, 1)));
        assert_eq!(dos_datetime(Some(315_532_803)), (1, date(1980, 1, 1)));
        // 2026-12-22 13:45:58.
        assert_eq!(
            dos_datetime(Some(20_809 * 86_400 + 13 * 3600 + 45 * 60 + 58)),
            ((13 << 11) | (45 << 5) | 29, date(2026, 12, 22))
        );
        // Past the format's last year.
        assert_eq!(
            dos_datetime(Some(5_000_000_000)),
            ((23 << 11) | (59 << 5) | 29, date(2107, 12, 31))
        );
    }

    /// An archive whose file contents are all zeros and are never stored,
    /// so archives far over 4 GB can be read back in a test.
    struct Hollow {
        /// `(start, bytes)` of everything that is not file contents.
        parts: Vec<(u64, Vec<u8>)>,
        total: u64,
        position: u64,
    }

    impl Hollow {
        fn new(layout: &Layout, crcs: &[u32]) -> Self {
            let mut parts: Vec<(u64, Vec<u8>)> = (0..layout.entries.len())
                .map(|index| {
                    (
                        layout.entries[index].offset,
                        layout.local_header(index, crcs[index]),
                    )
                })
                .collect();
            parts.push((layout.directory_offset, layout.directory(crcs)));
            Self {
                parts,
                total: layout.total(),
                position: 0,
            }
        }
    }

    impl Read for Hollow {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let left = self.total.saturating_sub(self.position);
            let wanted = (buf.len() as u64).min(left) as usize;
            let buf = &mut buf[..wanted];
            buf.fill(0);
            let (from, to) = (self.position, self.position + wanted as u64);
            // Parts are in order; skip the ones that end before this read.
            let first = self
                .parts
                .partition_point(|(start, bytes)| start + bytes.len() as u64 <= from);
            for (start, bytes) in &self.parts[first..] {
                if *start >= to {
                    break;
                }
                let end = start + bytes.len() as u64;
                let (lo, hi) = (from.max(*start), to.min(end));
                if lo < hi {
                    buf[(lo - from) as usize..(hi - from) as usize]
                        .copy_from_slice(&bytes[(lo - start) as usize..(hi - start) as usize]);
                }
            }
            self.position = to;
            Ok(wanted)
        }
    }

    impl Seek for Hollow {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            let target = match to {
                SeekFrom::Start(offset) => offset as i128,
                SeekFrom::End(delta) => self.total as i128 + delta as i128,
                SeekFrom::Current(delta) => self.position as i128 + delta as i128,
            };
            self.position = u64::try_from(target)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "before the start"))?;
            Ok(self.position)
        }
    }

    const GB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn sizes_and_offsets_past_four_gigabytes_use_zip64() {
        let layout = utc(vec![
            entry("kecil.txt", 10, at(1_700_000_000)),
            entry("film.mkv", 5 * GB, at(1_700_000_000)),
            // Small, but it starts past the 4 GB mark.
            entry("akhir.txt", 3, None),
        ]);
        let crcs = [0x1111_1111, 0x2222_2222, 0x3333_3333];
        assert!(layout.total() > 5 * GB);

        // A small entry before the mark: no ZIP64 anywhere.
        let small = layout.local_header(0, crcs[0]);
        assert_eq!(small[4..6], VERSION_PLAIN.to_le_bytes());
        assert_eq!(small[18..22], 10u32.to_le_bytes());
        // The big one: both sizes point to the ZIP64 record, which follows
        // the name.
        let big = layout.local_header(1, crcs[1]);
        assert_eq!(big[4..6], VERSION_ZIP64.to_le_bytes());
        assert_eq!(big[18..26], [0xFF; 8]);
        let extra = &big[30 + "film.mkv".len()..];
        assert_eq!(extra[..4], [0x01, 0x00, 16, 0]);
        assert_eq!(extra[4..12], (5 * GB).to_le_bytes());
        assert_eq!(extra[12..20], (5 * GB).to_le_bytes());
        // The last one is small, so its own header is plain; only the
        // directory has to say where it starts.
        let last = layout.local_header(2, crcs[2]);
        assert_eq!(last[4..6], VERSION_PLAIN.to_le_bytes());
        assert_eq!(last.len(), 30 + "akhir.txt".len());

        let mut zip = ::zip::ZipArchive::new(Hollow::new(&layout, &crcs)).unwrap();
        assert_eq!(zip.len(), 3);
        let expected = [("kecil.txt", 10), ("film.mkv", 5 * GB), ("akhir.txt", 3)];
        let mut start = 0;
        for (index, (name, size)) in expected.into_iter().enumerate() {
            let file = zip.by_index(index).unwrap();
            assert_eq!(file.name(), name);
            assert_eq!(file.size(), size);
            assert_eq!(file.compressed_size(), size);
            assert_eq!(file.crc32(), crcs[index]);
            assert_eq!(file.header_start(), start, "{name}");
            let data = file.data_start().unwrap();
            assert_eq!(data, start + layout.local_header(index, 0).len() as u64);
            start = data + size;
        }
        assert_eq!(start, layout.directory_offset);
    }

    #[test]
    fn small_archives_stay_plain() {
        let layout = utc(vec![
            entry("a.bin", 3 * GB, None),
            entry("b.bin", GB - 1000, None),
        ]);
        let directory = layout.directory(&[1, 2]);
        // Just the classic end record: no ZIP64 signature anywhere.
        let end64 = END64_SIGNATURE.to_le_bytes();
        assert!(!directory.windows(4).any(|window| window == end64));
        assert_eq!(
            directory[directory.len() - 22..directory.len() - 18],
            END_SIGNATURE.to_le_bytes()
        );
        let zip = ::zip::ZipArchive::new(Hollow::new(&layout, &[1, 2])).unwrap();
        assert_eq!(zip.len(), 2);
    }

    #[test]
    fn many_entries_use_the_zip64_count() {
        let entries: Vec<Entry> = (0..70_000)
            .map(|n| entry(&format!("{n}.txt"), 0, None))
            .collect();
        let layout = utc(entries);
        let crcs = vec![0u32; 70_000];
        let mut zip = ::zip::ZipArchive::new(Hollow::new(&layout, &crcs)).unwrap();
        assert_eq!(zip.len(), 70_000);
        assert_eq!(zip.by_index(69_999).unwrap().name(), "69999.txt");
    }
}
