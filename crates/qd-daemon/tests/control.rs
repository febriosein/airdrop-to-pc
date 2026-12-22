//! The daemon driven the way its clients drive it: control commands over an
//! in-memory stream, real HTTP to the iPhone bridge, and real Quick Share
//! transfers to the receiver.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use qd_daemon::{Daemon, DaemonConfig, StartOptions};
use qd_ipc::{
    ActivityEntry, Channel, Client, ClientError, Command, DeviceSummary, DropSummary, ErrorCode,
    PairInfo, PendingRequest, QuickShareStatus, Status, VisibilityMode, read_line, write_line,
};
use qd_quickshare::{OutgoingFile, send_to};
use serde_json::{Value, json};
use tokio::io::{BufReader, DuplexStream};

const SECRET: &str = "rahasia-kendali-untuk-test";

struct Harness {
    daemon: Arc<Daemon>,
    dir: tempfile::TempDir,
    http: reqwest::Client,
}

impl Harness {
    async fn start(window: Duration, configure: impl FnOnce(&mut DaemonConfig)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut config = DaemonConfig {
            device_name: "PC Uji".into(),
            download_dir: dir.path().join("masuk"),
            bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
            iphone_port: 0,
            mdns: false,
            ..DaemonConfig::default()
        };
        configure(&mut config);
        let mut options = StartOptions::new(config, dir.path().join("devices.json"), SECRET.into());
        options.visible_window = window;
        Self {
            daemon: Arc::new(Daemon::start(options).await.unwrap()),
            dir,
            http: reqwest::Client::new(),
        }
    }

    /// A raw control connection, before `hello`.
    fn raw(&self) -> DuplexStream {
        let (client_side, daemon_side) = tokio::io::duplex(256 * 1024);
        let daemon = self.daemon.clone();
        tokio::spawn(async move { daemon.serve(daemon_side).await });
        client_side
    }

    async fn client(&self) -> Client<DuplexStream> {
        Client::connect(self.raw(), SECRET).await.unwrap()
    }

    fn bridge(&self) -> String {
        format!("http://127.0.0.1:{}", self.daemon.status().iphone.port)
    }

    fn inbox(&self) -> PathBuf {
        self.dir.path().join("masuk")
    }

    /// Pairs a phone the way the web page does, and returns its token.
    async fn pair_phone(&self, client: &mut Client<DuplexStream>, name: &str) -> String {
        let pair: PairInfo = client.call(Command::Pair).await.unwrap();
        let (base, code) = pair.page_urls[0].split_once("/#c=").unwrap();
        let res = self
            .http
            .post(format!("{base}/api/v2/pair"))
            .json(&json!({ "code": code, "name": name }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let body: Value = res.json().await.unwrap();
        body["token"].as_str().unwrap().to_string()
    }

    fn quick_share_addr(&self) -> SocketAddr {
        let port = self.daemon.status().quick_share.unwrap().port;
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)
    }
}

/// Sends one raw line and returns the daemon's answer and whether the
/// connection was closed afterwards.
async fn raw_exchange(stream: DuplexStream, line: Value) -> (Value, bool) {
    let (reader, mut writer) = tokio::io::split(stream);
    let mut reader = BufReader::new(reader);
    write_line(&mut writer, &line).await.unwrap();
    let answer = read_line(&mut reader).await.unwrap().expect("an answer");
    let closed = tokio::time::timeout(Duration::from_millis(300), read_line(&mut reader))
        .await
        .map(|next| matches!(next, Ok(None) | Err(_)))
        .unwrap_or(false);
    (serde_json::from_slice(&answer).unwrap(), closed)
}

fn daemon_error<T: std::fmt::Debug>(result: Result<T, ClientError>) -> ErrorCode {
    match result {
        Err(ClientError::Daemon { code, .. }) => code,
        other => panic!("expected a daemon error, got {other:?}"),
    }
}

async fn wait_for_pending(client: &mut Client<DuplexStream>) -> PendingRequest {
    for _ in 0..200 {
        let pending: Vec<PendingRequest> = client.call(Command::Pending).await.unwrap();
        if let Some(first) = pending.into_iter().next() {
            return first;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    panic!("no request showed up");
}

#[tokio::test]
async fn hello_with_the_secret_is_required() {
    let h = Harness::start(Duration::from_secs(600), |_| {}).await;

    let (answer, closed) = raw_exchange(h.raw(), json!({"id": 1, "cmd": "status"})).await;
    assert_eq!(answer["error"]["code"], "unauthorized");
    assert!(closed);

    let hello = |protocol: u32, secret: &str| json!({"id": 1, "cmd": "hello", "protocol": protocol, "secret": secret});
    let (answer, closed) = raw_exchange(h.raw(), hello(1, "salah")).await;
    assert_eq!(answer["error"]["code"], "unauthorized");
    assert!(closed);

    let (answer, closed) = raw_exchange(h.raw(), hello(99, SECRET)).await;
    assert_eq!(answer["error"]["code"], "unsupported-protocol");
    assert!(closed);

    let (answer, closed) = raw_exchange(h.raw(), json!("bukan permintaan")).await;
    assert_eq!(answer["error"]["code"], "bad-request");
    assert!(closed);

    let (answer, closed) = raw_exchange(h.raw(), hello(1, SECRET)).await;
    assert_eq!(answer["ok"]["protocol"], 1);
    assert!(!closed);
    assert!(Client::connect(h.raw(), "salah").await.is_err());
}

#[tokio::test]
async fn malformed_lines_after_hello_do_not_end_the_session() {
    let h = Harness::start(Duration::from_secs(600), |_| {}).await;
    let (reader, mut writer) = tokio::io::split(h.raw());
    let mut reader = BufReader::new(reader);
    let mut exchange = async |line: Value| -> Value {
        write_line(&mut writer, &line).await.unwrap();
        serde_json::from_slice(&read_line(&mut reader).await.unwrap().unwrap()).unwrap()
    };
    let hello = json!({"id": 1, "cmd": "hello", "protocol": 1, "secret": SECRET});
    assert!(exchange(hello).await["ok"].is_object());
    assert_eq!(
        exchange(json!({"id": 2})).await["error"]["code"],
        "bad-request"
    );
    assert_eq!(
        exchange(json!({"id": 3, "cmd": "apa-ini"})).await["error"]["code"],
        "bad-request"
    );
    // A second hello is not a valid command any more.
    let again = json!({"id": 4, "cmd": "hello", "protocol": 1, "secret": SECRET});
    assert_eq!(exchange(again).await["error"]["code"], "bad-request");
    assert_eq!(
        exchange(json!({"id": 5, "cmd": "status"})).await["ok"]["device_name"],
        "PC Uji"
    );
}

#[tokio::test]
async fn status_and_pairing_details() {
    let h = Harness::start(Duration::from_secs(600), |_| {}).await;
    let mut client = h.client().await;

    let status: Status = client.call(Command::Status).await.unwrap();
    assert_eq!(status.device_name, "PC Uji");
    assert_eq!(status.protocol, 1);
    assert_eq!(status.download_dir, h.inbox());
    let quick_share = status.quick_share.unwrap();
    assert_eq!(quick_share.visibility, VisibilityMode::Off);
    assert_ne!(quick_share.port, 0);
    assert_ne!(status.iphone.port, 0);
    assert_eq!(status.iphone.local_url, None, "mDNS is off in tests");
    assert_eq!(status.pending_requests, 0);
    assert_eq!(status.active_drops, 0);
    assert_eq!(status.open_pages, 0);

    assert_eq!(status.paired_devices, 0);
    assert_eq!(status.pairing_seconds_left, None);
}

#[tokio::test]
async fn phones_are_paired_listed_and_revoked() {
    let h = Harness::start(Duration::from_secs(600), |_| {}).await;
    let mut client = h.client().await;
    let mut watcher = h.client().await;
    let _: Value = watcher.call(Command::Subscribe).await.unwrap();
    let info_status = |token: String| {
        let request = h
            .http
            .get(format!("{}/api/v1/info", h.bridge()))
            .bearer_auth(token);
        async move { request.send().await.unwrap().status() }
    };

    // Opening a pairing window gives a one-time address.
    let pair: PairInfo = client.call(Command::Pair).await.unwrap();
    assert_eq!(pair.expires_in_seconds, 300);
    let prefix = format!("{}/#c=", h.bridge());
    assert!(
        pair.page_urls[0].starts_with(&prefix),
        "{:?}",
        pair.page_urls
    );
    let status: Status = client.call(Command::Status).await.unwrap();
    assert!(status.pairing_seconds_left.is_some());

    // A newer window invalidates the older QR.
    let old_code = pair.page_urls[0][prefix.len()..].to_string();
    let first_token = h.pair_phone(&mut client, "iPhone").await;
    let stale = h
        .http
        .post(format!("{}/api/v2/pair", h.bridge()))
        .json(&json!({ "code": old_code, "name": "penyusup" }))
        .send()
        .await
        .unwrap();
    assert_eq!(stale.status(), 401);

    let second_token = h.pair_phone(&mut client, "iPad").await;
    let devices: Vec<DeviceSummary> = client.call(Command::Devices).await.unwrap();
    let names: Vec<&str> = devices.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, vec!["iPhone", "iPad"]);
    let status: Status = client.call(Command::Status).await.unwrap();
    assert_eq!(status.paired_devices, 2);
    assert_eq!(
        status.pairing_seconds_left, None,
        "the window closes once used"
    );
    assert_eq!(info_status(first_token.clone()).await, 200);

    // The event stream reports each pairing.
    let mut paired = Vec::new();
    while paired.len() < 2 {
        let event = watcher.next_event().await.unwrap().unwrap();
        if event.kind == "device-paired" {
            paired.push(event.message);
        }
    }
    assert!(paired[0].contains("iPhone") && paired[1].contains("iPad"));

    // Revoking one phone does not disturb the other.
    let _: Value = client
        .call(Command::DeviceRevoke {
            device: devices[0].id,
        })
        .await
        .unwrap();
    assert_eq!(info_status(first_token).await, 401);
    assert_eq!(info_status(second_token).await, 200);
    let again = client
        .call::<Value>(Command::DeviceRevoke {
            device: devices[0].id,
        })
        .await;
    assert_eq!(daemon_error(again), ErrorCode::NotFound);

    // A cancelled window stops accepting its code.
    let pair: PairInfo = client.call(Command::Pair).await.unwrap();
    let code = pair.page_urls[0][prefix.len()..].to_string();
    let cancelled: Value = client.call(Command::PairCancel).await.unwrap();
    assert_eq!(cancelled["cancelled"], true);
    let late = h
        .http
        .post(format!("{}/api/v2/pair", h.bridge()))
        .json(&json!({ "code": code, "name": "terlambat" }))
        .send()
        .await
        .unwrap();
    assert_eq!(late.status(), 401);
    let nothing: Value = client.call(Command::PairCancel).await.unwrap();
    assert_eq!(nothing["cancelled"], false);
}

#[tokio::test]
async fn paired_phones_survive_a_daemon_restart() {
    let dir = tempfile::tempdir().unwrap();
    let devices = dir.path().join("devices.json");
    let start = || async {
        let config = DaemonConfig {
            device_name: "PC Uji".into(),
            download_dir: dir.path().join("masuk"),
            bind: IpAddr::V4(Ipv4Addr::LOCALHOST),
            iphone_port: 0,
            mdns: false,
            quick_share: false,
            ..DaemonConfig::default()
        };
        Daemon::start(StartOptions::new(config, devices.clone(), SECRET.into()))
            .await
            .unwrap()
    };
    let http = reqwest::Client::new();

    let first = start().await;
    let pair = first.start_pairing().unwrap();
    let (base, code) = pair.page_urls[0].split_once("/#c=").unwrap();
    let body: Value = http
        .post(format!("{base}/api/v2/pair"))
        .json(&json!({ "code": code, "name": "iPhone" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = body["token"].as_str().unwrap().to_string();
    drop(first);

    let second = start().await;
    assert_eq!(second.status().paired_devices, 1);
    let base = format!("http://127.0.0.1:{}", second.status().iphone.port);
    let res = http
        .get(format!("{base}/api/v1/info"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
}

#[tokio::test]
async fn pushed_files_reach_the_phone_and_report_back() {
    let h = Harness::start(Duration::from_secs(600), |_| {}).await;
    let mut client = h.client().await;
    let file = h.dir.path().join("Laporan.pdf");
    std::fs::write(&file, b"%PDF isi").unwrap();
    let token = h.pair_phone(&mut client, "iPhone").await;

    let pushed: DropSummary = client
        .call(Command::Push {
            paths: vec![file.clone()],
            ttl_seconds: None,
        })
        .await
        .unwrap();
    assert_eq!(pushed.items[0].name, "Laporan.pdf");
    assert_eq!(pushed.fetched_items, 0);
    let expires = pushed.expires_in_seconds.unwrap();
    assert!((86_000..=86_400).contains(&expires), "{expires}");

    // The phone lists and downloads it.
    let listing: Value = h
        .http
        .get(format!("{}/api/v1/outbox", h.bridge()))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let url = listing["files"][0]["url"].as_str().unwrap();
    assert_eq!(
        h.http
            .get(url)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap()
            .as_ref(),
        b"%PDF isi"
    );

    let drops: Vec<DropSummary> = client.call(Command::Drops).await.unwrap();
    assert_eq!(drops.len(), 1);
    assert_eq!(drops[0].fetched_items, 1);
    let activity: Vec<ActivityEntry> = client
        .call(Command::Activity { limit: None })
        .await
        .unwrap();
    let kinds: Vec<&str> = activity.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(
        kinds,
        vec![
            "started",
            "pairing-started",
            "device-paired",
            "drop-created",
            "download",
            "drop-fetched"
        ]
    );
    assert_eq!(activity[5].drop, Some(pushed.id));

    // Withdrawing it kills the link.
    let _: Value = client
        .call(Command::DropRemove { drop: pushed.id })
        .await
        .unwrap();
    assert_eq!(h.http.get(url).send().await.unwrap().status(), 404);
    assert_eq!(
        daemon_error(
            client
                .call::<Value>(Command::DropRemove { drop: pushed.id })
                .await
        ),
        ErrorCode::NotFound
    );

    // Bad input is refused with a reason.
    let relative = Command::Push {
        paths: vec![PathBuf::from("Laporan.pdf")],
        ttl_seconds: None,
    };
    assert_eq!(
        daemon_error(client.call::<Value>(relative).await),
        ErrorCode::BadRequest
    );
    let missing = Command::Push {
        paths: vec![h.dir.path().join("tidak-ada.txt")],
        ttl_seconds: None,
    };
    assert_eq!(
        daemon_error(client.call::<Value>(missing).await),
        ErrorCode::BadRequest
    );

    // ttl 0 keeps the drop until it is removed.
    let kept: DropSummary = client
        .call(Command::Push {
            paths: vec![file],
            ttl_seconds: Some(0),
        })
        .await
        .unwrap();
    assert_eq!(kept.expires_in_seconds, None);
}

#[tokio::test]
async fn iphone_uploads_wait_for_a_decision_when_confirmation_is_on() {
    let h = Harness::start(Duration::from_secs(600), |c| c.confirm_uploads = true).await;
    let mut client = h.client().await;
    let mut watcher = h.client().await;
    let _: Value = watcher.call(Command::Subscribe).await.unwrap();
    let token = h.pair_phone(&mut client, "iPhone").await;

    let upload = |name: &'static str| {
        let request = h
            .http
            .put(format!("{}/api/v1/upload/{name}", h.bridge()))
            .bearer_auth(&token)
            .body("isi foto");
        tokio::spawn(async move { request.send().await.unwrap().status() })
    };

    let accepted = upload("foto.jpg");
    let pending = wait_for_pending(&mut client).await;
    assert_eq!(pending.channel, Channel::Iphone);
    assert_eq!(pending.items[0].name, "foto.jpg");
    assert_eq!(pending.pin, None);
    assert!(
        !h.inbox().join("foto.jpg").exists(),
        "nothing is saved before the decision"
    );
    // The event stream announced the request.
    let event = loop {
        let event = watcher.next_event().await.unwrap().unwrap();
        if event.kind == "request" {
            break event;
        }
    };
    assert_eq!(event.request, Some(pending.id));

    let _: Value = client
        .call(Command::Accept {
            request: pending.id,
        })
        .await
        .unwrap();
    assert_eq!(accepted.await.unwrap(), 200);
    assert_eq!(
        std::fs::read(h.inbox().join("foto.jpg")).unwrap(),
        b"isi foto"
    );

    let rejected = upload("lain.exe");
    let pending = wait_for_pending(&mut client).await;
    assert!(pending.items[0].dangerous);
    let _: Value = client
        .call(Command::Reject {
            request: pending.id,
        })
        .await
        .unwrap();
    assert_eq!(rejected.await.unwrap(), 403);
    assert!(!h.inbox().join("lain.exe").exists());

    assert_eq!(
        daemon_error(
            client
                .call::<Value>(Command::Accept {
                    request: pending.id
                })
                .await
        ),
        ErrorCode::NotFound
    );
}

#[tokio::test]
async fn quick_share_follows_the_visibility_setting() {
    let h = Harness::start(Duration::from_millis(400), |_| {}).await;
    let mut client = h.client().await;
    let addr = h.quick_share_addr();
    let send = || {
        send_to(
            addr,
            "Pixel Uji",
            vec![OutgoingFile::new("a.txt", b"halo".to_vec())],
            vec![],
        )
    };

    // Hidden at start: nothing gets in.
    assert!(send().await.is_err());

    let status: QuickShareStatus = client
        .call(Command::Visibility {
            mode: VisibilityMode::TenMinutes,
        })
        .await
        .unwrap();
    assert_eq!(status.visibility, VisibilityMode::TenMinutes);
    assert!(status.visible_seconds_left.is_some());

    // Visible: a transfer arrives, waits for the decision, and is saved.
    let transfer = tokio::spawn(send());
    let pending = wait_for_pending(&mut client).await;
    assert_eq!(pending.channel, Channel::QuickShare);
    assert_eq!(pending.from, "Pixel Uji");
    assert_eq!(pending.items[0].name, "a.txt");
    let _: Value = client
        .call(Command::Accept {
            request: pending.id,
        })
        .await
        .unwrap();
    let report = transfer.await.unwrap().unwrap();
    assert!(report.accepted);
    assert_eq!(pending.pin.as_deref(), Some(report.pin.as_str()));
    assert_eq!(std::fs::read(h.inbox().join("a.txt")).unwrap(), b"halo");

    // The window ends on its own.
    tokio::time::sleep(Duration::from_millis(600)).await;
    let status: Status = client.call(Command::Status).await.unwrap();
    assert_eq!(status.quick_share.unwrap().visibility, VisibilityMode::Off);
    assert!(send().await.is_err());

    // A newer choice is not undone by the old window's timer.
    for mode in [VisibilityMode::TenMinutes, VisibilityMode::Always] {
        let _: QuickShareStatus = client.call(Command::Visibility { mode }).await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(600)).await;
    let status: Status = client.call(Command::Status).await.unwrap();
    assert_eq!(
        status.quick_share.unwrap().visibility,
        VisibilityMode::Always
    );
}

#[tokio::test]
async fn visibility_is_unavailable_without_quick_share() {
    let h = Harness::start(Duration::from_secs(600), |c| c.quick_share = false).await;
    let mut client = h.client().await;
    let status: Status = client.call(Command::Status).await.unwrap();
    assert_eq!(status.quick_share, None);
    let result = client
        .call::<Value>(Command::Visibility {
            mode: VisibilityMode::Always,
        })
        .await;
    assert_eq!(daemon_error(result), ErrorCode::Unavailable);
}

#[tokio::test]
async fn shutdown_command_ends_event_streams_and_the_wait() {
    let h = Harness::start(Duration::from_secs(600), |_| {}).await;
    let mut watcher = h.client().await;
    let _: Value = watcher.call(Command::Subscribe).await.unwrap();
    let mut client = h.client().await;

    let _: Value = client.call(Command::Shutdown).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), h.daemon.wait_for_shutdown())
        .await
        .expect("wait_for_shutdown resolves");
    // The watcher sees the announcement, then the end of its stream.
    let ended = tokio::time::timeout(Duration::from_secs(2), async {
        let mut kinds = Vec::new();
        while let Some(event) = watcher.next_event().await.unwrap() {
            kinds.push(event.kind);
        }
        kinds
    })
    .await
    .expect("event stream ends");
    assert_eq!(ended, vec!["stopping"]);
}
