//! Drops as phones see them (API v2): the list, which can wait for news
//! (long-polling); the confirmation that a drop was saved; and a whole drop
//! as one archive.

use std::collections::HashMap;
use std::io::{self, Read};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use axum::body::{Body, Bytes};
use axum::extract::rejection::QueryRejection;
use axum::extract::{ConnectInfo, Path as UrlPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{Local, TimeZone};
use futures_util::{Stream, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_util::bytes::BytesMut;

use crate::outbox::{ArchiveSource, DropState, DropView, FileSum, SumCache};
use crate::zip::{Entry, Layout};
use crate::{
    ApiError, BridgeEvent, Caller, DOWNLOAD_BUFFER, Shared, authorize, download_url, link_host,
    mime_for,
};

/// Longest a request for the list may wait for news.
const MAX_WAIT: Duration = Duration::from_secs(30);
/// Most requests waiting for news at once. One more gets its answer at once
/// instead, so a phone only ever asks again sooner.
const MAX_WAITERS: usize = 32;
/// Most of them from one address, so that one phone cannot take every place.
const MAX_WAITERS_PER_ADDRESS: usize = 4;
/// Chunks of an archive read from disk but not yet sent.
const ARCHIVE_QUEUE: usize = 4;

pub(crate) fn add_routes(router: Router<Shared>) -> Router<Shared> {
    router
        .route("/api/v2/drops", get(list))
        .route("/api/v2/drops/{id}/ack", post(confirm))
}

// ---- waiting for news ---------------------------------------------------

/// Requests for the list that are waiting for news right now, by the
/// address they came from.
#[derive(Default)]
pub(crate) struct Waiters {
    by_address: Mutex<HashMap<IpAddr, usize>>,
}

impl Waiters {
    pub fn count(&self) -> usize {
        self.by_address.lock().expect("waiters lock").values().sum()
    }

    /// A place to wait, unless they are all taken.
    fn enter(&self, address: IpAddr) -> Option<Waiting<'_>> {
        let mut by_address = self.by_address.lock().expect("waiters lock");
        let everyone: usize = by_address.values().sum();
        let here = by_address.get(&address).copied().unwrap_or(0);
        if everyone >= MAX_WAITERS || here >= MAX_WAITERS_PER_ADDRESS {
            return None;
        }
        by_address.insert(address, here + 1);
        Some(Waiting {
            waiters: self,
            address,
        })
    }
}

/// A place among the [`Waiters`]. It is given back when this is dropped,
/// which also happens when the phone hangs up while it waits.
struct Waiting<'a> {
    waiters: &'a Waiters,
    address: IpAddr,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let mut by_address = self.waiters.by_address.lock().expect("waiters lock");
        match by_address.get_mut(&self.address) {
            Some(here) if *here > 1 => *here -= 1,
            _ => {
                by_address.remove(&self.address);
            }
        }
    }
}

// ---- the list -----------------------------------------------------------

#[derive(Deserialize)]
struct ListQuery {
    /// `all` (default), `pending` or `done`.
    state: Option<String>,
    /// Seconds to wait for news before answering.
    wait: Option<u64>,
    /// The `cursor` of the answer the phone already has.
    since: Option<u64>,
}

#[derive(Clone, Copy)]
enum Filter {
    All,
    /// Not yet with a phone.
    Pending,
    Done,
}

impl Filter {
    fn parse(value: Option<&str>) -> Result<Self, ApiError> {
        match value {
            None | Some("all") => Ok(Self::All),
            Some("pending") => Ok(Self::Pending),
            Some("done") => Ok(Self::Done),
            Some(_) => Err(ApiError::BadRequest(
                "state harus all, pending, atau done".into(),
            )),
        }
    }

    fn keeps(self, state: DropState) -> bool {
        match self {
            Self::All => true,
            Self::Pending => state != DropState::Done,
            Self::Done => state == DropState::Done,
        }
    }
}

/// `GET /api/v2/drops`: what the PC offers, newest first.
///
/// With `wait`, an answer that would bring nothing new is held back until
/// there is news or the time is up. "New" means: different from the answer
/// whose `cursor` the phone passes as `since`, or, without `since`, a list
/// that is not empty.
async fn list(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    query: Result<Query<ListQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    authorize(&state, &headers, peer)?;
    let Query(query) =
        query.map_err(|_| ApiError::BadRequest("wait dan since harus angka".into()))?;
    let filter = Filter::parse(query.state.as_deref())?;
    let host = link_host(&state, &headers);
    let wait = Duration::from_secs(query.wait.unwrap_or(0)).min(MAX_WAIT);
    let deadline = Instant::now() + wait;
    let place = if wait.is_zero() {
        None
    } else {
        state.waiters.enter(peer.ip())
    };
    let mut news = state.outbox.lock().expect("outbox lock").subscribe();
    loop {
        // Whatever changes after this line ends the wait below.
        news.borrow_and_update();
        let (cursor, drops) = snapshot(&state, &host, filter);
        let fresh = match query.since {
            Some(since) => cursor != since,
            None => !drops.is_empty(),
        };
        if fresh || place.is_none() || Instant::now() >= deadline {
            return Ok(Json(json!({ "cursor": cursor, "drops": drops })));
        }
        let _ = tokio::time::timeout_at(deadline, news.changed()).await;
    }
}

fn snapshot(state: &Shared, host: &str, filter: Filter) -> (u64, Vec<Value>) {
    let mut outbox = state.outbox.lock().expect("outbox lock");
    outbox.purge_expired();
    let drops = outbox
        .views()
        .iter()
        .filter(|view| filter.keeps(view.info.state()))
        .map(|view| describe(view, host))
        .collect();
    (outbox.version(), drops)
}

fn describe(view: &DropView<'_>, host: &str) -> Value {
    let info = &view.info;
    let items: Vec<Value> = view
        .files
        .iter()
        .map(|(key, file)| {
            let mime = mime_for(&file.name);
            json!({
                "name": file.name,
                "size": file.size,
                "type": mime,
                "kind": kind_of(mime),
                // Absolute, usable directly by Shortcuts and Safari.
                "url": download_url(host, key, &file.name),
                "fetched": file.downloads > 0,
            })
        })
        .collect();
    let mut drop = json!({
        "id": info.id,
        "state": info.state().as_str(),
        "age_seconds": info.age.as_secs(),
        "expires_in_seconds": info.expires_in.map(|left| left.as_secs()),
        "size": info.items.iter().map(|item| item.size).sum::<u64>(),
        "items": items,
    });
    // One file is quicker fetched as it is.
    if view.files.len() > 1 {
        drop["zip_url"] = download_url(host, view.archive_key, &archive_name(info.id)).into();
    }
    drop
}

/// What a phone would do with the file: photos and videos go to Photos.
fn kind_of(mime: &str) -> &'static str {
    match mime.split('/').next() {
        Some("image") => "photo",
        Some("video") => "video",
        Some("audio") => "audio",
        _ => "file",
    }
}

fn archive_name(id: u64) -> String {
    format!("kiriman-{id}.zip")
}

// ---- confirmation -------------------------------------------------------

/// `POST /api/v2/drops/{id}/ack`: the phone has saved the drop. The drop is
/// done from then on, however many of its files were downloaded.
async fn confirm(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    UrlPath(id): UrlPath<u64>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let caller = authorize(&state, &headers, peer)?;
    let device = match caller {
        Caller::Device(device) => state.devices.as_ref().and_then(|devices| {
            devices
                .list()
                .into_iter()
                .find(|known| known.id == device)
                .map(|known| known.name)
        }),
        Caller::Shared => None,
    };
    let first = {
        let mut outbox = state.outbox.lock().expect("outbox lock");
        outbox.purge_expired();
        outbox
            .confirm(id, caller, device.clone())
            .ok_or(ApiError::NotFound)?
    };
    // Asking twice is fine (a Shortcut may retry); the PC hears of it once.
    if first {
        state
            .handler
            .on_event(BridgeEvent::DropConfirmed { peer, id, device });
    }
    Ok(Json(json!({ "id": id, "state": DropState::Done.as_str() })))
}

// ---- downloads ----------------------------------------------------------

/// Passes `stream` on and calls `done` once all `length` bytes have gone
/// through, which is when a download counts as fetched: not when it starts,
/// and never if the phone gives up halfway.
pub(crate) fn when_sent<S>(
    stream: S,
    length: u64,
    done: impl FnOnce() + Send + 'static,
) -> impl Stream<Item = io::Result<Bytes>> + Send + 'static
where
    S: Stream<Item = io::Result<Bytes>> + Send + 'static,
{
    futures_util::stream::unfold(
        (Box::pin(stream), 0u64, Some(done)),
        move |(mut stream, mut sent, mut done)| async move {
            let item = stream.next().await?;
            if let Ok(chunk) = &item {
                sent += chunk.len() as u64;
                if sent == length
                    && let Some(done) = done.take()
                {
                    done();
                }
            }
            Some((item, (stream, sent, done)))
        },
    )
}

/// One file of an archive, as it is on disk right now.
struct Prepared {
    name: String,
    path: PathBuf,
    sum: SumCache,
    size: u64,
    modified: Option<SystemTime>,
}

impl Prepared {
    fn stat(source: ArchiveSource) -> io::Result<Self> {
        let meta = std::fs::metadata(&source.path)?;
        if !meta.is_file() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "bukan file"));
        }
        Ok(Self {
            name: source.name,
            path: source.path,
            sum: source.sum,
            size: meta.len(),
            modified: meta.modified().ok(),
        })
    }
}

/// The whole drop `id` as one ZIP archive, not compressed (photos and videos
/// would not shrink) and never written to disk.
///
/// The archive's length is known up front, so the phone can show progress
/// and tell a cut-off download from a finished one. That needs every file's
/// checksum before the file is sent, so each file is read twice: once to
/// sum it, once to send it. The sums run ahead of the sending and are kept
/// for the next archive of the same drop.
pub(crate) async fn archive(
    state: &Shared,
    peer: SocketAddr,
    id: u64,
) -> Result<Response, ApiError> {
    let sources = state
        .outbox
        .lock()
        .expect("outbox lock")
        .archive_sources(id)
        .ok_or(ApiError::NotFound)?;
    let mut files = tokio::task::spawn_blocking(move || {
        sources
            .into_iter()
            .map(Prepared::stat)
            .collect::<io::Result<Vec<_>>>()
    })
    .await
    .map_err(|e| ApiError::Internal(format!("gagal membaca file: {e}")))?
    // A file of the drop is gone from the PC.
    .map_err(|_| ApiError::NotFound)?;
    // Small files first. Nothing can be sent before the first sum is known,
    // and the big files are summed while the small ones are on their way.
    files.sort_by_key(|file| file.size);

    let layout = Layout::new(
        files
            .iter()
            .map(|file| Entry {
                name: file.name.clone(),
                size: file.size,
                modified: file.modified,
            })
            .collect(),
        local_offset,
    );
    let total = layout.total();
    let name = archive_name(id);
    state.handler.on_event(BridgeEvent::DownloadStarted {
        peer,
        name: name.clone(),
        size: total,
    });

    let (sums, sums_ready) = mpsc::channel(files.len().max(1));
    let ahead: Vec<_> = files
        .iter()
        .map(|file| {
            (
                file.path.clone(),
                file.sum.clone(),
                file.size,
                file.modified,
            )
        })
        .collect();
    tokio::spawn(async move {
        for (path, cache, size, modified) in ahead {
            // Nobody is waiting for the archive any more.
            if sums.is_closed() {
                break;
            }
            let sum = checksum(path, cache, size, modified).await;
            let failed = sum.is_err();
            if sums.send(sum).await.is_err() || failed {
                break;
            }
        }
    });

    let (chunks, mut queued) = mpsc::channel(ARCHIVE_QUEUE);
    let writer_state = state.clone();
    tokio::spawn(async move {
        match write_archive(&layout, &files, sums_ready, &chunks).await {
            Ok(()) => {
                let fetched = writer_state
                    .outbox
                    .lock()
                    .expect("outbox lock")
                    .note_archive_download(id);
                if fetched {
                    writer_state
                        .handler
                        .on_event(BridgeEvent::DropFetched { id });
                }
            }
            // Ends the response short of its announced length, which the
            // phone sees as a failed download.
            Err(e) => {
                let _ = chunks.send(Err(e)).await;
            }
        }
    });

    let body = futures_util::stream::poll_fn(move |cx| queued.poll_recv(cx));
    let mut response = Body::from_stream(body).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(total));
    // Not resumable: a second attempt starts over.
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("none"));
    if let Ok(value) = HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    Ok(response)
}

/// Seconds the PC's clock is ahead of UTC at that moment (seconds since
/// 1970), or 0 if that cannot be told.
fn local_offset(unix_seconds: u64) -> i64 {
    i64::try_from(unix_seconds)
        .ok()
        .and_then(|seconds| Local.timestamp_opt(seconds, 0).single())
        .map_or(0, |time| i64::from(time.offset().local_minus_utc()))
}

async fn write_archive(
    layout: &Layout,
    files: &[Prepared],
    mut sums: mpsc::Receiver<io::Result<u32>>,
    out: &mpsc::Sender<io::Result<Bytes>>,
) -> io::Result<()> {
    let mut crcs = Vec::with_capacity(files.len());
    for (index, file) in files.iter().enumerate() {
        let crc = sums
            .recv()
            .await
            .ok_or_else(|| io::Error::other("penghitungan checksum berhenti"))??;
        send(out, layout.local_header(index, crc).into()).await?;
        if let Err(e) = send_file(file, crc, out).await {
            // Whatever was summed is not what is on disk now.
            *file.sum.lock().expect("sum lock") = None;
            return Err(e);
        }
        crcs.push(crc);
    }
    send(out, layout.directory(&crcs).into()).await
}

async fn send(out: &mpsc::Sender<io::Result<Bytes>>, bytes: Bytes) -> io::Result<()> {
    out.send(Ok(bytes))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "unduhan dihentikan"))
}

/// Sends the contents of one file, and fails if they are not the `size`
/// bytes with checksum `crc` that the archive already promised.
async fn send_file(
    file: &Prepared,
    crc: u32,
    out: &mpsc::Sender<io::Result<Bytes>>,
) -> io::Result<()> {
    let mut reader = tokio::fs::File::open(&file.path).await?.take(file.size);
    let mut hasher = crc32fast::Hasher::new();
    let mut sent = 0u64;
    loop {
        let mut chunk = BytesMut::with_capacity(DOWNLOAD_BUFFER);
        if reader.read_buf(&mut chunk).await? == 0 {
            break;
        }
        hasher.update(&chunk);
        sent += chunk.len() as u64;
        send(out, chunk.freeze()).await?;
    }
    if sent != file.size || hasher.finalize() != crc {
        return Err(changed(&file.name));
    }
    Ok(())
}

fn changed(name: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{name} berubah saat dikirim"),
    )
}

/// CRC-32 of a file, from `cache` if the file still has the size and time
/// it had when it was last summed.
async fn checksum(
    path: PathBuf,
    cache: SumCache,
    size: u64,
    modified: Option<SystemTime>,
) -> io::Result<u32> {
    let known = *cache.lock().expect("sum lock");
    if let Some(sum) = known
        && sum.size == size
        && sum.modified == modified
    {
        return Ok(sum.crc);
    }
    let crc = tokio::task::spawn_blocking(move || crc_of(&path, size))
        .await
        .map_err(io::Error::other)??;
    *cache.lock().expect("sum lock") = Some(FileSum {
        crc,
        size,
        modified,
    });
    Ok(crc)
}

fn crc_of(path: &Path, size: u64) -> io::Result<u32> {
    let mut file = std::fs::File::open(path)?.take(size);
    let mut hasher = crc32fast::Hasher::new();
    let mut buffer = vec![0u8; DOWNLOAD_BUFFER];
    let mut read = 0u64;
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
        read += n as u64;
    }
    if read != size {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        return Err(changed(&name));
    }
    Ok(hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_follow_the_media_type() {
        assert_eq!(kind_of(mime_for("a.JPG")), "photo");
        assert_eq!(kind_of(mime_for("a.heic")), "photo");
        assert_eq!(kind_of(mime_for("a.mov")), "video");
        assert_eq!(kind_of(mime_for("a.m4a")), "audio");
        assert_eq!(kind_of(mime_for("a.pdf")), "file");
        assert_eq!(kind_of(mime_for("tanpa-akhiran")), "file");
    }

    #[test]
    fn filters() {
        assert!(Filter::parse(Some("semua")).is_err());
        let pending = Filter::parse(Some("pending")).unwrap();
        assert!(pending.keeps(DropState::Pending));
        assert!(pending.keeps(DropState::Partial));
        assert!(!pending.keeps(DropState::Done));
        let done = Filter::parse(Some("done")).unwrap();
        assert!(done.keeps(DropState::Done) && !done.keeps(DropState::Partial));
        let all = Filter::parse(None).unwrap();
        assert!(all.keeps(DropState::Pending) && all.keeps(DropState::Done));
    }

    #[test]
    fn places_to_wait_are_limited_and_given_back() {
        let waiters = Waiters::default();
        let address = |last: u8| IpAddr::from([192, 0, 2, last]);

        // One address gets only so many.
        let mut held: Vec<Waiting<'_>> = (0..MAX_WAITERS_PER_ADDRESS)
            .map(|_| waiters.enter(address(1)).unwrap())
            .collect();
        assert!(waiters.enter(address(1)).is_none());
        assert_eq!(waiters.count(), MAX_WAITERS_PER_ADDRESS);
        // Others are not held up by it, until every place is taken.
        let mut other = 2;
        while waiters.count() < MAX_WAITERS {
            match waiters.enter(address(other)) {
                Some(place) => held.push(place),
                None => other += 1,
            }
        }
        assert!(waiters.enter(address(200)).is_none());
        // Being refused leaves no trace of the address.
        assert_eq!(
            waiters.by_address.lock().unwrap().len(),
            MAX_WAITERS / MAX_WAITERS_PER_ADDRESS
        );

        // A place given back can be taken again.
        held.pop();
        assert_eq!(waiters.count(), MAX_WAITERS - 1);
        held.push(waiters.enter(address(200)).unwrap());
        assert!(waiters.enter(address(201)).is_none());
        held.clear();
        assert_eq!(waiters.count(), 0);
        assert!(waiters.by_address.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn completion_fires_once_all_bytes_went_through() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU32, Ordering};

        let chunks = |parts: &[&'static [u8]]| {
            futures_util::stream::iter(
                parts
                    .iter()
                    .map(|part| Ok(Bytes::from_static(part)))
                    .collect::<Vec<io::Result<Bytes>>>(),
            )
        };
        let fired = Arc::new(AtomicU32::new(0));
        let count = |fired: &Arc<AtomicU32>| {
            let fired = fired.clone();
            move || {
                fired.fetch_add(1, Ordering::SeqCst);
            }
        };

        // All six bytes: fires with the last chunk.
        let mut whole = Box::pin(when_sent(chunks(&[b"abc", b"def"]), 6, count(&fired)));
        assert_eq!(whole.next().await.unwrap().unwrap(), "abc");
        assert_eq!(fired.load(Ordering::SeqCst), 0);
        assert_eq!(whole.next().await.unwrap().unwrap(), "def");
        assert_eq!(fired.load(Ordering::SeqCst), 1);
        assert!(whole.next().await.is_none());
        assert_eq!(fired.load(Ordering::SeqCst), 1);

        // Cut short: never fires.
        let short: Vec<_> = when_sent(chunks(&[b"abc"]), 6, count(&fired))
            .collect()
            .await;
        assert_eq!(short.len(), 1);
        assert_eq!(fired.load(Ordering::SeqCst), 1);
    }
}
