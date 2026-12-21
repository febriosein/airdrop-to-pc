//! Serving one control connection.
//!
//! Rules enforced here:
//! - the first command must be `hello` with the right protocol version and
//!   secret, otherwise the connection is closed;
//! - lines are capped in size (`qd_ipc::MAX_LINE`);
//! - a malformed line gets an error answer, it never ends the daemon.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use qd_ipc::paths::secrets_match;
use qd_ipc::{
    Channel, Command, ErrorBody, ErrorCode, EventLine, LineError, Outcome, PROTOCOL_VERSION,
    Response, parse_request, read_line, write_line,
};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite, BufReader, WriteHalf};
use tokio::sync::broadcast::error::RecvError;

use crate::hub::Details;
use crate::{DEFAULT_DROP_TTL, State, drop_summary, error};

/// Entries returned by `activity` when no limit is given, and the most it
/// returns.
const DEFAULT_ACTIVITY: usize = 50;
const MAX_ACTIVITY: usize = 200;

async fn respond<W>(writer: &mut WriteHalf<W>, id: u64, outcome: Result<Value, ErrorBody>) -> bool
where
    W: AsyncWrite,
{
    let outcome = match outcome {
        Ok(value) => Outcome::Ok(value),
        Err(body) => Outcome::Error(body),
    };
    write_line(writer, &Response { id, outcome }).await.is_ok()
}

fn to_value<T: Serialize>(value: T) -> Result<Value, ErrorBody> {
    serde_json::to_value(value).map_err(|e| error(ErrorCode::Failed, e.to_string()))
}

pub(crate) async fn serve_client<S>(state: Arc<State>, stream: S)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (reader, mut writer) = tokio::io::split(stream);
    let mut reader = BufReader::new(reader);
    let mut authenticated = false;

    loop {
        let line = match read_line(&mut reader).await {
            Ok(Some(line)) => line,
            Ok(None) | Err(LineError::Io(_)) => return,
            Err(LineError::TooLong) => {
                let body = error(ErrorCode::BadRequest, "baris terlalu panjang");
                respond(&mut writer, 0, Err(body)).await;
                return;
            }
        };
        if line.is_empty() {
            continue;
        }
        let request = match parse_request(&line) {
            Ok(request) => request,
            Err(message) => {
                let sent =
                    respond(&mut writer, 0, Err(error(ErrorCode::BadRequest, message))).await;
                if !sent || !authenticated {
                    return;
                }
                continue;
            }
        };
        let id = request.id;

        if !authenticated {
            let outcome = match request.command {
                Command::Hello { protocol, .. } if protocol != PROTOCOL_VERSION => Err(error(
                    ErrorCode::UnsupportedProtocol,
                    format!("daemon memakai protokol {PROTOCOL_VERSION}, klien {protocol}"),
                )),
                Command::Hello { secret, .. } if secrets_match(&secret, &state.secret) => Ok(
                    json!({ "protocol": PROTOCOL_VERSION, "version": env!("CARGO_PKG_VERSION") }),
                ),
                Command::Hello { .. } => Err(error(ErrorCode::Unauthorized, "rahasia salah")),
                _ => Err(error(
                    ErrorCode::Unauthorized,
                    "perintah pertama harus hello",
                )),
            };
            authenticated = outcome.is_ok();
            if !respond(&mut writer, id, outcome).await || !authenticated {
                return;
            }
            continue;
        }

        match request.command {
            Command::Subscribe => {
                // Subscribe before answering, so nothing after the answer is missed.
                let mut events = state.hub.subscribe();
                let mut shutdown = state.shutdown.subscribe();
                if !respond(&mut writer, id, Ok(json!({}))).await {
                    return;
                }
                loop {
                    tokio::select! {
                        // Events first, so a subscriber is told what happened
                        // (including "stopping") before its stream ends.
                        biased;
                        event = events.recv() => match event {
                            Ok(event) => {
                                if write_line(&mut writer, &EventLine { event }).await.is_err() {
                                    return;
                                }
                            }
                            // A slow client skips what it missed.
                            Err(RecvError::Lagged(_)) => continue,
                            Err(RecvError::Closed) => return,
                        },
                        // An event stream takes no further commands; it ends
                        // when the client closes it.
                        line = read_line(&mut reader) => {
                            if !matches!(line, Ok(Some(_))) {
                                return;
                            }
                        }
                        _ = shutdown.changed() => {
                            while let Ok(event) = events.try_recv() {
                                if write_line(&mut writer, &EventLine { event }).await.is_err() {
                                    break;
                                }
                            }
                            return;
                        }
                    }
                }
            }
            Command::Shutdown => {
                respond(&mut writer, id, Ok(json!({}))).await;
                state.request_shutdown();
                return;
            }
            command => {
                let outcome = dispatch(&state, command).await;
                if !respond(&mut writer, id, outcome).await {
                    return;
                }
            }
        }
    }
}

async fn dispatch(state: &Arc<State>, command: Command) -> Result<Value, ErrorBody> {
    match command {
        Command::Status => to_value(state.status()),
        Command::Pair => to_value(state.start_pairing()?),
        Command::PairCancel => {
            let cancelled = state.bridge.cancel_pairing();
            if cancelled {
                state.hub.emit(
                    Channel::Iphone,
                    "pairing-cancelled",
                    "QR pairing dibatalkan".to_string(),
                    Details::default(),
                );
            }
            Ok(json!({ "cancelled": cancelled }))
        }
        Command::Devices => to_value(state.devices()),
        Command::DeviceRevoke { device } => revoke(state, device).await,
        Command::Activity { limit } => {
            let limit = limit.map_or(DEFAULT_ACTIVITY, |n| (n as usize).min(MAX_ACTIVITY));
            to_value(state.hub.recent(limit))
        }
        Command::Pending => to_value(state.hub.pending()),
        Command::Accept { request } => decide(state, request, true),
        Command::Reject { request } => decide(state, request, false),
        Command::Push { paths, ttl_seconds } => push(state, paths, ttl_seconds).await,
        Command::Drops => to_value(state.drops()),
        Command::DropRemove { drop } => {
            if !state.bridge.remove_drop(drop) {
                return Err(error(
                    ErrorCode::NotFound,
                    format!("tidak ada kiriman #{drop}"),
                ));
            }
            state.hub.emit(
                Channel::Iphone,
                "drop-removed",
                format!("kiriman #{drop} ditarik"),
                Details {
                    drop: Some(drop),
                    ..Details::default()
                },
            );
            Ok(json!({}))
        }
        Command::Visibility { mode } => to_value(state.set_visibility(mode)?),
        Command::Hello { .. } | Command::Subscribe | Command::Shutdown => Err(error(
            ErrorCode::BadRequest,
            "perintah tidak berlaku di sini",
        )),
    }
}

/// Un-pairs a phone. Its token stops working at once.
async fn revoke(state: &Arc<State>, device: u64) -> Result<Value, ErrorBody> {
    let bridge = state.bridge.clone();
    // Revoking rewrites the device file.
    let revoked = tokio::task::spawn_blocking(move || bridge.revoke_device(device))
        .await
        .map_err(|e| error(ErrorCode::Failed, e.to_string()))?
        .map_err(|e| {
            error(
                ErrorCode::Failed,
                format!("gagal menyimpan daftar perangkat: {e}"),
            )
        })?;
    let Some(info) = revoked else {
        return Err(error(
            ErrorCode::NotFound,
            format!("tidak ada perangkat #{device}"),
        ));
    };
    state.hub.emit(
        Channel::Iphone,
        "device-revoked",
        format!("perangkat #{device} (\"{}\") dicabut", info.name),
        Details::default(),
    );
    Ok(json!({}))
}

fn decide(state: &State, request: u64, accept: bool) -> Result<Value, ErrorBody> {
    if state.hub.resolve(request, accept) {
        Ok(json!({}))
    } else {
        Err(error(
            ErrorCode::NotFound,
            format!("tidak ada permintaan #{request} yang menunggu (mungkin sudah kedaluwarsa)"),
        ))
    }
}

/// Offers files to paired phones. `ttl_seconds`: absent = one day, 0 = until
/// removed.
async fn push(
    state: &Arc<State>,
    paths: Vec<PathBuf>,
    ttl_seconds: Option<u64>,
) -> Result<Value, ErrorBody> {
    // The client's working directory is not ours, so relative paths would
    // point somewhere else.
    if let Some(relative) = paths.iter().find(|path| !path.is_absolute()) {
        return Err(error(
            ErrorCode::BadRequest,
            format!("jalur harus absolut: {}", relative.display()),
        ));
    }
    let ttl = match ttl_seconds {
        None => Some(DEFAULT_DROP_TTL),
        Some(0) => None,
        Some(seconds) => Some(Duration::from_secs(seconds)),
    };
    let bridge = state.bridge.clone();
    let added = tokio::task::spawn_blocking(move || bridge.add_drop(&paths, ttl))
        .await
        .map_err(|e| error(ErrorCode::Failed, e.to_string()))?;
    let info = added.map_err(|e| {
        let code = match e.kind() {
            std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidInput => {
                ErrorCode::BadRequest
            }
            _ => ErrorCode::Failed,
        };
        error(code, e.to_string())
    })?;

    let names: Vec<&str> = info.items.iter().take(3).map(|i| i.name.as_str()).collect();
    let more = info.items.len().saturating_sub(names.len());
    let mut message = format!(
        "kiriman #{} siap diambil iPhone: {}",
        info.id,
        names.join(", ")
    );
    if more > 0 {
        message.push_str(&format!(" dan {more} lainnya"));
    }
    state.hub.emit(
        Channel::Iphone,
        "drop-created",
        message,
        Details {
            drop: Some(info.id),
            ..Details::default()
        },
    );
    to_value(drop_summary(&info))
}
