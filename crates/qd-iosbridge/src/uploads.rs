//! Resumable uploads (`/api/v2/uploads`).
//!
//! A phone announces a file (name, size) and then sends it in chunks, each
//! with `PATCH` at an explicit `Upload-Offset`. When the connection drops
//! (Safari is suspended, Wi-Fi roams, the PC restarts) it asks where to
//! continue with `HEAD` and carries on from there.
//!
//! State lives in `.quickdrop-partial/` inside the download folder, so the
//! finished file can be moved into place without copying:
//! - `<id>.part` holds the bytes received so far;
//! - `<id>.json` holds what is known about the upload, including how many
//!   bytes are *committed* (synced to disk). After a restart the part file is
//!   cut back to that length, so a half-written tail is never trusted.
//!
//! Only one request writes to an upload at a time. A newer request for the
//! same upload takes over from an older one: a phone that comes back after a
//! stalled connection must not have to wait for the PC to notice the stall.
//!
//! A finished upload is remembered (in memory) for a while, so a phone that
//! missed the final answer can still learn that the file arrived. After a
//! restart it sends the file again, and duplicate detection keeps that from
//! making a second copy.
//!
//! Each answer carries the CRC-32 of the bytes received so far. A browser
//! that reloaded its page has lost the file and must be given it again, and
//! iOS may then present the same video under another name and date. With the
//! CRC the page can tell by content whether it was handed the same file.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path as UrlPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use futures_util::StreamExt;
use qd_security::{FinishOptions, FinishedFile, sanitize_file_name};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::OwnedMutexGuard;
use tracing::warn;

use super::{
    ApiError, BridgeEvent, Caller, MAX_UPLOAD, Shared, UploadRequest, WRITE_BATCH, authorize,
    check_space, confirm, join_error, modified_time, report_saved,
};

/// Folder inside the download folder that holds unfinished uploads.
pub const PARTIAL_DIR: &str = ".quickdrop-partial";
/// Chunk size suggested to clients.
pub const CHUNK_SIZE: u64 = 8 * 1024 * 1024;
/// Unfinished uploads kept at once, for all devices together.
pub const MAX_ACTIVE: usize = 64;
/// Unfinished uploads one device may have. Starting another drops its
/// least recently used one.
pub const MAX_ACTIVE_PER_DEVICE: usize = 16;
/// An unfinished upload nobody touched for this long is deleted.
pub const IDLE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a finished upload is remembered.
const DONE_TTL: Duration = Duration::from_secs(60 * 60);
const MAX_DONE: usize = 256;
/// How long a request waits for an older request on the same upload to stop.
const TAKEOVER_WAIT: Duration = Duration::from_secs(5);
/// How often a waiting writer checks whether it was taken over.
const POLL: Duration = Duration::from_millis(250);
/// A chunk that sends nothing for this long is treated as disconnected.
const STALL_TIMEOUT: Duration = Duration::from_secs(60);
/// 2: added `crc32`.
const META_VERSION: u32 = 2;

const UPLOAD_OFFSET: &str = "upload-offset";
const UPLOAD_LENGTH: &str = "upload-length";
const UPLOAD_COMPLETE: &str = "upload-complete";

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn new_id() -> String {
    let mut bytes = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn is_valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The CRC-32 (as in zip files) of bytes whose CRC is `crc` followed by `data`.
fn extend_crc32(crc: u32, data: &[u8]) -> u32 {
    let mut hasher = crc32fast::Hasher::new_with_initial(crc);
    hasher.update(data);
    hasher.finalize()
}

/// The result of a finished upload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Finished {
    name: String,
    bytes: u64,
    duplicate: bool,
}

/// What is kept on disk about an upload.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Meta {
    version: u32,
    name: String,
    size: u64,
    #[serde(default)]
    modified_ms: Option<u64>,
    owner: Caller,
    created_unix: u64,
    /// When a chunk last arrived.
    active_unix: u64,
    /// Bytes known to be safely on disk.
    committed: u64,
    /// CRC-32 of those bytes.
    crc32: u32,
}

fn write_meta(path: &Path, meta: &Meta) -> io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    fs::write(
        &tmp,
        serde_json::to_vec_pretty(meta).map_err(io::Error::other)?,
    )?;
    fs::rename(&tmp, path)
}

/// The part of an upload that only the request holding the lock may touch.
struct Session {
    meta: Meta,
    /// Open part file, positioned at its end.
    file: Option<File>,
    /// Set once the file is in the download folder. Kept in memory only: a
    /// phone that asks after a restart sends the file again, and duplicate
    /// detection keeps that from making a second copy.
    finished: Option<Finished>,
    /// Bytes written since the last commit.
    pending: u64,
    /// CRC-32 of everything up to [`Session::offset`].
    crc32: u32,
    /// The upload was cancelled or expired while this request waited.
    gone: bool,
}

impl Session {
    fn new(meta: Meta) -> Self {
        Self {
            crc32: meta.crc32,
            meta,
            file: None,
            finished: None,
            pending: 0,
            gone: false,
        }
    }

    fn offset(&self) -> u64 {
        self.meta.committed + self.pending
    }

    /// Opens the part file and cuts it back to the committed length. If the
    /// file was removed or shortened behind our back, the upload starts over.
    fn prepare(&mut self, part: &Path) -> io::Result<()> {
        if self.file.is_some() || self.finished.is_some() {
            return Ok(());
        }
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(false);
        let mut file = match options.open(part) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if let Some(parent) = part.parent() {
                    fs::create_dir_all(parent)?;
                }
                options.open(part)?
            }
            opened => opened?,
        };
        if file.metadata()?.len() < self.meta.committed {
            self.meta.committed = 0;
            self.meta.crc32 = 0;
        }
        file.set_len(self.meta.committed)?;
        file.seek(SeekFrom::Start(self.meta.committed))?;
        self.file = Some(file);
        self.pending = 0;
        self.crc32 = self.meta.crc32;
        Ok(())
    }

    /// Appends to the part file. After an error, everything since the last
    /// commit is forgotten: a failed write leaves the tail in an unknown
    /// state.
    fn append(&mut self, part: &Path, data: &[u8]) -> io::Result<()> {
        let result = self.prepare(part).and_then(|()| {
            let file = self.file.as_mut().expect("prepared");
            file.write_all(data)
        });
        match result {
            Ok(()) => {
                self.pending += data.len() as u64;
                self.crc32 = extend_crc32(self.crc32, data);
                Ok(())
            }
            Err(e) => {
                self.rollback();
                Err(e)
            }
        }
    }

    fn rollback(&mut self) {
        self.file = None;
        self.pending = 0;
        self.crc32 = self.meta.crc32;
    }

    /// Syncs what was written and records it as committed.
    fn commit(&mut self, meta_path: &Path) -> io::Result<()> {
        if self.pending > 0 {
            let synced = match &self.file {
                Some(file) => file.sync_data(),
                None => Ok(()),
            };
            if let Err(e) = synced {
                self.rollback();
                return Err(e);
            }
            self.meta.committed += self.pending;
            self.meta.crc32 = self.crc32;
            self.pending = 0;
        }
        self.meta.active_unix = unix_now();
        write_meta(meta_path, &self.meta)
    }

    /// Moves the complete part file into the download folder.
    fn finish(
        &mut self,
        part: &Path,
        meta_path: &Path,
        download_dir: &Path,
    ) -> io::Result<FinishedFile> {
        self.file = None;
        let options = FinishOptions {
            modified: self.meta.modified_ms.and_then(modified_time),
            skip_duplicate: true,
        };
        let placed = qd_security::place_file(part, download_dir, &self.meta.name, options)?;
        self.finished = Some(Finished {
            name: placed
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            bytes: self.meta.size,
            duplicate: placed.duplicate,
        });
        self.meta.active_unix = unix_now();
        // The record has done its job; what is left is the result, in memory.
        let _ = fs::remove_file(meta_path);
        Ok(placed)
    }
}

/// One resumable upload.
pub(crate) struct Upload {
    id: String,
    owner: Caller,
    name: String,
    size: u64,
    /// When the upload was started, if that was during this run.
    started: Option<Instant>,
    part: PathBuf,
    meta_path: PathBuf,
    /// Raised by each request that wants to write; an older writer stops
    /// when it sees a newer number.
    generation: AtomicU64,
    // Copies of session fields, readable without the lock.
    committed: AtomicU64,
    active_unix: AtomicU64,
    done: AtomicBool,
    session: Arc<tokio::sync::Mutex<Session>>,
}

impl Upload {
    fn new(dir: &Path, id: String, meta: Meta, fresh: bool) -> Self {
        Self {
            part: dir.join(format!("{id}.part")),
            meta_path: dir.join(format!("{id}.json")),
            id,
            owner: meta.owner,
            name: meta.name.clone(),
            size: meta.size,
            started: fresh.then(Instant::now),
            generation: AtomicU64::new(0),
            committed: AtomicU64::new(meta.committed),
            active_unix: AtomicU64::new(meta.active_unix),
            done: AtomicBool::new(false),
            session: Arc::new(tokio::sync::Mutex::new(Session::new(meta))),
        }
    }

    fn is_done(&self) -> bool {
        self.done.load(Ordering::Relaxed)
    }

    fn last_active(&self) -> u64 {
        self.active_unix.load(Ordering::Relaxed)
    }

    fn remaining(&self) -> u64 {
        if self.is_done() {
            0
        } else {
            self.size
                .saturating_sub(self.committed.load(Ordering::Relaxed))
        }
    }

    fn expired(&self, now: u64) -> bool {
        let ttl = if self.is_done() { DONE_TTL } else { IDLE_TTL };
        now.saturating_sub(self.last_active()) >= ttl.as_secs()
    }

    fn mirror(&self, session: &Session) {
        self.committed
            .store(session.meta.committed, Ordering::Relaxed);
        self.active_unix
            .store(session.meta.active_unix, Ordering::Relaxed);
        self.done
            .store(session.finished.is_some(), Ordering::Relaxed);
    }

    /// Tells any request writing to this upload to stop, then waits for it.
    /// Returns this request's generation and the session.
    async fn take_over(&self) -> Result<(u64, OwnedMutexGuard<Session>), ApiError> {
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let session = tokio::time::timeout(TAKEOVER_WAIT, self.session.clone().lock_owned())
            .await
            .map_err(|_| ApiError::Busy)?;
        if session.gone {
            return Err(ApiError::NotFound);
        }
        Ok((generation, session))
    }

    /// Deletes the upload's files. Only call while holding the session.
    fn delete_files(&self, session: &mut Session) {
        session.file = None;
        session.gone = true;
        let _ = fs::remove_file(&self.part);
        let _ = fs::remove_file(&self.meta_path);
        let _ = fs::remove_file(self.meta_path.with_extension("json.tmp"));
    }
}

/// Why an upload could not be started.
#[derive(Debug)]
pub(crate) enum CreateError {
    TooMany,
    Io(io::Error),
}

/// All resumable uploads of a bridge.
pub(crate) struct UploadStore {
    dir: PathBuf,
    uploads: Mutex<HashMap<String, Arc<Upload>>>,
    /// Held while the folder is created and filled, and while it is removed
    /// when empty, so a cleanup cannot take it away under a new upload.
    folder: Mutex<()>,
}

impl UploadStore {
    /// Picks up the uploads left in `download_dir` by an earlier run.
    /// Unreadable or expired ones are deleted; nothing here is fatal.
    pub(crate) fn open(download_dir: &Path) -> Self {
        let dir = download_dir.join(PARTIAL_DIR);
        let mut uploads = HashMap::new();
        let now = unix_now();
        let entries: Vec<PathBuf> = fs::read_dir(&dir)
            .map(|entries| entries.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        for path in &entries {
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let id = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let meta = fs::read(path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Meta>(&bytes).ok())
                .filter(|meta| {
                    is_valid_id(&id)
                        && meta.version == META_VERSION
                        && meta.committed <= meta.size
                        && meta.size <= MAX_UPLOAD
                });
            let Some(mut meta) = meta else {
                warn!("catatan unggahan {} tidak terbaca, dihapus", path.display());
                let _ = fs::remove_file(path);
                continue;
            };
            // Never trust a stored name blindly.
            meta.name = sanitize_file_name(&meta.name);
            let upload = Upload::new(&dir, id.clone(), meta, false);
            if upload.expired(now) {
                let _ = fs::remove_file(path);
                let _ = fs::remove_file(&upload.part);
            } else {
                uploads.insert(id, Arc::new(upload));
            }
        }
        // Part files without a readable record, and leftovers of interrupted
        // record writes.
        for path in &entries {
            let known = path
                .file_stem()
                .is_some_and(|stem| uploads.contains_key(&*stem.to_string_lossy()));
            let is_part = path.extension().is_some_and(|e| e == "part");
            let is_tmp = path.extension().is_some_and(|e| e == "tmp");
            if is_tmp || (is_part && !known) {
                let _ = fs::remove_file(path);
            }
        }
        let store = Self {
            dir,
            uploads: Mutex::new(uploads),
            folder: Mutex::new(()),
        };
        store.remove_dir_if_empty();
        store
    }

    fn remove_dir_if_empty(&self) {
        let _folder = self.folder.lock().expect("folder lock");
        // Fails, harmlessly, while anything is left in it.
        let _ = fs::remove_dir(&self.dir);
    }

    fn all(&self) -> Vec<Arc<Upload>> {
        self.uploads
            .lock()
            .expect("uploads lock")
            .values()
            .cloned()
            .collect()
    }

    /// The upload `id`, if `owner` started it.
    pub(crate) fn get(&self, id: &str, owner: Caller) -> Option<Arc<Upload>> {
        self.uploads
            .lock()
            .expect("uploads lock")
            .get(id)
            .filter(|upload| upload.owner == owner)
            .cloned()
    }

    /// Bytes that unfinished uploads still expect to receive.
    pub(crate) fn reserved(&self) -> u64 {
        self.all()
            .iter()
            .fold(0u64, |sum, upload| sum.saturating_add(upload.remaining()))
    }

    /// Number of unfinished uploads.
    pub(crate) fn active(&self) -> usize {
        self.all().iter().filter(|u| !u.is_done()).count()
    }

    /// Removes `upload` if no request is using it. Returns whether it went.
    fn discard_if_idle(&self, upload: &Arc<Upload>) -> bool {
        let Ok(mut session) = upload.session.try_lock() else {
            return false;
        };
        upload.delete_files(&mut session);
        self.forget(&upload.id);
        true
    }

    /// Deletes uploads that were idle for too long and forgets old results.
    pub(crate) fn purge(&self) {
        let now = unix_now();
        let all = self.all();
        let mut done: Vec<&Arc<Upload>> = Vec::new();
        for upload in &all {
            if upload.expired(now) {
                self.discard_if_idle(upload);
            } else if upload.is_done() {
                done.push(upload);
            }
        }
        if done.len() > MAX_DONE {
            done.sort_by_key(|upload| upload.last_active());
            for upload in &done[..done.len() - MAX_DONE] {
                self.discard_if_idle(upload);
            }
        }
        self.remove_dir_if_empty();
    }

    /// Starts an upload of `size` bytes named `raw_name`.
    pub(crate) fn create(
        &self,
        owner: Caller,
        raw_name: &str,
        size: u64,
        modified_ms: Option<u64>,
    ) -> Result<Arc<Upload>, CreateError> {
        self.purge();
        // A device at its limit gives up the upload it left alone longest.
        let mut own: Vec<Arc<Upload>> = self
            .all()
            .into_iter()
            .filter(|u| u.owner == owner && !u.is_done())
            .collect();
        if own.len() >= MAX_ACTIVE_PER_DEVICE {
            own.sort_by_key(|u| u.last_active());
            if !own.iter().any(|u| self.discard_if_idle(u)) {
                return Err(CreateError::TooMany);
            }
        }
        if self.active() >= MAX_ACTIVE {
            return Err(CreateError::TooMany);
        }

        let now = unix_now();
        let meta = Meta {
            version: META_VERSION,
            name: sanitize_file_name(raw_name),
            size,
            modified_ms,
            owner,
            created_unix: now,
            active_unix: now,
            committed: 0,
            crc32: 0,
        };
        let folder = self.folder.lock().expect("folder lock");
        fs::create_dir_all(&self.dir).map_err(CreateError::Io)?;
        let upload = Upload::new(&self.dir, new_id(), meta.clone(), true);
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&upload.part)
            .map_err(CreateError::Io)?;
        if let Err(e) = write_meta(&upload.meta_path, &meta) {
            let _ = fs::remove_file(&upload.part);
            return Err(CreateError::Io(e));
        }
        drop(folder);
        let upload = Arc::new(upload);
        self.uploads
            .lock()
            .expect("uploads lock")
            .insert(upload.id.clone(), upload.clone());
        Ok(upload)
    }

    fn forget(&self, id: &str) {
        self.uploads.lock().expect("uploads lock").remove(id);
    }
}

// ---- HTTP ---------------------------------------------------------------

pub(crate) fn add_routes(router: Router<Shared>) -> Router<Shared> {
    router
        .route(
            "/api/v2/uploads",
            post(create).layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route(
            "/api/v2/uploads/{id}",
            // GET also serves HEAD.
            axum::routing::get(status).patch(chunk).delete(cancel),
        )
}

#[derive(Deserialize)]
struct CreateRequest {
    name: String,
    size: u64,
    /// When the file was last modified, in milliseconds since 1970
    /// (`File.lastModified` in browsers).
    #[serde(default)]
    modified: Option<u64>,
}

fn offset_headers(response: &mut Response, offset: u64, size: u64, complete: bool) {
    let headers = response.headers_mut();
    headers.insert(UPLOAD_OFFSET, HeaderValue::from(offset));
    headers.insert(UPLOAD_LENGTH, HeaderValue::from(size));
    if complete {
        headers.insert(UPLOAD_COMPLETE, HeaderValue::from_static("1"));
    }
}

/// Where an upload stands: how many bytes the PC has, their CRC-32, and the
/// saved file once it is complete.
fn state_response(session: &Session) -> Response {
    let (offset, size) = (session.offset(), session.meta.size);
    let mut body = json!({
        "offset": offset,
        "size": size,
        "crc32": session.crc32,
        "done": session.finished.is_some(),
    });
    if let Some(finished) = &session.finished {
        body["file"] = json!(finished);
    }
    let mut response = Json(body).into_response();
    offset_headers(&mut response, offset, size, session.finished.is_some());
    response
}

/// `POST /api/v2/uploads`: announces a file and gets an upload id.
async fn create(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(request): Json<CreateRequest>,
) -> Result<Response, ApiError> {
    let caller = authorize(&state, &headers, peer)?;
    if request.size > MAX_UPLOAD {
        return Err(ApiError::TooLarge);
    }
    if request.name.trim().is_empty() {
        return Err(ApiError::BadRequest("nama file kosong".into()));
    }
    check_space(&state, request.size)?;
    confirm(
        &state,
        UploadRequest {
            peer,
            description: request.name.clone(),
            size: Some(request.size),
        },
    )
    .await?;

    let task_state = state.clone();
    let upload = tokio::task::spawn_blocking(move || {
        task_state
            .uploads
            .create(caller, &request.name, request.size, request.modified)
    })
    .await
    .map_err(join_error)?
    .map_err(|e| match e {
        CreateError::TooMany => ApiError::TooManyUploads,
        CreateError::Io(e) => ApiError::from_io("gagal menyiapkan unggahan", &e),
    })?;

    state.handler.on_event(BridgeEvent::UploadStarted {
        peer,
        name: upload.name.clone(),
        size: Some(upload.size),
    });
    let body = json!({
        "id": upload.id,
        "name": upload.name,
        "offset": 0,
        "size": upload.size,
        "chunk_size": CHUNK_SIZE,
        "expires_in_seconds": IDLE_TTL.as_secs(),
    });
    let mut response = (StatusCode::CREATED, Json(body)).into_response();
    if let Ok(location) = HeaderValue::from_str(&format!("/api/v2/uploads/{}", upload.id)) {
        response.headers_mut().insert(header::LOCATION, location);
    }
    Ok(response)
}

fn find(state: &Shared, id: &str, caller: Caller) -> Result<Arc<Upload>, ApiError> {
    // Uploads of other devices look the same as unknown ones.
    state.uploads.get(id, caller).ok_or(ApiError::NotFound)
}

/// Runs `work` on the session off the async threads.
async fn with_session<T: Send + 'static>(
    mut session: OwnedMutexGuard<Session>,
    work: impl FnOnce(&mut Session) -> T + Send + 'static,
) -> Result<(OwnedMutexGuard<Session>, T), ApiError> {
    tokio::task::spawn_blocking(move || {
        let result = work(&mut session);
        (session, result)
    })
    .await
    .map_err(join_error)
}

/// `HEAD` (or `GET`) `/api/v2/uploads/{id}`: how many bytes the PC has and,
/// in the body, their CRC-32. Stops a request that is still writing to this
/// upload first, so the answer is final.
async fn status(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let caller = authorize(&state, &headers, peer)?;
    let upload = find(&state, &id, caller)?;
    let (_, session) = upload.take_over().await?;
    let part = upload.part.clone();
    let (session, prepared) = with_session(session, move |s| s.prepare(&part)).await?;
    prepared.map_err(|e| ApiError::from_io("gagal membuka unggahan", &e))?;
    upload.mirror(&session);
    Ok(state_response(&session))
}

/// `DELETE /api/v2/uploads/{id}`: abandons an upload.
async fn cancel(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let caller = authorize(&state, &headers, peer)?;
    let upload = find(&state, &id, caller)?;
    let (_, session) = upload.take_over().await?;
    let was_finished = session.finished.is_some();
    state.uploads.forget(&id);
    let files = upload.clone();
    with_session(session, move |s| files.delete_files(s)).await?;
    state.uploads.remove_dir_if_empty();
    if !was_finished {
        state.handler.on_event(BridgeEvent::UploadFailed {
            peer,
            name: upload.name.clone(),
            error: "dibatalkan dari perangkat pengirim".to_string(),
        });
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `PATCH /api/v2/uploads/{id}` with `Upload-Offset`: appends one chunk.
///
/// 200 with `done: false` = chunk stored; 200 with `done: true` = file
/// complete; 409 = wrong offset (the right one is in `Upload-Offset`).
async fn chunk(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let caller = authorize(&state, &headers, peer)?;
    let upload = find(&state, &id, caller)?;
    let claimed: u64 = headers
        .get(UPLOAD_OFFSET)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse().ok())
        .ok_or_else(|| ApiError::BadRequest("header Upload-Offset wajib".into()))?;
    let (generation, session) = upload.take_over().await?;
    if let Some(finished) = &session.finished {
        // The phone missed the final answer and sends the last chunk again.
        return if claimed == finished.bytes {
            Ok(state_response(&session))
        } else {
            Err(ApiError::OffsetMismatch {
                offset: finished.bytes,
                size: finished.bytes,
            })
        };
    }
    let part = upload.part.clone();
    let (session, prepared) = with_session(session, move |s| s.prepare(&part)).await?;
    prepared.map_err(|e| ApiError::from_io("gagal membuka unggahan", &e))?;
    upload.mirror(&session);
    if claimed != session.offset() {
        return Err(ApiError::OffsetMismatch {
            offset: session.offset(),
            size: upload.size,
        });
    }
    // Detached on purpose: when the phone drops the connection (screen
    // locked, app switched), hyper drops this handler. The task still stores
    // the bytes that arrived, so the upload resumes from there.
    let job = WriteJob {
        state: state.clone(),
        upload,
        generation,
        peer,
        headers,
    };
    tokio::spawn(job.run(session, body))
        .await
        .map_err(join_error)?
}

struct WriteJob {
    state: Shared,
    upload: Arc<Upload>,
    generation: u64,
    peer: SocketAddr,
    headers: HeaderMap,
}

impl WriteJob {
    fn superseded(&self) -> bool {
        self.upload.generation.load(Ordering::SeqCst) != self.generation
    }

    async fn append(
        &self,
        session: OwnedMutexGuard<Session>,
        buffer: &mut Vec<u8>,
    ) -> Result<(OwnedMutexGuard<Session>, io::Result<()>), ApiError> {
        let part = self.upload.part.clone();
        let mut data = std::mem::take(buffer);
        let (session, (data, result)) = with_session(session, move |s| {
            let result = s.append(&part, &data);
            data.clear();
            (data, result)
        })
        .await?;
        *buffer = data;
        Ok((session, result))
    }

    async fn run(
        self,
        mut session: OwnedMutexGuard<Session>,
        body: Body,
    ) -> Result<Response, ApiError> {
        let upload = &self.upload;
        let room = upload.size - session.offset();
        let mut received = 0u64;
        let mut buffer = Vec::with_capacity(WRITE_BATCH);
        let mut failure: Option<ApiError> = None;
        let mut disk_failed = false;
        let mut last_data = Instant::now();
        let mut stream = body.into_data_stream();
        loop {
            if self.superseded() {
                failure = Some(ApiError::Busy);
                break;
            }
            let bytes = match tokio::time::timeout(POLL, stream.next()).await {
                Err(_) if last_data.elapsed() >= STALL_TIMEOUT => {
                    failure = Some(ApiError::BadRequest("chunk berhenti mengalir".into()));
                    break;
                }
                Err(_) => continue,
                Ok(None) => break,
                Ok(Some(Err(e))) => {
                    failure = Some(ApiError::BadRequest(format!("chunk terputus: {e}")));
                    break;
                }
                Ok(Some(Ok(bytes))) => bytes,
            };
            last_data = Instant::now();
            received += bytes.len() as u64;
            if received > room {
                failure = Some(ApiError::TooLarge);
                break;
            }
            buffer.extend_from_slice(&bytes);
            if buffer.len() >= WRITE_BATCH {
                let (returned, result) = self.append(session, &mut buffer).await?;
                session = returned;
                if let Err(e) = result {
                    failure = Some(ApiError::from_io("gagal menulis ke disk", &e));
                    disk_failed = true;
                    break;
                }
            }
        }
        // Keep whatever arrived before the connection dropped.
        if !disk_failed && !buffer.is_empty() {
            let (returned, result) = self.append(session, &mut buffer).await?;
            session = returned;
            if let Err(e) = result {
                failure.get_or_insert(ApiError::from_io("gagal menulis ke disk", &e));
            }
        }
        let meta_path = upload.meta_path.clone();
        let (returned, committed) = with_session(session, move |s| s.commit(&meta_path)).await?;
        session = returned;
        upload.mirror(&session);
        if let Err(e) = committed {
            // The bytes are either synced or forgotten; the phone asks again.
            warn!("gagal mencatat kemajuan unggahan: {e}");
            failure.get_or_insert(ApiError::from_io("gagal menulis ke disk", &e));
        }
        if let Some(failure) = failure {
            return Err(failure);
        }
        if session.offset() < upload.size {
            return Ok(state_response(&session));
        }

        let (part, meta_path) = (upload.part.clone(), upload.meta_path.clone());
        let download_dir = self.state.config.download_dir.clone();
        let (session, placed) =
            with_session(session, move |s| s.finish(&part, &meta_path, &download_dir)).await?;
        upload.mirror(&session);
        let placed = placed.map_err(|e| {
            self.state.handler.on_event(BridgeEvent::UploadFailed {
                peer: self.peer,
                name: upload.name.clone(),
                error: e.to_string(),
            });
            ApiError::from_io("gagal menyimpan file", &e)
        })?;
        let response = state_response(&session);
        self.state.uploads.remove_dir_if_empty();
        drop(session);
        // Unknown (reported as 0) for an upload that an earlier run began.
        let seconds = upload
            .started
            .map_or(0.0, |started| started.elapsed().as_secs_f64());
        report_saved(
            &self.state,
            self.peer,
            placed,
            upload.size,
            seconds,
            "resumable",
            &self.headers,
        )
        .await;
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(name: &str, size: u64) -> Meta {
        Meta {
            version: META_VERSION,
            name: name.to_string(),
            size,
            modified_ms: None,
            owner: Caller::Device(7),
            created_unix: unix_now(),
            active_unix: unix_now(),
            committed: 0,
            crc32: 0,
        }
    }

    #[test]
    fn ids_are_long_lowercase_hex() {
        let id = new_id();
        assert!(is_valid_id(&id), "{id}");
        assert_ne!(id, new_id());
        assert!(!is_valid_id("../../etc/passwd"));
        assert!(!is_valid_id(&"A".repeat(32)));
        assert!(!is_valid_id(&id[..31]));
    }

    #[test]
    fn uncommitted_bytes_are_cut_off_when_the_file_is_reopened() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("a.part");
        let meta_path = dir.path().join("a.json");
        File::create(&part).unwrap();

        let mut first = Session::new(meta("a.bin", 10));
        assert_eq!(first.crc32, crc32fast::hash(b""));
        first.append(&part, b"abcd").unwrap();
        first.commit(&meta_path).unwrap();
        first.append(&part, b"efg").unwrap();
        assert_eq!(first.offset(), 7);
        assert_eq!(first.crc32, crc32fast::hash(b"abcdefg"));
        // The process dies here: "efg" was written but never committed.
        drop(first);
        assert_eq!(fs::read(&part).unwrap(), b"abcdefg");

        let stored: Meta = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
        assert_eq!(stored.committed, 4);
        let mut second = Session::new(stored);
        second.prepare(&part).unwrap();
        assert_eq!(second.offset(), 4);
        assert_eq!(second.crc32, crc32fast::hash(b"abcd"));
        assert_eq!(fs::read(&part).unwrap(), b"abcd");
        second.append(&part, b"EFGHIJ").unwrap();
        second.commit(&meta_path).unwrap();
        assert_eq!(second.crc32, crc32fast::hash(b"abcdEFGHIJ"));
        assert_eq!(fs::read(&part).unwrap(), b"abcdEFGHIJ");
    }

    #[test]
    fn a_failed_write_forgets_everything_since_the_last_commit() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("a.part");
        let meta_path = dir.path().join("a.json");
        File::create(&part).unwrap();

        let mut session = Session::new(meta("a.bin", 10));
        session.append(&part, b"abcd").unwrap();
        session.commit(&meta_path).unwrap();
        session.append(&part, b"efg").unwrap();
        // A handle that cannot be written to stands in for a failing disk.
        session.file = Some(File::open(&part).unwrap());
        assert!(session.append(&part, b"hij").is_err());
        assert_eq!(session.offset(), 4);
        assert_eq!(session.crc32, crc32fast::hash(b"abcd"));

        session.append(&part, b"EFGHIJ").unwrap();
        assert_eq!(session.crc32, crc32fast::hash(b"abcdEFGHIJ"));
        assert_eq!(fs::read(&part).unwrap(), b"abcdEFGHIJ");
    }

    #[test]
    fn a_removed_or_shortened_part_file_restarts_the_upload() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("sub").join("a.part");
        for left in [None, Some(b"hil".as_slice())] {
            if let Some(left) = left {
                fs::write(&part, left).unwrap();
            }
            let mut stored = meta("a.bin", 10);
            stored.committed = 6;
            stored.crc32 = crc32fast::hash(b"hilang");
            let mut session = Session::new(stored);
            session.prepare(&part).unwrap();
            assert_eq!(session.offset(), 0);
            assert_eq!(session.crc32, crc32fast::hash(b""));
            assert_eq!(fs::read(&part).unwrap(), b"");
        }
    }

    #[test]
    fn store_reloads_valid_uploads_and_cleans_up_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let store = UploadStore::open(dir.path());
        let kept = store
            .create(Caller::Device(1), "video.mov", 100, None)
            .unwrap();
        let old = store
            .create(Caller::Device(1), "lama.mov", 100, None)
            .unwrap();
        // Age one upload past its time, and scatter some junk.
        let mut stale: Meta = serde_json::from_slice(&fs::read(&old.meta_path).unwrap()).unwrap();
        stale.active_unix = unix_now() - IDLE_TTL.as_secs() - 1;
        write_meta(&old.meta_path, &stale).unwrap();
        let partial = dir.path().join(PARTIAL_DIR);
        fs::write(partial.join(format!("{}.json", "0".repeat(32))), b"{rusak").unwrap();
        fs::write(partial.join(format!("{}.part", "1".repeat(32))), b"yatim").unwrap();
        fs::write(partial.join("x.json.tmp"), b"sisa").unwrap();
        drop(store);

        let store = UploadStore::open(dir.path());
        assert!(store.get(&kept.id, Caller::Device(1)).is_some());
        assert!(store.get(&kept.id, Caller::Device(2)).is_none());
        assert!(store.get(&kept.id, Caller::Shared).is_none());
        assert!(store.get(&old.id, Caller::Device(1)).is_none());
        let mut left: Vec<String> = fs::read_dir(&partial)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [format!("{}.json", kept.id), format!("{}.part", kept.id)]
        );
        assert_eq!(store.reserved(), 100);
    }

    #[test]
    fn a_device_at_its_limit_gives_up_its_oldest_upload() {
        let dir = tempfile::tempdir().unwrap();
        let store = UploadStore::open(dir.path());
        let me = Caller::Device(1);
        let first = store.create(me, "0.bin", 1, None).unwrap();
        first.active_unix.store(unix_now() - 100, Ordering::Relaxed);
        for n in 1..MAX_ACTIVE_PER_DEVICE {
            store.create(me, &format!("{n}.bin"), 1, None).unwrap();
        }
        let other = store
            .create(Caller::Device(2), "lain.bin", 1, None)
            .unwrap();
        assert_eq!(store.active(), MAX_ACTIVE_PER_DEVICE + 1);

        let newest = store.create(me, "baru.bin", 1, None).unwrap();
        assert_eq!(store.active(), MAX_ACTIVE_PER_DEVICE + 1);
        assert!(store.get(&first.id, me).is_none(), "oldest one is dropped");
        assert!(!first.part.exists());
        assert!(store.get(&newest.id, me).is_some());
        assert!(store.get(&other.id, Caller::Device(2)).is_some());
    }

    #[test]
    fn the_partial_folder_disappears_with_its_last_upload() {
        let dir = tempfile::tempdir().unwrap();
        let store = UploadStore::open(dir.path());
        let upload = store.create(Caller::Shared, "a.bin", 1, None).unwrap();
        assert!(dir.path().join(PARTIAL_DIR).is_dir());
        assert!(store.discard_if_idle(&upload));
        store.remove_dir_if_empty();
        assert!(!dir.path().join(PARTIAL_DIR).exists());
    }

    #[test]
    fn cleanup_cannot_remove_the_folder_under_a_new_upload() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(UploadStore::open(dir.path()));
        let stop = Arc::new(AtomicBool::new(false));
        // The bridge's housekeeping, as fast as it can go.
        let cleaner = {
            let (store, stop) = (store.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    store.purge();
                }
            })
        };
        for n in 0..400 {
            let upload = store
                .create(Caller::Shared, &format!("{n}.bin"), 1, None)
                .unwrap_or_else(|e| panic!("upload {n}: {e:?}"));
            assert!(upload.part.exists(), "upload {n} lost its file");
            assert!(store.discard_if_idle(&upload));
        }
        stop.store(true, Ordering::Relaxed);
        cleaner.join().unwrap();
    }
}
