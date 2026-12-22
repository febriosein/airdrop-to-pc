//! Drops (PC → phone) through API v2 as a phone would use them: the list
//! and its states, waiting for news, confirming a saved drop, and a whole
//! drop as one archive.

use std::io::{Cursor, Read};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use qd_iosbridge::{
    Bridge, BridgeConfig, BridgeEvent, BridgeHandle, BridgeHandler, ConsentFuture, DropState,
    UploadRequest,
};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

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

struct Harness {
    dir: tempfile::TempDir,
    addr: SocketAddr,
    token: String,
    client: reqwest::Client,
    recorder: Arc<Recorder>,
    handle: BridgeHandle,
}

impl Harness {
    /// A bridge with one shared token.
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = BridgeConfig::new("PC Uji", dir.path().join("masuk"), TOKEN);
        Self::serve(dir, config, TOKEN.to_string()).await
    }

    /// A bridge that pairs phones one by one, with one phone paired.
    async fn start_paired(phone: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = BridgeConfig::with_devices(
            "PC Uji",
            dir.path().join("masuk"),
            dir.path().join("devices.json"),
        );
        let mut harness = Self::serve(dir, config, String::new()).await;
        let code = harness
            .handle
            .start_pairing(Duration::from_secs(300))
            .unwrap();
        let body: Value = harness
            .client
            .post(harness.url("/api/v2/pair"))
            .json(&json!({ "code": code, "name": phone }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        harness.token = body["token"].as_str().unwrap().to_string();
        harness
    }

    async fn serve(dir: tempfile::TempDir, mut config: BridgeConfig, token: String) -> Self {
        config.bind_addr = "127.0.0.1:0".parse().unwrap();
        config.hostname = None;
        let recorder = Arc::new(Recorder {
            events: Mutex::new(Vec::new()),
        });
        let bridge = Bridge::bind(config, recorder.clone()).await.unwrap();
        let addr = bridge.local_addr().unwrap();
        let handle = bridge.handle();
        tokio::spawn(bridge.run());
        Self {
            dir,
            addr,
            token,
            client: reqwest::Client::new(),
            recorder,
            handle,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    /// Writes a file on the "PC", outside the download folder.
    fn file(&self, relative: &str, data: &[u8]) -> PathBuf {
        let path = self.dir.path().join("pc").join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, data).unwrap();
        path
    }

    fn push(&self, paths: &[PathBuf]) -> u64 {
        self.handle.add_drop(paths, None).unwrap().id
    }

    async fn get(&self, path: &str) -> reqwest::Response {
        self.client
            .get(self.url(path))
            .bearer_auth(&self.token)
            .send()
            .await
            .unwrap()
    }

    /// `GET /api/v2/drops<query>`, which must succeed.
    async fn drops(&self, query: &str) -> Value {
        let res = self.get(&format!("/api/v2/drops{query}")).await;
        assert_eq!(res.status(), StatusCode::OK, "GET /api/v2/drops{query}");
        res.json().await.unwrap()
    }

    async fn ack(&self, id: u64) -> reqwest::Response {
        self.client
            .post(self.url(&format!("/api/v2/drops/{id}/ack")))
            .bearer_auth(&self.token)
            .send()
            .await
            .unwrap()
    }

    /// Downloads a link from the list the way Safari would: no token.
    async fn fetch(&self, url: &str) -> reqwest::Response {
        reqwest::Client::new().get(url).send().await.unwrap()
    }

    fn count(&self, matches: impl Fn(&BridgeEvent) -> bool) -> usize {
        self.recorder
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| matches(event))
            .count()
    }

    fn fetched_events(&self, id: u64) -> usize {
        self.count(|e| matches!(e, BridgeEvent::DropFetched { id: got } if *got == id))
    }

    fn info(&self, id: u64) -> qd_iosbridge::DropInfo {
        self.handle
            .drops()
            .into_iter()
            .find(|drop| drop.id == id)
            .unwrap()
    }
}

fn ids(list: &Value) -> Vec<u64> {
    list["drops"]
        .as_array()
        .unwrap()
        .iter()
        .map(|drop| drop["id"].as_u64().unwrap())
        .collect()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn set_modified(path: &Path, unix_seconds: u64) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(unix_seconds))
        .unwrap();
}

/// Polls until `done` holds; fails after five seconds.
async fn eventually(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "tidak terjadi: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn drops_are_listed_with_links_kinds_and_states() {
    let h = Harness::start().await;
    let empty = h.drops("").await;
    assert_eq!(empty["drops"], json!([]));
    assert!(empty["cursor"].as_u64().is_some());

    let pair = h.push(&[
        h.file("Foto Liburan é.jpg", b"gambar"),
        h.file("catatan.txt", b"halo dari PC"),
    ]);
    let single = h.push(&[h.file("film.mov", b"video")]);

    let list = h.drops("").await;
    assert_ne!(list["cursor"], empty["cursor"]);
    // Newest first.
    assert_eq!(ids(&list), vec![single, pair]);

    let drop = &list["drops"][1];
    assert_eq!(drop["state"], "pending");
    assert_eq!(drop["size"], 18);
    assert_eq!(drop["expires_in_seconds"], Value::Null);
    assert!(drop["age_seconds"].as_u64().unwrap() < 60);
    let photo = &drop["items"][0];
    assert_eq!(photo["name"], "Foto Liburan é.jpg");
    assert_eq!(photo["size"], 6);
    assert_eq!(photo["type"], "image/jpeg");
    assert_eq!(photo["kind"], "photo");
    assert_eq!(photo["fetched"], false);
    let url = text(&photo["url"]);
    assert!(url.starts_with(&format!("http://{}/d/", h.addr)), "{url}");
    assert!(url.ends_with("/Foto%20Liburan%20%C3%A9.jpg"), "{url}");
    assert_eq!(drop["items"][1]["kind"], "file");
    assert_eq!(drop["items"][1]["type"], "text/plain; charset=utf-8");
    // Several files can also be had as one archive; a single file cannot.
    let zip = text(&drop["zip_url"]);
    assert!(zip.ends_with(&format!("/kiriman-{pair}.zip")), "{zip}");
    assert_eq!(list["drops"][0]["items"][0]["kind"], "video");
    assert!(list["drops"][0].get("zip_url").is_none());

    // The link works without a token; that is what the key is for.
    let res = h.fetch(url).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.bytes().await.unwrap().as_ref(), b"gambar");

    // Filters.
    assert_eq!(ids(&h.drops("?state=all").await), vec![single, pair]);
    assert_eq!(ids(&h.drops("?state=pending").await), vec![single, pair]);
    assert_eq!(ids(&h.drops("?state=done").await), Vec::<u64>::new());
    for bad in ["?state=semua", "?wait=lama", "?since=-1"] {
        let res = h.get(&format!("/api/v2/drops{bad}")).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{bad}");
        let body: Value = res.json().await.unwrap();
        assert_eq!(body["error"]["code"], "bad_request", "{bad}");
    }

    // The list and the confirmation need the token.
    let anonymous = reqwest::Client::new();
    let res = anonymous.get(h.url("/api/v2/drops")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let res = anonymous
        .post(h.url(&format!("/api/v2/drops/{pair}/ack")))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    // The one file downloaded above is counted; the refused confirmation
    // changed nothing.
    eventually("foto terhitung", || {
        h.info(pair).state() == DropState::Partial
    })
    .await;
    assert!(!h.info(pair).confirmed);

    let hello: Value = h.get("/api/v2/hello").await.json().await.unwrap();
    let features = hello["features"].as_array().unwrap();
    for feature in ["drops", "drop-ack", "zip-download"] {
        assert!(features.contains(&json!(feature)), "{feature}");
    }
}

#[tokio::test]
async fn a_drop_is_done_once_every_file_was_sent_in_full() {
    let h = Harness::start().await;
    // Big enough that it cannot sit in a buffer somewhere: all zeros, 96 MB.
    let big = h.dir.path().join("besar.bin");
    std::fs::File::create(&big)
        .unwrap()
        .set_len(96 * 1024 * 1024)
        .unwrap();
    let id = h.push(&[h.file("a.txt", b"isi a"), big, h.file("kosong.txt", b"")]);
    let list = h.drops("").await;
    let url = |index: usize| text(&list["drops"][0]["items"][index]["url"]).to_string();

    // A preview by range is not a saved copy.
    let res = reqwest::Client::new()
        .get(url(0))
        .header("Range", "bytes=0-1")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(res.bytes().await.unwrap().as_ref(), b"is");
    assert_eq!(h.info(id).state(), DropState::Pending);

    // Neither is a download the phone gave up on.
    let path = url(1).split_once("/d/").unwrap().1.to_string();
    let mut socket = TcpStream::connect(h.addr).await.unwrap();
    socket
        .write_all(format!("GET /d/{path} HTTP/1.1\r\nHost: {}\r\n\r\n", h.addr).as_bytes())
        .await
        .unwrap();
    let mut start = vec![0u8; 64 * 1024];
    socket.read_exact(&mut start).await.unwrap();
    assert!(start.starts_with(b"HTTP/1.1 200"));
    drop(socket);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(h.info(id).fetched_items(), 0);
    assert_eq!(h.info(id).state(), DropState::Pending);

    // One file in full: partly fetched.
    assert_eq!(
        h.fetch(&url(0)).await.bytes().await.unwrap().as_ref(),
        b"isi a"
    );
    eventually("a.txt terhitung", || h.info(id).fetched_items() == 1).await;
    let list = h.drops("?state=pending").await;
    assert_eq!(list["drops"][0]["state"], "partial");
    assert_eq!(list["drops"][0]["items"][0]["fetched"], true);
    assert_eq!(list["drops"][0]["items"][1]["fetched"], false);

    // An empty file counts as soon as it is asked for.
    let res = h.fetch(&url(2)).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.bytes().await.unwrap().len(), 0);
    eventually("kosong.txt terhitung", || h.info(id).fetched_items() == 2).await;
    assert_eq!(h.fetched_events(id), 0);

    // The last one, this time to the end.
    let res = h.fetch(&url(1)).await;
    assert_eq!(res.bytes().await.unwrap().len(), 96 * 1024 * 1024);
    eventually("kiriman selesai", || h.info(id).is_fetched()).await;
    assert_eq!(h.info(id).state(), DropState::Done);
    assert_eq!(ids(&h.drops("?state=pending").await), Vec::<u64>::new());
    assert_eq!(ids(&h.drops("?state=done").await), vec![id]);

    // Downloading again changes nothing; the PC heard of it once.
    h.fetch(&url(0)).await.bytes().await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(h.fetched_events(id), 1);
    // Nobody said they saved it; it was only downloaded.
    assert!(!h.info(id).confirmed);
}

#[tokio::test]
async fn confirming_a_drop_finishes_it_and_tells_the_pc_once() {
    let h = Harness::start_paired("iPhone Uji").await;
    let id = h.push(&[h.file("a.txt", b"a"), h.file("b.txt", b"b")]);
    let other = h.push(&[h.file("c.txt", b"c")]);

    let res = h.ack(id).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body, json!({ "id": id, "state": "done" }));

    // Done without a download being counted: the phone said so.
    let info = h.info(id);
    assert_eq!(info.fetched_items(), 0);
    assert_eq!(info.state(), DropState::Done);
    assert!(info.confirmed);
    assert_eq!(info.received_by, vec!["iPhone Uji"]);
    assert_eq!(ids(&h.drops("?state=pending").await), vec![other]);
    assert_eq!(ids(&h.drops("?state=done").await), vec![id]);
    assert_eq!(h.drops("?state=done").await["drops"][0]["state"], "done");

    // A Shortcut that retries is answered the same way, and the PC is not
    // told twice.
    assert_eq!(h.ack(id).await.status(), StatusCode::OK);
    let confirmed: Vec<(u64, Option<String>)> = h
        .recorder
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| match event {
            BridgeEvent::DropConfirmed { id, device, .. } => Some((*id, device.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(confirmed, vec![(id, Some("iPhone Uji".to_string()))]);
    assert_eq!(h.fetched_events(id), 0);

    // No such drop, in the v2 error format.
    for missing in ["999", "0"] {
        let res = h
            .client
            .post(h.url(&format!("/api/v2/drops/{missing}/ack")))
            .bearer_auth(&h.token)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        let body: Value = res.json().await.unwrap();
        assert_eq!(body["error"]["code"], "not_found");
    }
    let res = h
        .client
        .post(h.url("/api/v2/drops/bukan-angka/ack"))
        .bearer_auth(&h.token)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    // A withdrawn drop can no longer be confirmed.
    assert!(h.handle.remove_drop(other));
    assert_eq!(h.ack(other).await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_phone_on_the_shared_token_confirms_without_a_name() {
    let h = Harness::start().await;
    let id = h.push(&[h.file("a.txt", b"a")]);
    assert_eq!(h.ack(id).await.status(), StatusCode::OK);
    let info = h.info(id);
    assert!(info.confirmed);
    assert!(info.received_by.is_empty());
    assert_eq!(
        h.count(|e| matches!(e, BridgeEvent::DropConfirmed { device: None, .. })),
        1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn waiting_for_news_ends_when_something_changes() {
    let h = Arc::new(Harness::start().await);
    let waiting = |query: String| {
        let h = h.clone();
        tokio::spawn(async move {
            let started = Instant::now();
            let list = h.drops(&query).await;
            (list, started.elapsed())
        })
    };
    let soon = Duration::from_secs(5);

    // Nothing there, nothing happens: the answer comes when the time is up.
    let start = h.drops("").await;
    let cursor = start["cursor"].as_u64().unwrap();
    let (list, took) = waiting(format!("?wait=1&since={cursor}")).await.unwrap();
    assert!(
        took >= Duration::from_millis(900) && took < soon,
        "{took:?}"
    );
    assert_eq!(list["cursor"], cursor);
    assert_eq!(list["drops"], json!([]));

    // A Shortcut waiting for a drop gets it the moment the PC offers one.
    let shortcut = waiting("?state=pending&wait=25".to_string());
    let page = waiting(format!("?wait=25&since={cursor}"));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!shortcut.is_finished() && !page.is_finished());
    let id = h.push(&[h.file("a.txt", b"a"), h.file("b.txt", b"b")]);
    for request in [shortcut, page] {
        let (list, took) = request.await.unwrap();
        assert!(took < soon, "{took:?}");
        assert_eq!(ids(&list), vec![id]);
        assert_ne!(list["cursor"], cursor);
    }

    // An answer the phone does not have yet is given at once.
    let (list, took) = waiting(format!("?wait=25&since={cursor}")).await.unwrap();
    assert!(took < soon, "{took:?}");
    let cursor = list["cursor"].as_u64().unwrap();

    // The page hears of a file being fetched...
    let page = waiting(format!("?wait=25&since={cursor}"));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let url = text(&list["drops"][0]["items"][0]["url"]).to_string();
    h.fetch(&url).await.bytes().await.unwrap();
    let (list, took) = page.await.unwrap();
    assert!(took < soon, "{took:?}");
    assert_eq!(list["drops"][0]["state"], "partial");
    let cursor = list["cursor"].as_u64().unwrap();

    // ...of a confirmation...
    let page = waiting(format!("?wait=25&since={cursor}"));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(h.ack(id).await.status(), StatusCode::OK);
    let (list, took) = page.await.unwrap();
    assert!(took < soon, "{took:?}");
    assert_eq!(list["drops"][0]["state"], "done");
    let cursor = list["cursor"].as_u64().unwrap();

    // ...and of a drop being withdrawn.
    let page = waiting(format!("?wait=25&since={cursor}"));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(h.handle.remove_drop(id));
    let (list, took) = page.await.unwrap();
    assert!(took < soon, "{took:?}");
    assert_eq!(list["drops"], json!([]));
    assert_ne!(list["cursor"], cursor);

    // A Shortcut asking only for pending drops is not woken by a list that
    // is still empty for it.
    let done = h.push(&[h.file("c.txt", b"c")]);
    assert_eq!(h.ack(done).await.status(), StatusCode::OK);
    let (list, took) = waiting("?state=pending&wait=1".to_string()).await.unwrap();
    assert!(
        took >= Duration::from_millis(900) && took < soon,
        "{took:?}"
    );
    assert_eq!(list["drops"], json!([]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_phone_keeps_only_so_many_requests_waiting() {
    let h = Arc::new(Harness::start().await);
    // As many as one address may keep waiting: all of these come from
    // 127.0.0.1.
    let waiters: Vec<_> = (0..4)
        .map(|_| {
            let h = h.clone();
            tokio::spawn(async move { h.drops("?state=pending&wait=25").await })
        })
        .collect();
    eventually("empat permintaan menunggu", || h.handle.listening() == 4).await;

    // One more is answered at once instead of being held.
    let started = Instant::now();
    let list = h.drops("?state=pending&wait=25").await;
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(list["drops"], json!([]));
    assert_eq!(h.handle.listening(), 4);
    assert!(waiters.iter().all(|waiter| !waiter.is_finished()));

    // News reaches everyone who waits.
    let id = h.push(&[h.file("a.txt", b"a")]);
    for waiter in waiters {
        let list = tokio::time::timeout(Duration::from_secs(10), waiter)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ids(&list), vec![id]);
    }
    // Their places are free again.
    eventually("tidak ada lagi yang menunggu", || h.handle.listening() == 0).await;
    let cursor = h.drops("").await["cursor"].as_u64().unwrap();
    let started = Instant::now();
    h.drops(&format!("?wait=1&since={cursor}")).await;
    assert!(started.elapsed() >= Duration::from_millis(900));

    // A phone that hangs up while it waits gives its place back as well.
    let gone = {
        let h = h.clone();
        tokio::spawn(async move { h.drops(&format!("?wait=25&since={cursor}")).await })
    };
    eventually("satu permintaan menunggu", || h.handle.listening() == 1).await;
    gone.abort();
    eventually("tempatnya kembali", || h.handle.listening() == 0).await;
}

/// Name, contents and stamped modification time of every entry.
fn unpack(archive: &[u8]) -> Vec<(String, Vec<u8>, Option<u32>)> {
    let mut zip = zip::ZipArchive::new(Cursor::new(archive)).unwrap();
    (0..zip.len())
        .map(|index| {
            let mut file = zip.by_index(index).unwrap();
            let stamped = file.extra_data_fields().find_map(|field| match field {
                zip::ExtraField::ExtendedTimestamp(time) => time.mod_time(),
                _ => None,
            });
            // Reading to the end also checks the CRC.
            let mut content = Vec::new();
            file.read_to_end(&mut content).unwrap();
            (file.name().to_string(), content, stamped)
        })
        .collect()
}

#[tokio::test]
async fn a_drop_downloads_as_one_archive() {
    let h = Harness::start().await;
    let large: Vec<u8> = (0..3_000_000u32).map(|n| (n % 251) as u8).collect();
    let paths = [
        h.file("a/foto.jpg", &large),
        h.file("b/foto.jpg", b"foto lain"),
        h.file("Catatan é.txt", b"halo"),
        h.file("kosong.bin", b""),
    ];
    for path in &paths {
        set_modified(path, 1_700_000_000);
    }
    let id = h.push(&paths);
    let list = h.drops("").await;
    let zip_url = text(&list["drops"][0]["zip_url"]).to_string();

    let res = h.fetch(&zip_url).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "application/zip");
    assert_eq!(
        res.headers()["content-disposition"],
        format!("attachment; filename=\"kiriman-{id}.zip\"")
    );
    // The length is announced before anything is sent, and it is right.
    let announced: usize = res.headers()["content-length"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let archive = res.bytes().await.unwrap();
    assert_eq!(archive.len(), announced);

    // Smallest first; the two files of the same name both arrive.
    let time = Some(1_700_000_000);
    assert_eq!(
        unpack(&archive),
        vec![
            ("kosong.bin".to_string(), Vec::new(), time),
            ("Catatan é.txt".to_string(), b"halo".to_vec(), time),
            ("foto.jpg".to_string(), b"foto lain".to_vec(), time),
            ("foto (1).jpg".to_string(), large.clone(), time),
        ]
    );

    // The archive fetched every file, and the PC hears of it once.
    eventually("kiriman selesai", || h.info(id).is_fetched()).await;
    assert_eq!(h.info(id).state(), DropState::Done);
    assert_eq!(h.fetched_events(id), 1);
    let name = format!("kiriman-{id}.zip");
    assert_eq!(
        h.count(
            |e| matches!(e, BridgeEvent::DownloadStarted { name: got, size, .. }
            if *got == name && *size == announced as u64)
        ),
        1
    );

    // A second download is the same archive, byte for byte.
    let again = h.fetch(&zip_url).await.bytes().await.unwrap();
    assert_eq!(again, archive);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(h.fetched_events(id), 1);

    // No key, no archive; and a withdrawn drop takes its archive with it.
    let wrong = zip_url.replace("/d/", "/d/x");
    assert_eq!(h.fetch(&wrong).await.status(), StatusCode::NOT_FOUND);
    assert!(h.handle.remove_drop(id));
    assert_eq!(h.fetch(&zip_url).await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_archive_never_passes_on_a_file_that_changed_underneath_it() {
    let h = Harness::start().await;
    let small = h.file("kecil.txt", b"kecil");
    let big = h.file("besar.bin", &vec![1u8; 2_500_000]);
    set_modified(&big, 1_700_000_000);
    h.push(&[small.clone(), big.clone()]);
    let zip_url = text(&h.drops("").await["drops"][0]["zip_url"]).to_string();

    // A file edited after the drop was made is sent as it is now.
    std::fs::write(&small, b"kecil, lalu diubah").unwrap();
    let archive = h.fetch(&zip_url).await.bytes().await.unwrap();
    let entries = unpack(&archive);
    assert_eq!(entries[0].0, "kecil.txt");
    assert_eq!(entries[0].1, b"kecil, lalu diubah");
    assert_eq!(entries[1].1, vec![1u8; 2_500_000]);

    // Same size, same time, other contents: the checksum kept from the
    // first archive no longer fits. The download must break off instead of
    // delivering an archive that looks complete.
    std::fs::write(&big, vec![2u8; 2_500_000]).unwrap();
    set_modified(&big, 1_700_000_000);
    let res = h.fetch(&zip_url).await;
    let announced: usize = res.headers()["content-length"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    match res.bytes().await {
        Err(_) => {}
        Ok(body) => assert!(body.len() < announced, "arsip rusak terkirim utuh"),
    }

    // The next attempt sums the file afresh and succeeds.
    let archive = h.fetch(&zip_url).await.bytes().await.unwrap();
    assert_eq!(unpack(&archive)[1].1, vec![2u8; 2_500_000]);

    // A file that is gone from the PC: no archive at all.
    std::fs::remove_file(&small).unwrap();
    assert_eq!(h.fetch(&zip_url).await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn expired_drops_leave_the_list() {
    let h = Harness::start().await;
    let kept = h.push(&[h.file("tetap.txt", b"tetap")]);
    let brief = h
        .handle
        .add_drop(
            &[h.file("a.txt", b"a"), h.file("b.txt", b"b")],
            Some(Duration::from_millis(400)),
        )
        .unwrap()
        .id;
    let list = h.drops("").await;
    assert_eq!(ids(&list), vec![brief, kept]);
    assert_eq!(list["drops"][0]["expires_in_seconds"], 0);
    let url = text(&list["drops"][0]["items"][0]["url"]).to_string();
    let zip_url = text(&list["drops"][0]["zip_url"]).to_string();

    // A phone waiting for news learns that it is gone when it next asks.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let cursor = &list["cursor"];
    let list = h.drops(&format!("?wait=5&since={cursor}")).await;
    assert_eq!(ids(&list), vec![kept]);
    assert_eq!(h.fetch(&url).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(h.fetch(&zip_url).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(h.ack(brief).await.status(), StatusCode::NOT_FOUND);
}
