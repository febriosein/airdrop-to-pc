//! Seeded random runs of every fuzz body on stable Rust, so the harness is
//! exercised on every `cargo test` (cargo-fuzz runs the deep, coverage-guided
//! version in CI).

use std::sync::mpsc;
use std::time::Duration;

use qd_fuzz::session::{FuzzFrame, FuzzSession, FuzzSharing, Script, run_session};
use rand::rngs::StdRng;
use rand::{Rng, RngCore, SeedableRng};

/// Runs `f` on another thread and fails if it does not finish in time, so a
/// hang shows up as a test failure instead of a stuck CI job.
fn with_watchdog<T: Send + 'static>(
    seconds: u64,
    what: &str,
    f: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    match rx.recv_timeout(Duration::from_secs(seconds)) {
        Ok(value) => value,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            panic!("{what}: tidak selesai dalam {seconds} detik (hang)")
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => panic!("{what}: panic di thread uji"),
    }
}

fn random_inputs(seed: u64, count: usize, max_len: usize) -> Vec<Vec<u8>> {
    let mut rng = StdRng::seed_from_u64(seed);
    (0..count)
        .map(|_| {
            let mut input = vec![0u8; rng.gen_range(0..=max_len)];
            rng.fill_bytes(&mut input);
            input
        })
        .collect()
}

#[test]
fn decode_survives_random_input() {
    for input in random_inputs(1, 3000, 600) {
        qd_fuzz::quickshare_decode(&input);
    }
}

#[test]
fn file_name_invariants_hold_for_random_input() {
    for input in random_inputs(2, 5000, 400) {
        qd_fuzz::file_name(&input);
    }
}

/// Names built from pieces that stress truncation, trimming and the
/// reserved-name check. Uniform random bytes almost never produce a
/// 200-character run of spaces after "CON", so this generator does.
#[test]
fn file_name_survives_structured_input() {
    const PIECES: &[&str] = &[
        "CON", "con", "NUL", "aux", "PRN", "COM1", "com9", "LPT1", "COM¹", "LPT³", "COM0", "_",
        "a", "foto", "é", "日本", ".", "..", " ", "  ", "/", "\\", ":", "*", "?", "\"", "<", ">",
        "|", "\u{202E}", "\u{200B}", "\u{FEFF}", "\t", "\n", "\0", ".txt", ".jpeg", ".tar.gz",
    ];
    let mut rng = StdRng::seed_from_u64(5);
    for _ in 0..20_000 {
        let mut raw = String::new();
        for _ in 0..rng.gen_range(1..8) {
            let piece = PIECES[rng.gen_range(0..PIECES.len())];
            // Sometimes repeat a piece many times to cross the length limit.
            let repeat = if rng.gen_bool(0.2) {
                rng.gen_range(50..260)
            } else {
                1
            };
            raw.push_str(&piece.repeat(repeat));
        }
        qd_fuzz::file_name(raw.as_bytes());
    }
}

#[test]
fn file_name_regressions() {
    // Truncation must not leave a trailing space or dot (found while writing
    // the fuzz harness).
    let space_at_cut = format!("{} tail", "a".repeat(199));
    qd_fuzz::file_name(space_at_cut.as_bytes());
    let dot_at_cut = format!("{}.{}", "b".repeat(199), "x".repeat(40));
    qd_fuzz::file_name(dot_at_cut.as_bytes());
    // Daily cargo-fuzz run, 20 Dec 2026: cutting and trimming exposed a
    // reserved device name ("CON" + spaces + "zzz" became "CON").
    for device in ["CON", "NUL", "COM1", "LPT9", "COM³"] {
        let raw = format!("{device}{}zzz", " ".repeat(200));
        qd_fuzz::file_name(raw.as_bytes());
        let raw = format!("{device}{}.{}", " ".repeat(200), "e".repeat(20));
        qd_fuzz::file_name(raw.as_bytes());
    }
    for tricky in [
        "CON",
        "com1.txt",
        "  .  ",
        "...",
        "a\u{202E}b",
        "nul .txt",
        "LPT9",
    ] {
        qd_fuzz::file_name(tricky.as_bytes());
    }
}

#[test]
fn ble_classify_survives_random_input() {
    for input in random_inputs(3, 3000, 300) {
        qd_fuzz::ble_classify(&input);
    }
}

#[test]
fn session_survives_random_input() {
    with_watchdog(120, "sesi acak", || {
        for input in random_inputs(4, 120, 3000) {
            qd_fuzz::quickshare_session(&input);
        }
    });
}

/// Regression: a peer that finishes the handshake, then goes silent while
/// keeping the connection open, used to hold a connection slot forever
/// because the receiver's own keep-alives reset its idle timer.
#[test]
fn silent_peer_is_disconnected() {
    let saved = with_watchdog(30, "peer diam", || {
        run_session(FuzzSession {
            accept: true,
            hold_open: true,
            sender_name: "Pixel Diam".into(),
            script: Script::Secure(vec![FuzzFrame::Sharing {
                id: 200,
                frame: FuzzSharing::PairedKeyEncryption,
            }]),
        })
    });
    assert!(saved.is_empty());
}

/// The harness must reach the deep states (consent, file writes), otherwise
/// the fuzzer would only ever test the handshake.
#[test]
fn harness_reaches_file_transfer() {
    let saved = run_session(FuzzSession {
        accept: true,
        hold_open: false,
        sender_name: "Pixel Fuzz".into(),
        script: Script::Secure(vec![
            FuzzFrame::Sharing {
                id: 200,
                frame: FuzzSharing::PairedKeyEncryption,
            },
            FuzzFrame::Sharing {
                id: 201,
                frame: FuzzSharing::PairedKeyResult,
            },
            FuzzFrame::Sharing {
                id: 202,
                frame: FuzzSharing::Introduction {
                    files: vec![(r"..\catatan.txt".into(), 3, 1)],
                    texts: vec![],
                    wifi: vec![],
                },
            },
            FuzzFrame::Payload {
                file: true,
                id: 1,
                total: 3,
                offset: 0,
                last: true,
                body: b"abc".to_vec(),
            },
        ]),
    });
    assert_eq!(saved, vec!["catatan.txt"]);
}

/// Declining must leave nothing behind, even if the sender pushes file data
/// anyway.
#[test]
fn harness_declined_transfer_writes_nothing() {
    let saved = run_session(FuzzSession {
        accept: false,
        hold_open: false,
        sender_name: "Pixel Fuzz".into(),
        script: Script::Secure(vec![
            FuzzFrame::Sharing {
                id: 200,
                frame: FuzzSharing::PairedKeyEncryption,
            },
            FuzzFrame::Sharing {
                id: 202,
                frame: FuzzSharing::Introduction {
                    files: vec![("rahasia.bin".into(), 3, 1)],
                    texts: vec![],
                    wifi: vec![],
                },
            },
            FuzzFrame::Payload {
                file: true,
                id: 1,
                total: 3,
                offset: 0,
                last: true,
                body: b"xyz".to_vec(),
            },
        ]),
    });
    assert!(saved.is_empty(), "{saved:?}");
}

#[test]
fn ipc_request_survives_random_and_structured_input() {
    for input in random_inputs(6, 3000, 400) {
        qd_fuzz::ipc_request(&input);
    }
    // Random bytes almost never form JSON, so also build lines from pieces of
    // real requests.
    const PIECES: &[&str] = &[
        "{",
        "}",
        "[",
        "]",
        ":",
        ",",
        "\"",
        "\n",
        "\r\n",
        " ",
        "\\",
        "null",
        "true",
        "-1",
        "0",
        "1",
        "18446744073709551615",
        "18446744073709551616",
        "1e99",
        "\"id\"",
        "\"cmd\"",
        "\"hello\"",
        "\"status\"",
        "\"push\"",
        "\"paths\"",
        "\"accept\"",
        "\"request\"",
        "\"visibility\"",
        "\"mode\"",
        "\"ten-minutes\"",
        "\"secret\"",
        "\"protocol\"",
        "\"ttl_seconds\"",
        "\"C:\\\\a.txt\"",
        "\"\\u0000\"",
        "\"é\"",
    ];
    let mut rng = StdRng::seed_from_u64(8);
    for _ in 0..20_000 {
        let line: String = (0..rng.gen_range(1..24))
            .map(|_| PIECES[rng.gen_range(0..PIECES.len())])
            .collect();
        qd_fuzz::ipc_request(line.as_bytes());
    }
    // Real requests round-trip.
    for line in [
        r#"{"id":1,"cmd":"hello","protocol":1,"secret":"s"}"#,
        r#"{"id":2,"cmd":"push","paths":["C:\\a.txt","b"],"ttl_seconds":0}"#,
        r#"{"id":3,"cmd":"visibility","mode":"ten-minutes"}"#,
        r#"{"id":4,"cmd":"activity"}"#,
    ] {
        assert!(qd_ipc::parse_request(line.as_bytes()).is_ok(), "{line}");
        qd_fuzz::ipc_request(line.as_bytes());
    }
    // A line over the cap is refused, not truncated into something valid.
    let mut huge = br#"{"id":1,"cmd":"status","x":""#.to_vec();
    huge.resize(qd_ipc::MAX_LINE + 100, b'a');
    huge.extend_from_slice(b"\"}\n");
    qd_fuzz::ipc_request(&huge);
}
