//! HTTP-level tests of the iPhone bridge, as a Shortcut or Safari would call it.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};

use qd_iosbridge::{
    Bridge, BridgeConfig, BridgeEvent, BridgeHandler, ConsentFuture, UploadRequest,
};
use reqwest::StatusCode;
use reqwest::multipart::{Form, Part};
use serde_json::Value;

const TOKEN: &str = "test-token-0123456789AB";

struct Recorder {
    accept: bool,
    events: Mutex<Vec<BridgeEvent>>,
}

impl BridgeHandler for Recorder {
    fn on_event(&self, event: BridgeEvent) {
        self.events.lock().unwrap().push(event);
    }

    fn confirm_upload(&self, _request: UploadRequest) -> ConsentFuture {
        let accept = self.accept;
        Box::pin(async move { accept })
    }
}

struct Harness {
    base: String,
    client: reqwest::Client,
    recorder: Arc<Recorder>,
}

impl Harness {
    async fn start(dir: &Path, configure: impl FnOnce(&mut BridgeConfig), accept: bool) -> Self {
        let mut config = BridgeConfig::new("PC Uji", dir.join("masuk"), TOKEN);
        config.bind_addr = "127.0.0.1:0".parse::<SocketAddr>().unwrap();
        config.hostname = None;
        configure(&mut config);
        let recorder = Arc::new(Recorder {
            accept,
            events: Mutex::new(Vec::new()),
        });
        let bridge = Bridge::bind(config, recorder.clone()).await.unwrap();
        let base = format!("http://{}", bridge.local_addr().unwrap());
        tokio::spawn(bridge.run());
        Self {
            base,
            client: reqwest::Client::new(),
            recorder,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    fn events(&self) -> Vec<BridgeEvent> {
        self.recorder.events.lock().unwrap().clone()
    }
}

fn saved_files(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn page_is_public_with_strict_headers() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), |_| {}, true).await;

    let res = h.client.get(h.url("/")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let csp = res.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .to_string();
    assert!(csp.contains("script-src 'self'"));
    assert!(!csp.contains("unsafe-inline"));
    assert_eq!(res.headers()["x-content-type-options"], "nosniff");
    assert!(res.text().await.unwrap().contains("QuickDrop"));

    let js = h.client.get(h.url("/app.js")).send().await.unwrap();
    assert_eq!(js.status(), StatusCode::OK);
    assert!(
        js.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/javascript")
    );
}

#[tokio::test]
async fn api_requires_token() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), |_| {}, true).await;

    let res = h.client.get(h.url("/api/v1/info")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    let res = h
        .client
        .put(h.url("/api/v1/upload/a.txt"))
        .bearer_auth("wrong-token-wrong-token")
        .body("x")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    assert!(saved_files(&dir.path().join("masuk")).is_empty());

    let info: Value = h
        .client
        .get(h.url("/api/v1/info"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(info["name"], "PC Uji");
}

#[tokio::test]
async fn raw_upload_is_saved_with_sanitized_name() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), |_| {}, true).await;
    let content: Vec<u8> = (0..3_500_000u32).map(|i| (i % 253) as u8).collect();

    // "..\evil.exe", percent-encoded as Safari would send it.
    let res = h
        .client
        .put(h.url("/api/v1/upload/..%5Cevil.exe"))
        .bearer_auth(TOKEN)
        .body(content.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["saved"][0]["name"], "evil.exe");
    assert_eq!(body["saved"][0]["bytes"], content.len());

    let inbox = dir.path().join("masuk");
    assert_eq!(saved_files(&inbox), vec!["evil.exe"]);
    assert_eq!(std::fs::read(inbox.join("evil.exe")).unwrap(), content);
    assert!(h.events().iter().any(|e| matches!(
        e,
        BridgeEvent::FileSaved {
            dangerous: true,
            ..
        }
    )));
}

#[tokio::test]
async fn multipart_upload_like_a_shortcut() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), |_| {}, true).await;

    let form = Form::new()
        .part(
            "file",
            Part::bytes(b"heic bytes".to_vec()).file_name("IMG_0001.HEIC"),
        )
        .part(
            "file",
            Part::bytes(vec![7u8; 2_000_000]).file_name("IMG_0002.MOV"),
        )
        .text("text", "https://example.com/dari-iphone");
    let res = h
        .client
        .post(h.url("/api/v1/upload"))
        .bearer_auth(TOKEN)
        .multipart(form)
        .send()
        .await
        .unwrap();
    assert_eq!(
        res.status(),
        StatusCode::OK,
        "{}",
        res.text().await.unwrap()
    );

    let inbox = dir.path().join("masuk");
    assert_eq!(saved_files(&inbox), vec!["IMG_0001.HEIC", "IMG_0002.MOV"]);
    assert_eq!(
        std::fs::read(inbox.join("IMG_0001.HEIC")).unwrap(),
        b"heic bytes"
    );
    assert_eq!(
        std::fs::read(inbox.join("IMG_0002.MOV")).unwrap().len(),
        2_000_000
    );
    assert!(h.events().iter().any(|e| matches!(
        e,
        BridgeEvent::TextReceived { text, .. } if text == "https://example.com/dari-iphone"
    )));
}

#[tokio::test]
async fn text_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), |_| {}, true).await;
    let res = h
        .client
        .post(h.url("/api/v1/text"))
        .bearer_auth(TOKEN)
        .body("halo dari iPhone")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(h.events().iter().any(|e| matches!(
        e,
        BridgeEvent::TextReceived { text, .. } if text == "halo dari iPhone"
    )));
}

#[tokio::test]
async fn outbox_lists_and_downloads_by_key() {
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("Laporan Akhir.pdf");
    std::fs::write(&shared, b"%PDF-1.7 isi").unwrap();
    let h = Harness::start(dir.path(), |c| c.outbox = vec![shared.clone()], true).await;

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
    let entry = &list["files"][0];
    assert_eq!(entry["name"], "Laporan Akhir.pdf");
    let url = entry["url"].as_str().unwrap();
    assert!(url.starts_with(&h.base));
    assert!(url.ends_with("/Laporan%20Akhir.pdf"));

    // The key in the URL is the credential; no Authorization header needed.
    let res = h.client.get(url).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "application/pdf");
    assert!(
        res.headers()["content-disposition"]
            .to_str()
            .unwrap()
            .contains("filename*=UTF-8''Laporan%20Akhir.pdf")
    );
    assert_eq!(res.bytes().await.unwrap().as_ref(), b"%PDF-1.7 isi");

    let res = h
        .client
        .get(h.url("/d/tebakan-kunci/Laporan%20Akhir.pdf"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn repeated_bad_tokens_lock_out_the_ip() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), |_| {}, true).await;
    for _ in 0..10 {
        let res = h
            .client
            .get(h.url("/api/v1/info"))
            .bearer_auth("tebak-tebak-tebak-tebak")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }
    // Even the right token is refused during the lockout.
    let res = h
        .client
        .get(h.url("/api/v1/info"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn confirm_mode_decline_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), |c| c.confirm_uploads = true, false).await;
    let res = h
        .client
        .put(h.url("/api/v1/upload/rahasia.txt"))
        .bearer_auth(TOKEN)
        .body("isi")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert!(saved_files(&dir.path().join("masuk")).is_empty());
}

#[tokio::test]
async fn drops_can_be_added_and_removed_while_running() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.txt");
    let b = dir.path().join("b.txt");
    std::fs::write(&a, b"isi a").unwrap();
    std::fs::write(&b, b"isi b").unwrap();

    let mut config = BridgeConfig::new("PC Uji", dir.path().join("masuk"), TOKEN);
    config.bind_addr = "127.0.0.1:0".parse::<SocketAddr>().unwrap();
    config.hostname = None;
    let recorder = Arc::new(Recorder {
        accept: true,
        events: Mutex::new(Vec::new()),
    });
    let bridge = Bridge::bind(config, recorder.clone()).await.unwrap();
    let base = format!("http://{}", bridge.local_addr().unwrap());
    let handle = bridge.handle();
    tokio::spawn(bridge.run());
    let client = reqwest::Client::new();
    let listing = || async {
        client
            .get(format!("{base}/api/v1/outbox"))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };

    assert!(handle.drops().is_empty());
    assert_eq!(listing().await["files"].as_array().unwrap().len(), 0);

    // A drop added after start-up shows up without restarting anything.
    let first = handle.add_drop(&[a.clone(), b.clone()], None).unwrap();
    assert_eq!(first.items.len(), 2);
    let files = listing().await["files"].as_array().unwrap().clone();
    let names: Vec<&str> = files.iter().map(|f| f["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["a.txt", "b.txt"]);

    // A range request is a preview and does not count as fetching.
    let url_a = files[0]["url"].as_str().unwrap();
    let url_b = files[1]["url"].as_str().unwrap();
    let preview = client
        .get(url_a)
        .header("Range", "bytes=0-1")
        .send()
        .await
        .unwrap();
    assert_eq!(preview.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(handle.drops()[0].fetched_items(), 0);

    assert_eq!(
        client
            .get(url_a)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap()
            .as_ref(),
        b"isi a"
    );
    assert_eq!(handle.drops()[0].fetched_items(), 1);
    assert!(!handle.drops()[0].is_fetched());
    client
        .get(url_b)
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert!(handle.drops()[0].is_fetched());
    let fetched_events = recorder
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|e| matches!(e, BridgeEvent::DropFetched { id } if *id == first.id))
        .count();
    assert_eq!(fetched_events, 1);

    // Removing the drop invalidates its links.
    assert!(handle.remove_drop(first.id));
    assert!(!handle.remove_drop(first.id));
    assert_eq!(
        client.get(url_a).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(listing().await["files"].as_array().unwrap().len(), 0);

    // Expired drops disappear on their own; bad input is refused.
    handle
        .add_drop(std::slice::from_ref(&a), Some(std::time::Duration::ZERO))
        .unwrap();
    assert!(handle.drops().is_empty());
    assert!(handle.add_drop(&[], None).is_err());
    assert!(handle.add_drop(&[dir.path().to_path_buf()], None).is_err());
    assert!(
        handle
            .add_drop(&[dir.path().join("tidak-ada.txt")], None)
            .is_err()
    );
}

/// A bridge without a shared token: phones pair one by one.
async fn start_paired_bridge(
    dir: &std::path::Path,
) -> (String, qd_iosbridge::BridgeHandle, Arc<Recorder>) {
    let mut config =
        BridgeConfig::with_devices("PC Uji", dir.join("masuk"), dir.join("devices.json"));
    config.bind_addr = "127.0.0.1:0".parse::<SocketAddr>().unwrap();
    config.hostname = None;
    let recorder = Arc::new(Recorder {
        accept: true,
        events: Mutex::new(Vec::new()),
    });
    let bridge = Bridge::bind(config, recorder.clone()).await.unwrap();
    let base = format!("http://{}", bridge.local_addr().unwrap());
    let handle = bridge.handle();
    tokio::spawn(bridge.run());
    (base, handle, recorder)
}

async fn pair(client: &reqwest::Client, base: &str, code: &str, name: &str) -> reqwest::Response {
    client
        .post(format!("{base}/api/v2/pair"))
        .json(&serde_json::json!({ "code": code, "name": name }))
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn phones_pair_with_a_one_time_code_and_get_their_own_token() {
    let dir = tempfile::tempdir().unwrap();
    let (base, handle, recorder) = start_paired_bridge(dir.path()).await;
    let client = reqwest::Client::new();
    let info = |token: String| {
        let request = client.get(format!("{base}/api/v1/info")).bearer_auth(token);
        async move { request.send().await.unwrap() }
    };

    // Nothing pairs before a code is offered, and there is no shared token.
    assert!(handle.supports_pairing());
    assert_eq!(
        pair(&client, &base, "apa-saja", "iPhone").await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        info(TOKEN.to_string()).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(info(String::new()).await.status(), StatusCode::UNAUTHORIZED);

    let code = handle
        .start_pairing(std::time::Duration::from_secs(300))
        .unwrap();
    assert!(handle.pairing_time_left().is_some());
    let res = pair(&client, &base, &code, "iPhone Andi").await;
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["device_name"], "iPhone Andi");
    assert_eq!(body["pc_name"], "PC Uji");
    let first_token = body["token"].as_str().unwrap().to_string();
    let first_id = body["device_id"].as_u64().unwrap();

    // The code is used up, and it is not a token itself.
    assert_eq!(
        pair(&client, &base, &code, "lain").await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(info(code.clone()).await.status(), StatusCode::UNAUTHORIZED);
    assert!(handle.pairing_time_left().is_none());

    // The device's token works and identifies it.
    let res = info(first_token.clone()).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.json::<Value>().await.unwrap()["device_id"], first_id);
    let upload = client
        .put(format!("{base}/api/v1/upload/a.txt"))
        .bearer_auth(&first_token)
        .body("isi")
        .send()
        .await
        .unwrap();
    assert_eq!(upload.status(), StatusCode::OK);

    // A second phone gets a different token.
    let code = handle
        .start_pairing(std::time::Duration::from_secs(300))
        .unwrap();
    let body: Value = pair(&client, &base, &code, "iPad")
        .await
        .json()
        .await
        .unwrap();
    let second_token = body["token"].as_str().unwrap().to_string();
    assert_ne!(second_token, first_token);
    let names: Vec<String> = handle.devices().into_iter().map(|d| d.name).collect();
    assert_eq!(names, vec!["iPhone Andi", "iPad"]);

    // Revoking one phone leaves the other working.
    assert_eq!(
        handle.revoke_device(first_id).unwrap().unwrap().name,
        "iPhone Andi"
    );
    assert_eq!(info(first_token).await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(info(second_token).await.status(), StatusCode::OK);
    assert!(handle.revoke_device(first_id).unwrap().is_none());

    let paired = recorder
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|e| matches!(e, BridgeEvent::DevicePaired { .. }))
        .count();
    assert_eq!(paired, 2);
    // Tokens never reach the device file.
    let stored = std::fs::read_to_string(dir.path().join("devices.json")).unwrap();
    assert!(stored.contains("iPad") && !stored.contains("iPhone Andi"));
    assert!(!stored.contains(body["token"].as_str().unwrap()));
}

#[tokio::test]
async fn guessing_pairing_codes_locks_the_address_out() {
    let dir = tempfile::tempdir().unwrap();
    let (base, handle, _recorder) = start_paired_bridge(dir.path()).await;
    let client = reqwest::Client::new();
    let code = handle
        .start_pairing(std::time::Duration::from_secs(300))
        .unwrap();
    for i in 0..10 {
        let res = pair(&client, &base, &format!("tebakan-{i}"), "x").await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }
    // Even the right code is refused during the lockout, and stays unused.
    let res = pair(&client, &base, &code, "x").await;
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(handle.devices().is_empty());
    assert!(handle.pairing_time_left().is_some());
}

#[tokio::test]
async fn shared_token_bridges_do_not_offer_pairing() {
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::start(dir.path(), |_| {}, true).await;
    let res = h
        .client
        .post(h.url("/api/v2/pair"))
        .json(&serde_json::json!({ "code": "x", "name": "y" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    // The shared token keeps working, and reports no device id.
    let info: Value = h
        .client
        .get(h.url("/api/v1/info"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(info["device_id"].is_null());
}
