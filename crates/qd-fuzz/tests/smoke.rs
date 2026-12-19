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

#[test]
fn file_name_regressions() {
    // Truncation must not leave a trailing space or dot (found while writing
    // the fuzz harness).
    let space_at_cut = format!("{} tail", "a".repeat(199));
    qd_fuzz::file_name(space_at_cut.as_bytes());
    let dot_at_cut = format!("{}.{}", "b".repeat(199), "x".repeat(40));
    qd_fuzz::file_name(dot_at_cut.as_bytes());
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
