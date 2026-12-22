//! Tests for byte-range downloads and the experimental `/lab` routes
//! (docs/rencana-ios.md §16).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use qd_iosbridge::{
    Bridge, BridgeConfig, BridgeEvent, BridgeHandler, ConsentFuture, UploadRequest,
};
use reqwest::StatusCode;
use serde_json::Value;
use tokio::io::AsyncWriteExt;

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
    addr: SocketAddr,
    base: String,
    client: reqwest::Client,
    recorder: Arc<Recorder>,
    inbox: PathBuf,
    results: PathBuf,
}

impl Harness {
    async fn start(dir: &Path, lab: bool, outbox: Vec<PathBuf>) -> Self {
        let inbox = dir.join("masuk");
        let results = dir.join("hasil").join("lab.jsonl");
        let mut config = BridgeConfig::new("PC Uji", &inbox, TOKEN);
        config.bind_addr = "127.0.0.1:0".parse().unwrap();
        config.hostname = None;
        config.outbox = outbox;
        config.lab = lab.then(|| results.clone());
        let recorder = Arc::new(Recorder {
            events: Mutex::new(Vec::new()),
        });
        let bridge = Bridge::bind(config, recorder.clone()).await.unwrap();
        let addr = bridge.local_addr().unwrap();
        tokio::spawn(bridge.run());
        Self {
            addr,
            base: format!("http://{addr}"),
            client: reqwest::Client::new(),
            recorder,
            inbox,
            results,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    fn result_lines(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.results)
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    async fn create_upload(&self, name: &str, size: usize) -> String {
        let res = self
            .client
            .post(self.url("/lab/uploads"))
            .bearer_auth(TOKEN)
            .json(&serde_json::json!({ "name": name, "size": size }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::CREATED);
        let body: Value = res.json().await.unwrap();
        assert_eq!(body["offset"], 0);
        body["id"].as_str().unwrap().to_string()
    }

    async fn patch(&self, id: &str, offset: usize, chunk: &[u8]) -> reqwest::Response {
        self.client
            .patch(self.url(&format!("/lab/uploads/{id}")))
            .bearer_auth(TOKEN)
            .header("Upload-Offset", offset)
            .body(chunk.to_vec())
            .send()
            .await
            .unwrap()
    }

    /// (status, Upload-Offset) from `HEAD /lab/uploads/{id}`.
    async fn head(&self, id: &str) -> (StatusCode, Option<usize>) {
        let res = self
            .client
            .head(self.url(&format!("/lab/uploads/{id}")))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap();
        (res.status(), header_number(&res, "upload-offset"))
    }
}

fn header_number(res: &reqwest::Response, name: &str) -> Option<usize> {
    res.headers().get(name)?.to_str().ok()?.parse().ok()
}

fn png_like(len: usize) -> Vec<u8> {
    let mut data = b"\x89PNG\r\n\x1a\n".to_vec();
    data.extend((data.len()..len).map(|i| (i % 251) as u8));
    data
}

// ---- byte ranges (always on) --------------------------------------------

#[tokio::test]
async fn downloads_support_byte_ranges() {
    let dir = tempfile::tempdir().unwrap();
    let content: Vec<u8> = (0..1000u32).map(|i| (i % 256) as u8).collect();
    let shared = dir.path().join("klip.mp4");
    std::fs::write(&shared, &content).unwrap();
    let h = Harness::start(dir.path(), false, vec![shared]).await;

    let list: Value = h
        .client
        .get(h.url("/api/v1/outbox"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let url = list["files"][0]["url"].as_str().unwrap().to_string();
    let get = |range: Option<&'static str>| {
        let mut request = h.client.get(&url);
        if let Some(range) = range {
            request = request.header("Range", range);
        }
        async move { request.send().await.unwrap() }
    };

    let full = get(None).await;
    assert_eq!(full.status(), StatusCode::OK);
    assert_eq!(full.headers()["accept-ranges"], "bytes");
    assert_eq!(full.headers()["content-type"], "video/mp4");
    assert_eq!(full.bytes().await.unwrap().as_ref(), content.as_slice());

    let middle = get(Some("bytes=100-199")).await;
    assert_eq!(middle.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(middle.headers()["content-range"], "bytes 100-199/1000");
    assert_eq!(middle.headers()["content-length"], "100");
    assert_eq!(middle.bytes().await.unwrap().as_ref(), &content[100..200]);

    // The probe Safari sends before playing a video.
    let probe = get(Some("bytes=0-1")).await;
    assert_eq!(probe.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(probe.headers()["content-range"], "bytes 0-1/1000");
    assert_eq!(probe.bytes().await.unwrap().as_ref(), &content[..2]);

    let suffix = get(Some("bytes=-10")).await;
    assert_eq!(suffix.headers()["content-range"], "bytes 990-999/1000");
    assert_eq!(suffix.bytes().await.unwrap().as_ref(), &content[990..]);

    let open_ended = get(Some("bytes=990-")).await;
    assert_eq!(open_ended.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(open_ended.bytes().await.unwrap().as_ref(), &content[990..]);

    let past_end = get(Some("bytes=2000-")).await;
    assert_eq!(past_end.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(past_end.headers()["content-range"], "bytes */1000");

    let ignored = get(Some("bytes=5-1")).await;
    assert_eq!(ignored.status(), StatusCode::OK);
    assert_eq!(ignored.bytes().await.unwrap().len(), 1000);
}

// ---- lab routes ---------------------------------------------------------

#[tokio::test]
async fn lab_routes_exist_only_in_lab_mode() {
    let dir = tempfile::tempdir().unwrap();
    let off = Harness::start(dir.path(), false, vec![]).await;
    for path in ["/lab", "/lab/whoami", "/lab/lab.js", "/lab/guide.js"] {
        let res = off.client.get(off.url(path)).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
    }
    let res = off
        .client
        .post(off.url("/lab/setup"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let page = off.client.get(off.url("/")).send().await.unwrap();
    assert!(!page.text().await.unwrap().contains("/lab/"));
    // Without lab mode, ?k= is never a credential.
    let res = off
        .client
        .get(off.url("/api/v1/info?k=apa-saja"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    let dir = tempfile::tempdir().unwrap();
    let on = Harness::start(dir.path(), true, vec![]).await;
    let page = on.client.get(on.url("/lab")).send().await.unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let csp = page.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .to_string();
    assert!(csp.contains("media-src 'self'") && !csp.contains("unsafe-inline"));
    assert!(page.text().await.unwrap().contains("QuickDrop Lab"));
    let js = on.client.get(on.url("/lab/lab.js")).send().await.unwrap();
    assert!(
        js.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/javascript")
    );
}

#[tokio::test]
async fn cookie_and_key_stand_in_for_the_bearer_token() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), true, vec![]).await;

    let res = h.client.post(h.url("/lab/setup")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    let res = h
        .client
        .post(h.url("/lab/setup"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let set_cookie = res.headers()["set-cookie"].to_str().unwrap().to_string();
    assert!(set_cookie.contains("HttpOnly") && set_cookie.contains("SameSite=Strict"));
    let cookie = set_cookie.split(';').next().unwrap().to_string();
    let key = res.json::<Value>().await.unwrap()["key"]
        .as_str()
        .unwrap()
        .to_string();

    // Cookie only.
    let res = h
        .client
        .get(h.url("/api/v1/info"))
        .header("Cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // ?k= only.
    let res = h
        .client
        .get(h.url(&format!("/api/v1/info?k={key}")))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // Wrong values are refused.
    let res = h
        .client
        .get(h.url("/api/v1/info?k=tebakan-tebakan-tebakan"))
        .header("Cookie", "qd_lab=tebakan")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    let who: Value = h
        .client
        .get(h.url(&format!("/lab/whoami?k={key}")))
        .header("Cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(who["cookie"], true);
    assert_eq!(who["key"], true);
    assert_eq!(who["bearer"], false);

    let nobody: Value = h
        .client
        .get(h.url("/lab/whoami"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(nobody["cookie"], false);
    assert_eq!(nobody["key"], false);
}

#[tokio::test]
async fn reports_and_probes_are_written_to_the_results_file() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), true, vec![]).await;

    let report = serde_json::json!({
        "kind": "manual",
        "summary": "S1.7a: Berhasil\nbaris kedua",
        "data": { "id": "S1.7a" }
    });
    let res = h
        .client
        .post(h.url("/lab/report"))
        .json(&report)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let res = h
        .client
        .post(h.url("/lab/report"))
        .bearer_auth(TOKEN)
        .json(&report)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);

    // The Home Screen probe needs no credentials.
    let probe = serde_json::json!({
        "mode": "A", "standalone": true, "local_token": false, "local_mark": false
    });
    let res = h
        .client
        .post(h.url("/lab/home-probe"))
        .json(&probe)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);

    let oversized = serde_json::json!({
        "kind": "x", "summary": "y", "data": "z".repeat(40_000)
    });
    let res = h
        .client
        .post(h.url("/lab/report"))
        .bearer_auth(TOKEN)
        .json(&oversized)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);

    let lines = h.result_lines();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["kind"], "manual");
    // Control characters are stripped from summaries.
    assert_eq!(lines[0]["summary"], "S1.7a: Berhasilbaris kedua");
    assert_eq!(lines[0]["data"]["id"], "S1.7a");
    assert_eq!(lines[1]["kind"], "home-probe");
    assert!(
        lines[1]["summary"]
            .as_str()
            .unwrap()
            .contains("TIDAK masuk")
    );
    assert_eq!(lines[1]["data"]["standalone"], true);

    let events = h.recorder.events.lock().unwrap();
    assert!(events.iter().any(|e| matches!(
        e,
        BridgeEvent::LabReport { kind, .. } if kind == "home-probe"
    )));
}

#[tokio::test]
async fn resumable_upload_round_trip() {
    const MB: usize = 1024 * 1024;
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), true, vec![]).await;
    let content = png_like(3 * MB + 123);
    let id = h.create_upload("..\\foto besar.png", content.len()).await;

    let res = h.patch(&id, 0, &content[..MB]).await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert_eq!(header_number(&res, "upload-offset"), Some(MB));
    assert_eq!(h.head(&id).await, (StatusCode::OK, Some(MB)));

    // A chunk at the wrong offset changes nothing and reports the right one.
    let res = h.patch(&id, 0, &content[..MB]).await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert_eq!(header_number(&res, "upload-offset"), Some(MB));

    // Nothing is visible in the download folder until the upload completes.
    let visible = |dir: &Path| -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| !name.ends_with(".qdpart"))
            .collect()
    };
    assert!(visible(&h.inbox).is_empty());

    let res = h.patch(&id, MB, &content[MB..]).await;
    assert_eq!(res.status(), StatusCode::OK);
    let done: Value = res.json().await.unwrap();
    assert_eq!(done["done"], true);
    assert_eq!(done["name"], "foto besar.png");
    assert_eq!(
        std::fs::read(h.inbox.join("foto besar.png")).unwrap(),
        content
    );
    assert_eq!(visible(&h.inbox), vec!["foto besar.png"]);
    assert_eq!(h.head(&id).await.0, StatusCode::NOT_FOUND);

    // It is listed with its detected format and offered back for download.
    let received: Value = h
        .client
        .get(h.url("/lab/received"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(received["files"][0]["format"], "PNG");
    assert_eq!(received["files"][0]["via"], "chunk");
    let outbox: Value = h
        .client
        .get(h.url("/api/v1/outbox"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(outbox["files"][0]["name"], "foto besar.png");
    let back = h
        .client
        .get(outbox["files"][0]["url"].as_str().unwrap())
        .header("Range", "bytes=0-7")
        .send()
        .await
        .unwrap();
    assert_eq!(back.bytes().await.unwrap().as_ref(), &content[..8]);

    let kinds: Vec<String> = h
        .result_lines()
        .iter()
        .map(|line| line["kind"].as_str().unwrap().to_string())
        .collect();
    assert!(kinds.contains(&"upload".to_string()), "{kinds:?}");
}

/// The case the lab exists for: the phone drops the connection in the middle
/// of a chunk (screen locked). The bytes that arrived must be kept, and the
/// upload must continue from there.
#[tokio::test]
async fn interrupted_chunk_keeps_its_progress() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), true, vec![]).await;
    let content = png_like(2_000_000);
    let id = h.create_upload("video.mov", content.len()).await;

    // Announce the whole file, send 700 kB, then hang up.
    let mut socket = tokio::net::TcpStream::connect(h.addr).await.unwrap();
    let head = format!(
        "PATCH /lab/uploads/{id} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {TOKEN}\r\n\
         Upload-Offset: 0\r\nContent-Length: {}\r\n\r\n",
        h.addr,
        content.len()
    );
    socket.write_all(head.as_bytes()).await.unwrap();
    socket.write_all(&content[..700_000]).await.unwrap();
    socket.shutdown().await.unwrap();
    drop(socket);

    let mut offset = 0;
    for _ in 0..200 {
        if let (StatusCode::OK, Some(n)) = h.head(&id).await {
            if n > 0 {
                offset = n;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        offset, 700_000,
        "bytes received before the drop must be kept"
    );

    let res = h.patch(&id, offset, &content[offset..]).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(std::fs::read(h.inbox.join("video.mov")).unwrap(), content);
}

#[tokio::test]
async fn upload_sessions_can_be_cancelled_and_reject_overflow() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), true, vec![]).await;

    let id = h.create_upload("a.bin", 10).await;
    // More bytes than announced: refused, session still usable.
    let res = h.patch(&id, 0, &[1u8; 11]).await;
    assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(h.head(&id).await, (StatusCode::OK, Some(0)));

    let res = h
        .client
        .delete(h.url(&format!("/lab/uploads/{id}")))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert_eq!(h.head(&id).await.0, StatusCode::NOT_FOUND);
    // The temporary file is gone too.
    assert_eq!(std::fs::read_dir(&h.inbox).unwrap().count(), 0);

    // An empty file completes with one empty chunk.
    let id = h.create_upload("kosong.txt", 0).await;
    let res = h.patch(&id, 0, &[]).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(
        std::fs::read(h.inbox.join("kosong.txt"))
            .unwrap()
            .is_empty()
    );

    // A missing Upload-Offset header is a client error.
    let id = h.create_upload("b.bin", 4).await;
    let res = h
        .client
        .patch(h.url(&format!("/lab/uploads/{id}")))
        .bearer_auth(TOKEN)
        .body("abcd")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

/// In lab mode the main page brings the on-screen guide along, and the PC
/// notes that a phone asked for it.
#[tokio::test]
async fn the_main_page_carries_the_guide_in_lab_mode() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), true, vec![]).await;
    let page = h.client.get(h.url("/")).send().await.unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let csp = page.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .to_string();
    assert!(csp.contains("script-src 'self'") && !csp.contains("unsafe-inline"));
    let html = page.text().await.unwrap();
    let app = html.find("<script src=\"/app.js\"></script>").unwrap();
    let guide = html
        .find("<script src=\"/lab/guide.js\"></script>")
        .unwrap();
    assert!(app < guide, "the guide needs the token app.js stores");
    assert_eq!(html.matches("</body>").count(), 1);

    let js = h.client.get(h.url("/lab/guide.js")).send().await.unwrap();
    assert!(
        js.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/javascript")
    );
    let lines = h.result_lines();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["kind"], "halaman");
}
