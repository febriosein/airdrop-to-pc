//! API v2 uploads as a phone would use them: resumable uploads that survive
//! dropped connections and restarts, free-space and duplicate handling, file
//! times, the v2 error format and the `Host` check.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use qd_iosbridge::{
    Bridge, BridgeConfig, BridgeEvent, BridgeHandle, BridgeHandler, ConsentFuture, PARTIAL_DIR,
    UPLOAD_CHUNK_SIZE, UploadRequest,
};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use reqwest::{Response, StatusCode};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;

const TOKEN: &str = "test-token-0123456789AB";

struct Recorder {
    events: Mutex<Vec<BridgeEvent>>,
}

impl BridgeHandler for Recorder {
    fn on_event(&self, event: BridgeEvent) {
        self.events.lock().unwrap().push(event);
    }

    fn confirm_upload(&self, _request: UploadRequest) -> ConsentFuture {
        Box::pin(async { true })
    }
}

/// What `HEAD /api/v2/uploads/{id}` said.
#[derive(Debug, PartialEq, Eq)]
struct Seen {
    status: StatusCode,
    offset: u64,
    complete: bool,
}

struct Harness {
    root: PathBuf,
    configure: fn(&mut BridgeConfig),
    addr: SocketAddr,
    token: String,
    client: reqwest::Client,
    recorder: Arc<Recorder>,
    handle: BridgeHandle,
    task: JoinHandle<std::io::Result<()>>,
}

impl Harness {
    async fn start(root: &Path, configure: fn(&mut BridgeConfig)) -> Self {
        let recorder = Arc::new(Recorder {
            events: Mutex::new(Vec::new()),
        });
        let (addr, handle, task) = Self::serve(root, configure, recorder.clone()).await;
        Self {
            root: root.to_path_buf(),
            configure,
            addr,
            token: TOKEN.to_string(),
            client: reqwest::Client::new(),
            recorder,
            handle,
            task,
        }
    }

    async fn serve(
        root: &Path,
        configure: fn(&mut BridgeConfig),
        recorder: Arc<Recorder>,
    ) -> (SocketAddr, BridgeHandle, JoinHandle<std::io::Result<()>>) {
        let mut config = BridgeConfig::new("PC Uji", root.join("masuk"), TOKEN);
        config.bind_addr = "127.0.0.1:0".parse().unwrap();
        config.hostname = None;
        configure(&mut config);
        let bridge = Bridge::bind(config, recorder).await.unwrap();
        let addr = bridge.local_addr().unwrap();
        let handle = bridge.handle();
        (addr, handle, tokio::spawn(bridge.run()))
    }

    /// Stops the bridge and starts a new one on the same folders, as when
    /// the PC or the daemon restarts.
    async fn restart(&mut self) {
        self.task.abort();
        let _ = (&mut self.task).await;
        // Closes the kept-alive connections to the old bridge.
        self.client = reqwest::Client::new();
        let (addr, handle, task) =
            Self::serve(&self.root, self.configure, self.recorder.clone()).await;
        self.addr = addr;
        self.handle = handle;
        self.task = task;
    }

    fn inbox(&self) -> PathBuf {
        self.root.join("masuk")
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    fn events(&self) -> Vec<BridgeEvent> {
        self.recorder.events.lock().unwrap().clone()
    }

    /// Names in the download folder, without the folder of partial uploads.
    fn saved(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(self.inbox()) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name != PARTIAL_DIR)
            .collect();
        names.sort();
        names
    }

    async fn create_as(&self, token: &str, body: Value) -> Response {
        self.client
            .post(self.url("/api/v2/uploads"))
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .unwrap()
    }

    /// Starts an upload and returns its id.
    async fn create(&self, name: &str, size: usize) -> String {
        let res = self
            .create_as(&self.token, json!({ "name": name, "size": size }))
            .await;
        assert_eq!(res.status(), StatusCode::CREATED);
        let body: Value = res.json().await.unwrap();
        assert_eq!(body["offset"], 0);
        assert_eq!(body["size"], size);
        assert_eq!(body["chunk_size"], UPLOAD_CHUNK_SIZE);
        body["id"].as_str().unwrap().to_string()
    }

    async fn patch(&self, id: &str, offset: u64, data: &[u8]) -> Response {
        self.client
            .patch(self.url(&format!("/api/v2/uploads/{id}")))
            .bearer_auth(&self.token)
            .header("Upload-Offset", offset)
            .body(data.to_vec())
            .send()
            .await
            .unwrap()
    }

    async fn head_as(&self, token: &str, id: &str) -> Seen {
        let res = self
            .client
            .head(self.url(&format!("/api/v2/uploads/{id}")))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        let number = |name: &str| {
            res.headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse().ok())
        };
        Seen {
            status: res.status(),
            offset: number("upload-offset").unwrap_or(u64::MAX),
            complete: number("upload-complete") == Some(1),
        }
    }

    async fn head(&self, id: &str) -> Seen {
        self.head_as(&self.token, id).await
    }

    /// `GET /api/v2/uploads/{id}`.
    async fn ask(&self, id: &str) -> Value {
        let res = self
            .client
            .get(self.url(&format!("/api/v2/uploads/{id}")))
            .bearer_auth(&self.token)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        res.json().await.unwrap()
    }

    /// Opens a connection, announces a chunk of `announced` bytes at
    /// `offset`, but sends only `sent`. The caller decides what happens to
    /// the connection next.
    async fn begin_chunk(&self, id: &str, offset: u64, announced: usize, sent: &[u8]) -> TcpStream {
        let mut socket = TcpStream::connect(self.addr).await.unwrap();
        let head = format!(
            "PATCH /api/v2/uploads/{id} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\n\
             Upload-Offset: {offset}\r\nContent-Length: {announced}\r\n\r\n",
            self.addr, self.token
        );
        socket.write_all(head.as_bytes()).await.unwrap();
        socket.write_all(sent).await.unwrap();
        socket.flush().await.unwrap();
        socket
    }
}

fn error_code(body: &Value) -> &str {
    body["error"]["code"].as_str().unwrap_or("")
}

/// The offset in an answer about an upload of `content`, after checking that
/// its CRC-32 is the one of exactly the bytes before that offset.
fn checked_offset(body: &Value, content: &[u8]) -> usize {
    let offset = body["offset"].as_u64().unwrap() as usize;
    assert_eq!(
        body["crc32"],
        crc32fast::hash(&content[..offset]),
        "CRC-32 at offset {offset}"
    );
    offset
}

#[tokio::test]
async fn a_file_sent_in_chunks_is_saved_once_with_its_time() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::start(dir.path(), |_| {}).await;
    let content: Vec<u8> = (0..250_000u32).map(|i| (i % 251) as u8).collect();
    let taken_ms = 1_700_000_000_000u64;

    let res = h
        .create_as(
            TOKEN,
            json!({ "name": "../../IMG_0042.HEIC", "size": content.len(), "modified": taken_ms }),
        )
        .await;
    assert_eq!(res.status(), StatusCode::CREATED);
    let location = res.headers()["location"].to_str().unwrap().to_string();
    let created: Value = res.json().await.unwrap();
    let id = created["id"].as_str().unwrap().to_string();
    assert_eq!(location, format!("/api/v2/uploads/{id}"));
    assert_eq!(created["name"], "IMG_0042.HEIC");
    // Nothing shows up in the download folder until the file is complete.
    assert!(h.saved().is_empty());
    assert!(h.inbox().join(PARTIAL_DIR).is_dir());

    let mut offset = 0usize;
    for chunk in content.chunks(100_000) {
        let res = h.patch(&id, offset as u64, chunk).await;
        assert_eq!(res.status(), StatusCode::OK);
        offset += chunk.len();
        assert_eq!(res.headers()["upload-offset"], offset.to_string().as_str());
        let body: Value = res.json().await.unwrap();
        assert_eq!(body["offset"], offset);
        if offset < content.len() {
            assert_eq!(body["done"], false);
            assert!(h.saved().is_empty());
        } else {
            assert_eq!(body["done"], true);
            assert_eq!(
                body["file"],
                json!({ "name": "IMG_0042.HEIC", "bytes": content.len(), "duplicate": false })
            );
        }
    }

    assert_eq!(h.saved(), ["IMG_0042.HEIC"]);
    let path = h.inbox().join("IMG_0042.HEIC");
    assert_eq!(std::fs::read(&path).unwrap(), content);
    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    let taken = UNIX_EPOCH + Duration::from_millis(taken_ms);
    let drift = modified
        .duration_since(taken)
        .or_else(|_| taken.duration_since(modified))
        .unwrap();
    assert!(drift.as_secs() <= 2, "modified time is off by {drift:?}");

    let events = h.events();
    assert!(matches!(
        &events[0],
        BridgeEvent::UploadStarted { name, size: Some(250_000), .. } if name == "IMG_0042.HEIC"
    ));
    assert!(matches!(
        &events[1],
        BridgeEvent::FileSaved {
            bytes: 250_000,
            duplicate: false,
            dangerous: false,
            ..
        }
    ));
    assert_eq!(events.len(), 2);

    // A phone that missed the last answer asks again, or repeats the chunk.
    let done = Seen {
        status: StatusCode::OK,
        offset: content.len() as u64,
        complete: true,
    };
    assert_eq!(h.head(&id).await, done);
    let again = h.patch(&id, content.len() as u64, b"").await;
    assert_eq!(again.status(), StatusCode::OK);
    assert_eq!(
        again.json::<Value>().await.unwrap()["file"]["name"],
        "IMG_0042.HEIC"
    );
    assert!(
        !h.inbox().join(PARTIAL_DIR).exists(),
        "nothing is left behind"
    );
    assert_eq!(h.events().len(), 2, "the file must not be reported twice");

    // After a restart the PC no longer knows the upload. The phone sends the
    // file again, and the PC recognizes that it already has it.
    h.restart().await;
    assert_eq!(h.head(&id).await.status, StatusCode::NOT_FOUND);
    let id = h.create("IMG_0042.HEIC", content.len()).await;
    let res: Value = h.patch(&id, 0, &content).await.json().await.unwrap();
    assert_eq!(
        res["file"],
        json!({ "name": "IMG_0042.HEIC", "bytes": content.len(), "duplicate": true })
    );
    assert_eq!(h.saved(), ["IMG_0042.HEIC"]);
}

#[tokio::test]
async fn a_wrong_offset_is_answered_with_the_right_one() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), |_| {}).await;
    let id = h.create("a.bin", 10).await;
    assert_eq!(h.patch(&id, 0, b"abcd").await.status(), StatusCode::OK);

    for wrong in [0u64, 3, 5, 10] {
        let res = h.patch(&id, wrong, b"zz").await;
        assert_eq!(res.status(), StatusCode::CONFLICT, "offset {wrong}");
        assert_eq!(res.headers()["upload-offset"], "4");
        assert_eq!(res.headers()["upload-length"], "10");
        assert_eq!(error_code(&res.json().await.unwrap()), "offset_mismatch");
    }
    // Sending more than was announced stores nothing of that chunk.
    let res = h.patch(&id, 4, b"0123456789").await;
    assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(h.head(&id).await.offset, 4);
    // A missing or unreadable offset is a client error.
    let res = h
        .client
        .patch(h.url(&format!("/api/v2/uploads/{id}")))
        .bearer_auth(TOKEN)
        .body("x")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    let res = h.patch(&id, 4, b"efghij").await;
    assert_eq!(res.json::<Value>().await.unwrap()["done"], true);
    assert_eq!(
        std::fs::read(h.inbox().join("a.bin")).unwrap(),
        b"abcdefghij"
    );
}

#[tokio::test]
async fn an_empty_file_can_be_uploaded() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), |_| {}).await;
    let id = h.create("kosong.txt", 0).await;
    let res = h.patch(&id, 0, b"").await;
    assert_eq!(res.json::<Value>().await.unwrap()["done"], true);
    assert_eq!(std::fs::read(h.inbox().join("kosong.txt")).unwrap(), b"");
}

/// Sends files with random chunk sizes, connections cut at random points
/// and restarts of the bridge in between. The client only ever relies on
/// what the protocol promises: the offset the PC reports.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn random_chunks_cuts_and_restarts_still_give_the_same_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::start(dir.path(), |_| {}).await;
    let mut rng = StdRng::seed_from_u64(0x51D0_2027);
    let (mut cuts, mut restarts, mut resyncs) = (0, 0, 0);

    for round in 0..24 {
        let size = if round == 0 {
            0
        } else {
            rng.gen_range(1..150_000usize)
        };
        let content: Vec<u8> = (0..size).map(|_| rng.r#gen()).collect();
        let name = format!("acak-{round}.bin");
        let id = h.create(&name, size).await;
        let mut offset = 0usize;
        // The furthest byte ever put on the wire.
        let mut furthest = 0usize;
        // True while no cut-off chunk can still be on its way to the bridge:
        // only then does stopping the bridge here model a real restart.
        let mut quiet = true;

        for step in 0.. {
            assert!(step < 2_000, "round {round} does not finish");
            let len = rng.gen_range(0..=(size - offset).min(40_000));
            let piece = &content[offset..offset + len];
            match rng.gen_range(0..10) {
                0 if quiet => {
                    restarts += 1;
                    h.restart().await;
                    let seen = h.ask(&id).await;
                    assert_eq!(seen["done"], false);
                    assert_eq!(
                        checked_offset(&seen, &content),
                        offset,
                        "restart lost or invented bytes"
                    );
                }
                1..=3 if len > 1 => {
                    cuts += 1;
                    let sent = rng.gen_range(1..len);
                    drop(h.begin_chunk(&id, offset as u64, len, &piece[..sent]).await);
                    furthest = furthest.max(offset + sent);
                    quiet = false;
                    let seen = checked_offset(&h.ask(&id).await, &content);
                    assert!(
                        (offset..=furthest).contains(&seen),
                        "offset {seen} outside {offset}..={furthest}"
                    );
                    offset = seen;
                }
                _ => {
                    let res = h.patch(&id, offset as u64, piece).await;
                    if res.status() == StatusCode::CONFLICT {
                        // A cut-off chunk reached the bridge after we asked.
                        resyncs += 1;
                        let seen: usize = res.headers()["upload-offset"]
                            .to_str()
                            .unwrap()
                            .parse()
                            .unwrap();
                        assert!((offset..=furthest).contains(&seen));
                        offset = seen;
                        continue;
                    }
                    if res.status() == StatusCode::LOCKED {
                        // It reached the bridge even later, while this chunk
                        // was being stored, and took over from it.
                        resyncs += 1;
                        furthest = furthest.max(offset + len);
                        let seen = checked_offset(&h.ask(&id).await, &content);
                        assert!((offset..=furthest).contains(&seen));
                        offset = seen;
                        continue;
                    }
                    assert_eq!(res.status(), StatusCode::OK);
                    offset += len;
                    furthest = furthest.max(offset);
                    quiet = quiet || len > 0;
                    let body: Value = res.json().await.unwrap();
                    assert_eq!(checked_offset(&body, &content), offset);
                    if body["done"] == true {
                        assert_eq!(offset, size);
                        break;
                    }
                }
            }
        }
        assert_eq!(
            std::fs::read(h.inbox().join(&name)).unwrap(),
            content,
            "round {round}"
        );
    }
    assert_eq!(h.saved().len(), 24);
    assert!(!h.inbox().join(PARTIAL_DIR).exists());
    assert!(
        cuts > 20 && restarts > 5,
        "{cuts} cuts, {restarts} restarts"
    );
    let _ = resyncs;
}

/// What the page does after a reload: it has lost the file, is handed one
/// again, and must find out whether that is the same one.
#[tokio::test]
async fn a_file_picked_again_is_recognized_by_its_content() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::start(dir.path(), |_| {}).await;
    let video: Vec<u8> = (0..90_000u32).map(|i| (i % 241) as u8).collect();
    // As long as the video and different from it in a single byte.
    let mut other = video.clone();
    other[12_345] ^= 1;

    let id = h.create("IMG_0001.MOV", video.len()).await;
    h.patch(&id, 0, &video[..30_000]).await;
    // The page dies in the middle of a chunk, and the PC restarts.
    drop(
        h.begin_chunk(&id, 30_000, 60_000, &video[30_000..50_000])
            .await,
    );
    h.ask(&id).await;
    h.restart().await;

    let seen = h.ask(&id).await;
    let offset = checked_offset(&seen, &video);
    assert!((30_000..=50_000).contains(&offset), "{offset}");
    assert_ne!(seen["crc32"], crc32fast::hash(&other[..offset]));

    // It is the same video, so only the rest is sent.
    let body: Value = h
        .patch(&id, offset as u64, &video[offset..])
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(body["done"], true);
    assert_eq!(checked_offset(&body, &video), video.len());
    assert_eq!(body["file"]["name"], "IMG_0001.MOV");
    assert_eq!(
        std::fs::read(h.inbox().join("IMG_0001.MOV")).unwrap(),
        video
    );
    // A page that missed the end can still check the whole file.
    let seen = h.ask(&id).await;
    assert_eq!(seen["done"], true);
    assert_eq!(checked_offset(&seen, &video), video.len());
}

#[tokio::test]
async fn a_stalled_chunk_is_taken_over_by_the_next_request() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), |_| {}).await;
    let content = vec![7u8; 1000];
    let id = h.create("macet.bin", content.len()).await;

    // The phone announces 1000 bytes, sends 400 and goes quiet without
    // closing the connection (Safari suspended in the background).
    let mut stalled = h.begin_chunk(&id, 0, 1000, &content[..400]).await;
    tokio::time::sleep(Duration::from_millis(300)).await;

    // Back in the foreground it asks where to continue. The answer must not
    // wait for the PC to give up on the stalled connection.
    let asked = Instant::now();
    let seen = h.head(&id).await;
    assert!(
        asked.elapsed() < Duration::from_secs(4),
        "{:?}",
        asked.elapsed()
    );
    assert_eq!(seen.status, StatusCode::OK);
    assert!(seen.offset <= 400);
    let offset = seen.offset as usize;

    let res = h.patch(&id, seen.offset, &content[offset..]).await;
    assert_eq!(res.json::<Value>().await.unwrap()["done"], true);
    assert_eq!(std::fs::read(h.inbox().join("macet.bin")).unwrap(), content);

    // The stalled request was told that it lost its turn.
    let mut answer = vec![0u8; 256];
    let read = tokio::time::timeout(Duration::from_secs(3), stalled.read(&mut answer))
        .await
        .expect("stalled request got no answer")
        .unwrap();
    let answer = String::from_utf8_lossy(&answer[..read]).into_owned();
    assert!(answer.starts_with("HTTP/1.1 423"), "{answer}");
}

#[tokio::test]
async fn cancelled_uploads_leave_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), |_| {}).await;
    let id = h.create("batal.bin", 100).await;
    assert_eq!(h.patch(&id, 0, &[1u8; 60]).await.status(), StatusCode::OK);

    let url = h.url(&format!("/api/v2/uploads/{id}"));
    let res = h
        .client
        .delete(&url)
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);

    assert_eq!(h.head(&id).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        h.patch(&id, 60, &[1u8; 40]).await.status(),
        StatusCode::NOT_FOUND
    );
    let res = h
        .client
        .delete(&url)
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(h.saved().is_empty());
    assert!(!h.inbox().join(PARTIAL_DIR).exists());
    assert!(matches!(
        h.events().last(),
        Some(BridgeEvent::UploadFailed { name, .. }) if name == "batal.bin"
    ));
}

#[tokio::test]
async fn uploads_belong_to_the_device_that_started_them() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::start(dir.path(), |config| {
        config.token = None;
        config.devices = Some(config.download_dir.with_file_name("devices.json"));
    })
    .await;
    let mut tokens = Vec::new();
    for name in ["iPhone A", "iPhone B"] {
        let code = h.handle.start_pairing(Duration::from_secs(60)).unwrap();
        let res = h
            .client
            .post(h.url("/api/v2/pair"))
            .json(&json!({ "code": code, "name": name }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body: Value = res.json().await.unwrap();
        tokens.push(body["token"].as_str().unwrap().to_string());
    }
    let (a, b) = (tokens[0].clone(), tokens[1].clone());

    let res = h
        .create_as(&a, json!({ "name": "milik-a.bin", "size": 8 }))
        .await;
    let id = res.json::<Value>().await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    h.token = a.clone();
    assert_eq!(h.patch(&id, 0, b"abcd").await.status(), StatusCode::OK);

    // To another device, the upload does not exist.
    let url = h.url(&format!("/api/v2/uploads/{id}"));
    assert_eq!(h.head_as(&b, &id).await.status, StatusCode::NOT_FOUND);
    h.token = b.clone();
    assert_eq!(
        h.patch(&id, 4, b"XXXX").await.status(),
        StatusCode::NOT_FOUND
    );
    let res = h.client.delete(&url).bearer_auth(&b).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    // And without any token, nobody learns anything.
    assert_eq!(
        h.head_as("salah", &id).await.status,
        StatusCode::UNAUTHORIZED
    );

    // The owner continues after a restart; the device list survives too.
    h.restart().await;
    h.token = a;
    assert_eq!(h.head(&id).await.offset, 4);
    let res = h.patch(&id, 4, b"efgh").await;
    assert_eq!(res.json::<Value>().await.unwrap()["done"], true);
    assert_eq!(
        std::fs::read(h.inbox().join("milik-a.bin")).unwrap(),
        b"abcdefgh"
    );
}

#[tokio::test]
async fn no_room_means_507_before_anything_is_written() {
    let dir = tempfile::tempdir().unwrap();
    // A reserve nobody can satisfy stands in for a full disk.
    let h = Harness::start(dir.path(), |config| config.keep_free = u64::MAX).await;

    let res = h
        .create_as(TOKEN, json!({ "name": "besar.mov", "size": 5_000_000 }))
        .await;
    assert_eq!(res.status(), StatusCode::INSUFFICIENT_STORAGE);
    let body: Value = res.json().await.unwrap();
    assert_eq!(error_code(&body), "insufficient_storage");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("4.8 MB")
    );

    let v2 = h
        .client
        .put(h.url("/api/v2/items/a.txt"))
        .bearer_auth(TOKEN)
        .body("halo")
        .send()
        .await
        .unwrap();
    assert_eq!(v2.status(), StatusCode::INSUFFICIENT_STORAGE);
    assert_eq!(
        error_code(&v2.json().await.unwrap()),
        "insufficient_storage"
    );

    // v1 answers with the same status in its own, older shape.
    let v1 = h
        .client
        .put(h.url("/api/v1/upload/a.txt"))
        .bearer_auth(TOKEN)
        .body("halo")
        .send()
        .await
        .unwrap();
    assert_eq!(v1.status(), StatusCode::INSUFFICIENT_STORAGE);
    assert!(v1.json::<Value>().await.unwrap()["error"].is_string());

    let form = reqwest::multipart::Form::new().part(
        "file",
        reqwest::multipart::Part::bytes(b"halo".to_vec()).file_name("b.txt"),
    );
    let multipart = h
        .client
        .post(h.url("/api/v2/items"))
        .bearer_auth(TOKEN)
        .multipart(form)
        .send()
        .await
        .unwrap();
    assert_eq!(multipart.status(), StatusCode::INSUFFICIENT_STORAGE);

    assert!(h.saved().is_empty());
    assert!(!h.inbox().join(PARTIAL_DIR).exists());
    assert!(h.events().is_empty(), "{:?}", h.events());
}

#[tokio::test]
async fn unfinished_uploads_reserve_their_space() {
    let dir = tempfile::tempdir().unwrap();
    // Pretend the disk has only about 100 MB left.
    let h = Harness::start(dir.path(), |config| {
        let free = qd_security::available_space(&config.download_dir).unwrap();
        config.keep_free = free.saturating_sub(100 * 1024 * 1024);
    })
    .await;
    // Two uploads that fit one at a time, but not together.
    let size = 60 * 1024 * 1024;
    let first = h
        .create_as(TOKEN, json!({ "name": "satu.bin", "size": size }))
        .await;
    assert_eq!(first.status(), StatusCode::CREATED);
    let second = h
        .create_as(TOKEN, json!({ "name": "dua.bin", "size": size }))
        .await;
    assert_eq!(second.status(), StatusCode::INSUFFICIENT_STORAGE);

    // Giving up the first one frees its reservation.
    let id = first.json::<Value>().await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let url = h.url(&format!("/api/v2/uploads/{id}"));
    h.client
        .delete(url)
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    let third = h
        .create_as(TOKEN, json!({ "name": "tiga.bin", "size": size }))
        .await;
    assert_eq!(third.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn a_file_the_pc_already_has_is_not_saved_twice() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), |_| {}).await;
    let put = |path: &'static str, body: &'static str| {
        h.client
            .put(h.url(path))
            .bearer_auth(TOKEN)
            .body(body)
            .send()
    };

    let first: Value = put("/api/v2/items/catatan.txt", "isi")
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        first["saved"][0],
        json!({ "name": "catatan.txt", "bytes": 3, "duplicate": false })
    );
    // Same name, same bytes, through the old endpoint.
    let same: Value = put("/api/v1/upload/catatan.txt", "isi")
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        same["saved"][0],
        json!({ "name": "catatan.txt", "bytes": 3, "duplicate": true })
    );
    // Same name, other bytes: a numbered copy, as before.
    let other: Value = put("/api/v2/items/catatan.txt", "ISI")
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(other["saved"][0]["name"], "catatan (1).txt");
    assert_eq!(other["saved"][0]["duplicate"], false);

    // A resumable upload of the first content is recognized as well.
    let id = h.create("catatan.txt", 3).await;
    let res: Value = h.patch(&id, 0, b"isi").await.json().await.unwrap();
    assert_eq!(
        res["file"],
        json!({ "name": "catatan.txt", "bytes": 3, "duplicate": true })
    );

    assert_eq!(h.saved(), ["catatan (1).txt", "catatan.txt"]);
    let duplicates: Vec<bool> = h
        .events()
        .iter()
        .filter_map(|event| match event {
            BridgeEvent::FileSaved { duplicate, .. } => Some(*duplicate),
            _ => None,
        })
        .collect();
    assert_eq!(duplicates, [false, true, false, true]);
}

#[tokio::test]
async fn simple_uploads_take_the_time_from_the_modified_header() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), |_| {}).await;
    let modified_of = |name: &str| {
        let time = std::fs::metadata(h.inbox().join(name))
            .unwrap()
            .modified()
            .unwrap();
        time.duration_since(UNIX_EPOCH).unwrap().as_secs()
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let put = |name: &'static str, modified: &'static str| {
        h.client
            .put(h.url(&format!("/api/v2/items/{name}")))
            .bearer_auth(TOKEN)
            .header("X-QD-Modified", modified)
            .body(name)
            .send()
    };

    assert_eq!(
        put("lama.txt", "1600000000000").await.unwrap().status(),
        StatusCode::OK
    );
    assert!(modified_of("lama.txt").abs_diff(1_600_000_000) <= 2);
    // Implausible times are ignored: far future, before 1980, not a number.
    for (name, modified) in [
        ("depan.txt", "99999999999999"),
        ("kuno.txt", "1000"),
        ("ngawur.txt", "kemarin"),
    ] {
        assert_eq!(put(name, modified).await.unwrap().status(), StatusCode::OK);
        assert!(modified_of(name).abs_diff(now) <= 60, "{name}");
    }
}

#[tokio::test]
async fn requests_for_another_host_name_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), |_| {}).await;
    let get = |path: &'static str, host: String| {
        h.client
            .get(h.url(path))
            .bearer_auth(TOKEN)
            .header("Host", host)
            .send()
    };
    let port = h.addr.port();

    // A page on another site that points its own name at this PC.
    for path in [
        "/",
        "/app.js",
        "/api/v1/info",
        "/api/v2/hello",
        "/d/kunci/a.txt",
    ] {
        let res = get(path, format!("jahat.example:{port}")).await.unwrap();
        assert_eq!(res.status(), StatusCode::MISDIRECTED_REQUEST, "{path}");
        assert_eq!(res.headers()["x-content-type-options"], "nosniff");
    }
    let res = get("/api/v2/hello", "jahat.example".to_string())
        .await
        .unwrap();
    assert_eq!(error_code(&res.json().await.unwrap()), "bad_host");
    let res = get("/api/v1/info", "127.0.0.1.jahat.example".to_string())
        .await
        .unwrap();
    assert!(res.json::<Value>().await.unwrap()["error"].is_string());

    // Numeric addresses and this PC's own names are fine.
    for host in [
        format!("127.0.0.1:{port}"),
        "192.168.1.20".to_string(),
        format!("[::1]:{port}"),
        format!("localhost:{port}"),
        "LOCALHOST".to_string(),
    ] {
        let res = get("/api/v2/hello", host.clone()).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{host}");
    }
}

#[tokio::test]
async fn v2_errors_carry_a_code_and_v1_errors_keep_their_shape() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), |_| {}).await;

    let res = h.client.get(h.url("/api/v2/hello")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    assert!(
        res.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("application/json")
    );
    assert_eq!(
        res.json::<Value>().await.unwrap(),
        json!({ "error": { "code": "unauthorized", "message": "token tidak valid" } })
    );
    let res = h.client.get(h.url("/api/v1/info")).send().await.unwrap();
    assert_eq!(
        res.json::<Value>().await.unwrap(),
        json!({ "error": "token tidak valid" })
    );

    // Errors raised before a handler runs get the same shape.
    let cases = [
        (
            h.client.get(h.url("/api/v2/tidak-ada")),
            StatusCode::NOT_FOUND,
            "not_found",
        ),
        (
            h.client.delete(h.url("/api/v2/hello")),
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
        ),
        (
            h.client
                .post(h.url("/api/v2/uploads"))
                .header("Content-Type", "application/json")
                .body("{bukan json"),
            StatusCode::BAD_REQUEST,
            "bad_request",
        ),
        (
            h.client
                .post(h.url("/api/v2/uploads"))
                .json(&json!({ "name": "", "size": 1 })),
            StatusCode::BAD_REQUEST,
            "bad_request",
        ),
        (
            h.client
                .post(h.url("/api/v2/uploads"))
                .json(&json!({ "name": "x", "size": u64::MAX })),
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
        ),
        (
            h.client.post(h.url("/api/v2/text")).body("   "),
            StatusCode::BAD_REQUEST,
            "bad_request",
        ),
    ];
    for (request, status, code) in cases {
        let res = request.bearer_auth(TOKEN).send().await.unwrap();
        assert_eq!(res.status(), status, "{code}");
        let body: Value = res.json().await.unwrap();
        assert_eq!(error_code(&body), code);
        assert!(!body["error"]["message"].as_str().unwrap().is_empty());
    }
}

#[tokio::test]
async fn hello_says_what_the_bridge_can_do() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), |_| {}).await;
    let res = h
        .client
        .get(h.url("/api/v2/hello"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["name"], "PC Uji");
    assert_eq!(body["api"], 2);
    assert_eq!(body["device_id"], Value::Null);
    assert_eq!(body["upload"]["chunk_size"], UPLOAD_CHUNK_SIZE);
    let features: Vec<&str> = body["features"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(features.contains(&"resumable-upload"));
}

#[tokio::test]
async fn v2_text_and_items_work_like_their_v1_twins() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), |_| {}).await;
    let res = h
        .client
        .post(h.url("/api/v2/text"))
        .bearer_auth(TOKEN)
        .body("https://example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(res.json::<Value>().await.unwrap()["texts"], 1);
    let form = reqwest::multipart::Form::new().part(
        "file",
        reqwest::multipart::Part::bytes(b"abc".to_vec()).file_name("foto.jpg"),
    );
    let res = h
        .client
        .post(h.url("/api/v2/items"))
        .bearer_auth(TOKEN)
        .multipart(form)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(h.saved(), ["foto.jpg"]);
    assert!(h.events().iter().any(
        |event| matches!(event, BridgeEvent::TextReceived { text, .. } if text == "https://example.com")
    ));
}
