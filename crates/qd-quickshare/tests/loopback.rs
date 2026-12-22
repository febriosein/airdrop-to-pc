//! End-to-end: our sender (playing the Android side) → our receiver, over TCP
//! loopback. This checks the whole flow without a phone; interoperability with
//! real Android devices is checked manually (docs/spikes/S0.1).

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use qd_quickshare::{
    ConsentFuture, OutgoingFile, Receiver, ReceiverConfig, ReceiverEvent, ReceiverHandler,
    TextKind, TransferRequest, send_to,
};

struct TestHandler {
    accept: bool,
    events: Mutex<Vec<ReceiverEvent>>,
    requests: Mutex<Vec<TransferRequest>>,
}

impl TestHandler {
    fn new(accept: bool) -> Arc<Self> {
        Arc::new(Self {
            accept,
            events: Mutex::new(Vec::new()),
            requests: Mutex::new(Vec::new()),
        })
    }

    fn events(&self) -> Vec<ReceiverEvent> {
        self.events.lock().unwrap().clone()
    }

    async fn wait_for_end(&self) -> ReceiverEvent {
        for _ in 0..200 {
            if let Some(end) = self.events().into_iter().find(|e| {
                matches!(
                    e,
                    ReceiverEvent::Completed { .. }
                        | ReceiverEvent::Declined { .. }
                        | ReceiverEvent::Failed { .. }
                )
            }) {
                return end;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("receiver never finished; events: {:?}", self.events());
    }
}

impl ReceiverHandler for TestHandler {
    fn on_event(&self, event: ReceiverEvent) {
        self.events.lock().unwrap().push(event);
    }

    fn on_request(&self, request: TransferRequest) -> ConsentFuture {
        self.requests.lock().unwrap().push(request);
        let accept = self.accept;
        Box::pin(async move { accept })
    }
}

async fn start_receiver(dir: &Path, handler: Arc<TestHandler>) -> std::net::SocketAddr {
    let mut config = ReceiverConfig::new("PC Uji", dir);
    config.bind_addr = "127.0.0.1:0".parse().unwrap();
    config.advertise = false;
    let receiver = Receiver::bind(config).await.unwrap();
    let addr = receiver.local_addr().unwrap();
    tokio::spawn(receiver.run(handler));
    addr
}

fn visible_files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn accepted_transfer_saves_files_and_text() {
    let dir = tempfile::tempdir().unwrap();
    let handler = TestHandler::new(true);
    let addr = start_receiver(dir.path(), handler.clone()).await;

    // 3 MB spans several 512 KB chunks.
    let big: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    let report = send_to(
        addr,
        "Pixel Uji",
        vec![
            OutgoingFile::new("foto.jpg", b"jpeg bytes".to_vec()),
            OutgoingFile::new(r"..\..\Windows\setup.exe", big.clone()),
            OutgoingFile::new("kosong.txt", Vec::new()),
        ],
        vec!["https://example.com/halaman".to_string()],
    )
    .await
    .unwrap();
    assert!(report.accepted);

    let end = handler.wait_for_end().await;
    assert!(
        matches!(end, ReceiverEvent::Completed { .. }),
        "ended with {end:?}"
    );

    let requests = handler.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.remote_name, "Pixel Uji");
    assert_eq!(request.pin, report.pin, "both sides must show the same PIN");
    let offered: Vec<_> = request
        .files
        .iter()
        .map(|f| (f.name.as_str(), f.dangerous))
        .collect();
    assert_eq!(
        offered,
        vec![
            ("foto.jpg", false),
            ("setup.exe", true),
            ("kosong.txt", false)
        ]
    );

    assert_eq!(
        visible_files(dir.path()),
        vec!["foto.jpg", "kosong.txt", "setup.exe"]
    );
    assert_eq!(
        std::fs::read(dir.path().join("foto.jpg")).unwrap(),
        b"jpeg bytes"
    );
    assert_eq!(std::fs::read(dir.path().join("setup.exe")).unwrap(), big);
    assert!(
        std::fs::read(dir.path().join("kosong.txt"))
            .unwrap()
            .is_empty()
    );

    let events = handler.events();
    assert!(events.iter().any(|e| matches!(
        e,
        ReceiverEvent::TextReceived { kind: TextKind::Url, text, .. } if text == "https://example.com/halaman"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        ReceiverEvent::FileSaved { path, dangerous: true, .. } if path.ends_with("setup.exe")
    )));
}

#[tokio::test]
async fn declined_transfer_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let handler = TestHandler::new(false);
    let addr = start_receiver(dir.path(), handler.clone()).await;

    let report = send_to(
        addr,
        "Pixel Uji",
        vec![OutgoingFile::new("rahasia.pdf", vec![1, 2, 3])],
        vec![],
    )
    .await
    .unwrap();
    assert!(!report.accepted);

    let end = handler.wait_for_end().await;
    assert!(
        matches!(end, ReceiverEvent::Declined { .. }),
        "ended with {end:?}"
    );
    assert!(visible_files(dir.path()).is_empty());
}

#[tokio::test]
async fn second_transfer_gets_unique_name() {
    let dir = tempfile::tempdir().unwrap();
    let handler = TestHandler::new(true);
    let addr = start_receiver(dir.path(), handler.clone()).await;

    for content in [b"satu".as_slice(), b"dua".as_slice()] {
        let report = send_to(
            addr,
            "Pixel Uji",
            vec![OutgoingFile::new("a.txt", content.to_vec())],
            vec![],
        )
        .await
        .unwrap();
        assert!(report.accepted);
    }
    // Both transfers must have completed.
    for _ in 0..200 {
        let completed = handler
            .events()
            .iter()
            .filter(|e| matches!(e, ReceiverEvent::Completed { .. }))
            .count();
        if completed == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(visible_files(dir.path()), vec!["a (1).txt", "a.txt"]);
    assert_eq!(std::fs::read(dir.path().join("a.txt")).unwrap(), b"satu");
    assert_eq!(std::fs::read(dir.path().join("a (1).txt")).unwrap(), b"dua");
}

#[tokio::test]
async fn garbage_before_handshake_is_rejected_quickly() {
    use tokio::io::AsyncWriteExt;

    let dir = tempfile::tempdir().unwrap();
    let handler = TestHandler::new(true);
    let addr = start_receiver(dir.path(), handler.clone()).await;

    // A 1 GB length prefix must be refused without allocating it.
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(&0x4000_0000u32.to_be_bytes())
        .await
        .unwrap();

    let end = handler.wait_for_end().await;
    assert!(
        matches!(end, ReceiverEvent::Failed { .. }),
        "ended with {end:?}"
    );
    assert!(handler.requests.lock().unwrap().is_empty());
    assert!(visible_files(dir.path()).is_empty());
}

#[tokio::test]
async fn hidden_receiver_drops_new_connections() {
    let dir = tempfile::tempdir().unwrap();
    let handler = TestHandler::new(true);
    let mut config = ReceiverConfig::new("PC Uji", dir.path());
    config.bind_addr = "127.0.0.1:0".parse().unwrap();
    config.advertise = false;
    config.visible = false;
    let receiver = Receiver::bind(config).await.unwrap();
    let addr = receiver.local_addr().unwrap();
    let control = receiver.control();
    tokio::spawn(receiver.run(handler.clone()));
    assert!(!control.is_visible());

    // Hidden: the connection is closed before any protocol exchange.
    let hidden = send_to(
        addr,
        "Pixel Uji",
        vec![OutgoingFile::new("a.txt", b"x".to_vec())],
        vec![],
    )
    .await;
    assert!(hidden.is_err(), "{hidden:?}");
    assert!(handler.events().is_empty());
    assert!(visible_files(dir.path()).is_empty());

    // Visible again: the same receiver accepts transfers.
    control.set_visible(true).unwrap();
    let report = send_to(
        addr,
        "Pixel Uji",
        vec![OutgoingFile::new("a.txt", b"x".to_vec())],
        vec![],
    )
    .await
    .unwrap();
    assert!(report.accepted);
    handler.wait_for_end().await;
    assert_eq!(visible_files(dir.path()), vec!["a.txt"]);
}

#[tokio::test]
async fn transfer_that_cannot_fit_is_refused_without_asking() {
    let dir = tempfile::tempdir().unwrap();
    let handler = TestHandler::new(true);
    let mut config = ReceiverConfig::new("PC Uji", dir.path());
    config.bind_addr = "127.0.0.1:0".parse().unwrap();
    config.advertise = false;
    // A reserve nobody can satisfy stands in for a full disk.
    config.keep_free = u64::MAX;
    let receiver = Receiver::bind(config).await.unwrap();
    let addr = receiver.local_addr().unwrap();
    tokio::spawn(receiver.run(handler.clone()));

    let report = send_to(
        addr,
        "Pixel Uji",
        vec![OutgoingFile::new("video.mp4", vec![9u8; 3 * 1024 * 1024])],
        vec![],
    )
    .await
    .unwrap();
    assert!(!report.accepted);
    assert!(report.not_enough_space);

    let end = handler.wait_for_end().await;
    match end {
        ReceiverEvent::Failed { error, .. } => {
            assert!(error.contains("ruang disk tidak cukup"), "{error}");
            assert!(error.contains("3.0 MB"), "{error}");
        }
        other => panic!("ended with {other:?}"),
    }
    assert!(
        handler.requests.lock().unwrap().is_empty(),
        "the user must not be asked about a transfer that cannot fit"
    );
    assert!(visible_files(dir.path()).is_empty());
}

#[tokio::test]
async fn text_only_transfers_need_no_disk_space() {
    let dir = tempfile::tempdir().unwrap();
    let handler = TestHandler::new(true);
    let mut config = ReceiverConfig::new("PC Uji", dir.path());
    config.bind_addr = "127.0.0.1:0".parse().unwrap();
    config.advertise = false;
    config.keep_free = 0;
    let receiver = Receiver::bind(config).await.unwrap();
    let addr = receiver.local_addr().unwrap();
    tokio::spawn(receiver.run(handler.clone()));

    let report = send_to(addr, "Pixel Uji", vec![], vec!["halo".to_string()])
        .await
        .unwrap();
    assert!(report.accepted);
    assert!(!report.not_enough_space);
    let end = handler.wait_for_end().await;
    assert!(matches!(end, ReceiverEvent::Completed { .. }), "{end:?}");
}
