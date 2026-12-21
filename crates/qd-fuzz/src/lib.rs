//! Fuzz bodies for QuickDrop's parsers of untrusted input.
//!
//! Each function takes arbitrary bytes and must never panic, hang, or leave
//! temporary files behind. They are driven by:
//! - cargo-fuzz (`fuzz/`, nightly, Linux CI) for long coverage-guided runs;
//! - a seeded random smoke test on stable (`tests/smoke.rs`), on every build.

pub mod session;

use arbitrary::{Arbitrary, Unstructured};
use prost::Message;
use qd_ble::Advertisement;
use qd_ble::classify::classify;
use qd_quickshare::endpoint::parse_endpoint_info;
use qd_quickshare::proto::{connections as conn, securegcm as gcm, sharing};
use qd_quickshare::secure::{Role, SecureChannel};
use qd_quickshare::ukey2::{HandshakeKeys, NEXT_PROTOCOL, ServerHandshake};
use qd_security::{MAX_NAME_CHARS, sanitize_file_name};
use sha2::{Digest, Sha512};

pub use session::quickshare_session;

/// Pre-authentication parsing: frames, endpoint info, UKEY2 messages and the
/// SecureMessage wrapper.
pub fn quickshare_decode(data: &[u8]) {
    let _ = conn::OfflineFrame::decode(data);
    let _ = sharing::Frame::decode(data);
    let _ = parse_endpoint_info(data);
    let _ = ServerHandshake::accept_client_init(data);

    // First byte picks where ClientInit ends and ClientFinished starts.
    let Some((&first, rest)) = data.split_first() else {
        return;
    };
    let (init, finish) = rest.split_at((first as usize).min(rest.len()));
    if let Ok((server, _)) = ServerHandshake::accept_client_init(init) {
        let _ = server.accept_client_finish(finish);
    }

    // A valid ClientInit committed to `finish`, so ClientFinished decoding and
    // public-key validation are reached with arbitrary bytes.
    if let Ok((server, _)) = ServerHandshake::accept_client_init(&client_init_committing_to(finish))
    {
        let _ = server.accept_client_finish(finish);
    }

    let keys = HandshakeKeys {
        auth_string: [1; 32],
        next_secret: [2; 32],
    };
    let _ = SecureChannel::new(&keys, Role::Server).open(data);
}

fn client_init_committing_to(finish: &[u8]) -> Vec<u8> {
    let init = gcm::Ukey2ClientInit {
        version: Some(1),
        random: Some(vec![7; 32]),
        cipher_commitments: vec![gcm::ukey2_client_init::CipherCommitment {
            handshake_cipher: Some(gcm::Ukey2HandshakeCipher::P256Sha512 as i32),
            commitment: Some(Sha512::digest(finish).to_vec()),
        }],
        next_protocol: Some(NEXT_PROTOCOL.to_string()),
    };
    gcm::Ukey2Message {
        message_type: Some(gcm::ukey2_message::Type::ClientInit as i32),
        message_data: Some(init.encode_to_vec()),
    }
    .encode_to_vec()
}

/// Characters that must never survive into a saved file name.
pub fn is_forbidden_in_name(c: char) -> bool {
    c.is_control()
        || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        || matches!(
            c,
            '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{061C}' | '\u{FEFF}'
        )
}

/// Properties every name from `sanitize_file_name` must have.
pub fn check_file_name(name: &str) {
    assert!(!name.is_empty(), "empty name");
    assert!(name.chars().count() <= MAX_NAME_CHARS, "too long: {name:?}");
    check_saved_name(name);
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    // Independent restatement of Windows' reserved names (Microsoft "Naming
    // Files, Paths, and Namespaces"), not shared with the implementation.
    let upper = stem.to_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&upper.as_str())
        || ["COM", "LPT"].iter().any(|prefix| {
            upper.strip_prefix(prefix).is_some_and(|rest| {
                matches!(
                    rest,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        });
    assert!(!reserved, "reserved device name: {name:?}");
}

/// Properties of any file the receivers leave in the download folder
/// (sanitized names, possibly with a ` (n)` counter added).
pub fn check_saved_name(name: &str) {
    assert!(
        !name.ends_with('.') && !name.ends_with(' '),
        "trailing dot/space: {name:?}"
    );
    assert!(!name.starts_with(' '), "leading space: {name:?}");
    assert!(
        !name.chars().any(is_forbidden_in_name),
        "forbidden character: {name:?}"
    );
}

/// `sanitize_file_name` keeps its promises and is idempotent.
pub fn file_name(data: &[u8]) {
    let raw = String::from_utf8_lossy(data);
    let name = sanitize_file_name(&raw);
    check_file_name(&name);
    assert_eq!(
        sanitize_file_name(&name),
        name,
        "not idempotent for {raw:?}"
    );
}

/// BLE advertisement classification never panics and returns a sorted,
/// deduplicated list.
pub fn ble_classify(data: &[u8]) {
    let mut u = Unstructured::new(data);
    let Ok(manufacturer_data) = Vec::<(u16, Vec<u8>)>::arbitrary(&mut u) else {
        return;
    };
    let sections = Vec::<(u8, Vec<u8>)>::arbitrary(&mut u).unwrap_or_default();
    let kinds = classify(&Advertisement {
        manufacturer_data,
        sections,
        ..Default::default()
    });
    assert!(
        kinds.windows(2).all(|w| w[0] < w[1]),
        "not sorted/deduplicated: {kinds:?}"
    );
}

/// Control-protocol input (`qd-ipc`): line framing respects its size cap,
/// parsing never panics, and whatever parses survives being written back and
/// parsed again.
pub fn ipc_request(data: &[u8]) {
    let lines = session::block_on(async {
        let mut reader = tokio::io::BufReader::new(data);
        let mut lines = Vec::new();
        while let Ok(Some(line)) = qd_ipc::read_line(&mut reader).await {
            lines.push(line);
        }
        lines
    });
    for line in lines {
        assert!(line.len() <= qd_ipc::MAX_LINE, "line over the cap");
        assert!(!line.contains(&b'\n'), "newline inside a line");
        if let Ok(request) = qd_ipc::parse_request(&line) {
            let written = serde_json::to_vec(&request).expect("a parsed request serializes");
            let again = qd_ipc::parse_request(&written).expect("and parses again");
            assert_eq!(again, request);
        }
    }
}
