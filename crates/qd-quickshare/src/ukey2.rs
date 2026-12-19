//! UKEY2 handshake (P-256 + SHA-512 commitment), as used by Quick Share.
//!
//! The responder (receiver) side is [`ServerHandshake`]; the initiator (sender)
//! side is [`ClientHandshake`]. Both end with [`HandshakeKeys`], from which the
//! encrypted channel ([`crate::secure::SecureChannel`]) and the 4-digit PIN shown
//! to the user are derived.

use std::fmt;

use hkdf::Hkdf;
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p256::{PublicKey, SecretKey, ecdh};
use prost::Message;
use rand::RngCore;
use rand::rngs::OsRng;
use sha2::{Digest, Sha256, Sha512};
use subtle::ConstantTimeEq;

use crate::proto::securegcm::{
    self as gcm, Ukey2HandshakeCipher, ukey2_alert::AlertType, ukey2_message::Type as MsgType,
};
use crate::proto::securemessage as sm;

/// The only `next_protocol` Quick Share uses.
pub const NEXT_PROTOCOL: &str = "AES_256_CBC-HMAC_SHA256";
const UKEY2_VERSION: i32 = 1;
const RANDOM_LEN: usize = 32;

/// Why a handshake was aborted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandshakeError {
    Malformed(&'static str),
    UnexpectedMessage,
    BadVersion,
    BadRandom,
    BadCipher,
    BadNextProtocol,
    BadPublicKey,
    CommitmentMismatch,
    /// The peer sent a UKEY2 alert instead of the expected message.
    PeerAlert(String),
}

impl HandshakeError {
    fn alert_type(&self) -> AlertType {
        match self {
            Self::Malformed(_) => AlertType::BadMessage,
            Self::UnexpectedMessage => AlertType::BadMessageType,
            Self::BadVersion => AlertType::BadVersion,
            Self::BadRandom => AlertType::BadRandom,
            Self::BadCipher => AlertType::BadHandshakeCipher,
            Self::BadNextProtocol => AlertType::BadNextProtocol,
            Self::BadPublicKey => AlertType::BadPublicKey,
            Self::CommitmentMismatch => AlertType::BadMessageData,
            Self::PeerAlert(_) => AlertType::InternalError,
        }
    }

    /// Serialized `Ukey2Message` (type ALERT) telling the peer why we stopped.
    pub fn to_alert_message(&self) -> Vec<u8> {
        let alert = gcm::Ukey2Alert {
            r#type: Some(self.alert_type() as i32),
            error_message: Some(self.to_string()),
        };
        wrap(MsgType::Alert, alert.encode_to_vec())
    }
}

impl fmt::Display for HandshakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(what) => write!(f, "malformed {what}"),
            Self::UnexpectedMessage => f.write_str("unexpected UKEY2 message type"),
            Self::BadVersion => f.write_str("unsupported UKEY2 version"),
            Self::BadRandom => f.write_str("bad UKEY2 random"),
            Self::BadCipher => f.write_str("no supported handshake cipher (need P256_SHA512)"),
            Self::BadNextProtocol => f.write_str("unsupported next protocol"),
            Self::BadPublicKey => f.write_str("invalid public key"),
            Self::CommitmentMismatch => f.write_str("ClientFinished does not match commitment"),
            Self::PeerAlert(msg) => write!(f, "peer sent UKEY2 alert: {msg}"),
        }
    }
}

impl std::error::Error for HandshakeError {}

/// Secrets produced by a finished handshake.
pub struct HandshakeKeys {
    /// Used to derive the PIN both screens show.
    pub auth_string: [u8; 32],
    /// Input to the D2D key derivation.
    pub next_secret: [u8; 32],
}

impl HandshakeKeys {
    /// The 4-digit code shown on both devices.
    pub fn pin(&self) -> String {
        pin_code(&self.auth_string)
    }
}

impl fmt::Debug for HandshakeKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("HandshakeKeys { .. }")
    }
}

/// Quick Share's PIN: a Java-style rolling hash of the signed auth bytes.
pub fn pin_code(auth_string: &[u8]) -> String {
    const MODULUS: i32 = 9973;
    let mut hash: i32 = 0;
    let mut multiplier: i32 = 1;
    for &byte in auth_string {
        let signed = i32::from(byte as i8);
        hash = (hash + signed * multiplier) % MODULUS;
        multiplier = (multiplier * 31) % MODULUS;
    }
    format!("{:04}", hash.abs())
}

/// Responder side, after ClientInit was accepted and ServerInit sent.
pub struct ServerHandshake {
    secret: SecretKey,
    client_init_raw: Vec<u8>,
    server_init_raw: Vec<u8>,
    commitment: Vec<u8>,
}

impl ServerHandshake {
    /// Validates the peer's ClientInit. Returns the handshake state and the
    /// ServerInit message to send.
    pub fn accept_client_init(raw: &[u8]) -> Result<(Self, Vec<u8>), HandshakeError> {
        let data = unwrap(raw, MsgType::ClientInit)?;
        let init = gcm::Ukey2ClientInit::decode(data.as_slice())
            .map_err(|_| HandshakeError::Malformed("Ukey2ClientInit"))?;
        if init.version() != UKEY2_VERSION {
            return Err(HandshakeError::BadVersion);
        }
        if init.random().len() != RANDOM_LEN {
            return Err(HandshakeError::BadRandom);
        }
        if init.next_protocol() != NEXT_PROTOCOL {
            return Err(HandshakeError::BadNextProtocol);
        }
        let commitment = init
            .cipher_commitments
            .iter()
            .find(|c| c.handshake_cipher() == Ukey2HandshakeCipher::P256Sha512)
            .map(|c| c.commitment().to_vec())
            .ok_or(HandshakeError::BadCipher)?;
        if commitment.len() != 64 {
            return Err(HandshakeError::Malformed("commitment"));
        }

        let secret = SecretKey::random(&mut OsRng);
        let server_init = gcm::Ukey2ServerInit {
            version: Some(UKEY2_VERSION),
            random: Some(random_bytes()),
            handshake_cipher: Some(Ukey2HandshakeCipher::P256Sha512 as i32),
            public_key: Some(encode_public_key(&secret.public_key())),
        };
        let server_init_raw = wrap(MsgType::ServerInit, server_init.encode_to_vec());
        let state = Self {
            secret,
            client_init_raw: raw.to_vec(),
            server_init_raw: server_init_raw.clone(),
            commitment,
        };
        Ok((state, server_init_raw))
    }

    /// Checks ClientFinished against the commitment from ClientInit and
    /// derives the shared keys.
    pub fn accept_client_finish(self, raw: &[u8]) -> Result<HandshakeKeys, HandshakeError> {
        let digest = Sha512::digest(raw);
        if !bool::from(digest.as_slice().ct_eq(&self.commitment)) {
            return Err(HandshakeError::CommitmentMismatch);
        }
        let data = unwrap(raw, MsgType::ClientFinish)?;
        let finished = gcm::Ukey2ClientFinished::decode(data.as_slice())
            .map_err(|_| HandshakeError::Malformed("Ukey2ClientFinished"))?;
        let peer = decode_public_key(finished.public_key())?;
        Ok(derive_keys(
            &self.secret,
            &peer,
            &self.client_init_raw,
            &self.server_init_raw,
        ))
    }
}

/// Initiator side, after ClientInit was sent.
pub struct ClientHandshake {
    secret: SecretKey,
    client_init_raw: Vec<u8>,
    client_finish_raw: Vec<u8>,
}

impl ClientHandshake {
    /// Starts a handshake. Returns the state and the ClientInit message to send.
    pub fn start() -> (Self, Vec<u8>) {
        let secret = SecretKey::random(&mut OsRng);
        let finished = gcm::Ukey2ClientFinished {
            public_key: Some(encode_public_key(&secret.public_key())),
        };
        let client_finish_raw = wrap(MsgType::ClientFinish, finished.encode_to_vec());
        let commitment = Sha512::digest(&client_finish_raw).to_vec();

        let init = gcm::Ukey2ClientInit {
            version: Some(UKEY2_VERSION),
            random: Some(random_bytes()),
            cipher_commitments: vec![gcm::ukey2_client_init::CipherCommitment {
                handshake_cipher: Some(Ukey2HandshakeCipher::P256Sha512 as i32),
                commitment: Some(commitment),
            }],
            next_protocol: Some(NEXT_PROTOCOL.to_string()),
        };
        let client_init_raw = wrap(MsgType::ClientInit, init.encode_to_vec());
        let state = Self {
            secret,
            client_init_raw: client_init_raw.clone(),
            client_finish_raw,
        };
        (state, client_init_raw)
    }

    /// Validates ServerInit. Returns the ClientFinished message to send and the
    /// shared keys.
    pub fn accept_server_init(
        self,
        raw: &[u8],
    ) -> Result<(Vec<u8>, HandshakeKeys), HandshakeError> {
        let data = unwrap(raw, MsgType::ServerInit)?;
        let init = gcm::Ukey2ServerInit::decode(data.as_slice())
            .map_err(|_| HandshakeError::Malformed("Ukey2ServerInit"))?;
        if init.version() != UKEY2_VERSION {
            return Err(HandshakeError::BadVersion);
        }
        if init.random().len() != RANDOM_LEN {
            return Err(HandshakeError::BadRandom);
        }
        if init.handshake_cipher() != Ukey2HandshakeCipher::P256Sha512 {
            return Err(HandshakeError::BadCipher);
        }
        let peer = decode_public_key(init.public_key())?;
        let keys = derive_keys(&self.secret, &peer, &self.client_init_raw, raw);
        Ok((self.client_finish_raw, keys))
    }
}

fn derive_keys(
    secret: &SecretKey,
    peer: &PublicKey,
    client_init_raw: &[u8],
    server_init_raw: &[u8],
) -> HandshakeKeys {
    let shared = ecdh::diffie_hellman(secret.to_nonzero_scalar(), peer.as_affine());
    let dhs = Sha256::digest(shared.raw_secret_bytes());
    let mut info = Vec::with_capacity(client_init_raw.len() + server_init_raw.len());
    info.extend_from_slice(client_init_raw);
    info.extend_from_slice(server_init_raw);
    HandshakeKeys {
        auth_string: hkdf_sha256(&dhs, b"UKEY2 v1 auth", &info),
        next_secret: hkdf_sha256(&dhs, b"UKEY2 v1 next", &info),
    }
}

pub(crate) fn hkdf_sha256(ikm: &[u8], salt: &[u8], info: &[u8]) -> [u8; 32] {
    let mut okm = [0u8; 32];
    Hkdf::<Sha256>::new(Some(salt), ikm)
        .expand(info, &mut okm)
        .expect("32 bytes is a valid HKDF-SHA256 output length");
    okm
}

fn wrap(kind: MsgType, data: Vec<u8>) -> Vec<u8> {
    gcm::Ukey2Message {
        message_type: Some(kind as i32),
        message_data: Some(data),
    }
    .encode_to_vec()
}

fn unwrap(raw: &[u8], expected: MsgType) -> Result<Vec<u8>, HandshakeError> {
    let msg =
        gcm::Ukey2Message::decode(raw).map_err(|_| HandshakeError::Malformed("Ukey2Message"))?;
    if msg.message_type() == MsgType::Alert {
        let alert = gcm::Ukey2Alert::decode(msg.message_data()).unwrap_or_default();
        return Err(HandshakeError::PeerAlert(format!(
            "{:?}: {}",
            alert.r#type(),
            alert.error_message()
        )));
    }
    if msg.message_type() != expected {
        return Err(HandshakeError::UnexpectedMessage);
    }
    Ok(msg.message_data.unwrap_or_default())
}

fn random_bytes() -> Vec<u8> {
    let mut bytes = vec![0u8; RANDOM_LEN];
    OsRng.fill_bytes(&mut bytes);
    bytes
}

/// Encodes a coordinate the way Java's `BigInteger.toByteArray()` does:
/// minimal big-endian, with a leading 0x00 if the top bit is set.
fn to_java_bigint(bytes: &[u8]) -> Vec<u8> {
    let first_nonzero = bytes
        .iter()
        .position(|b| *b != 0)
        .unwrap_or(bytes.len() - 1);
    let trimmed = &bytes[first_nonzero..];
    let mut out = Vec::with_capacity(trimmed.len() + 1);
    if trimmed[0] & 0x80 != 0 {
        out.push(0);
    }
    out.extend_from_slice(trimmed);
    out
}

/// Inverse of [`to_java_bigint`] for a 32-byte field element.
fn from_java_bigint(bytes: &[u8]) -> Option<[u8; 32]> {
    let first_nonzero = bytes.iter().position(|b| *b != 0).unwrap_or(bytes.len());
    let trimmed = &bytes[first_nonzero..];
    if trimmed.len() > 32 {
        return None;
    }
    let mut out = [0u8; 32];
    out[32 - trimmed.len()..].copy_from_slice(trimmed);
    Some(out)
}

fn encode_public_key(key: &PublicKey) -> Vec<u8> {
    let point = key.to_encoded_point(false);
    let x = point.x().expect("uncompressed point has x");
    let y = point.y().expect("uncompressed point has y");
    sm::GenericPublicKey {
        r#type: sm::PublicKeyType::EcP256 as i32,
        ec_p256_public_key: Some(sm::EcP256PublicKey {
            x: to_java_bigint(x),
            y: to_java_bigint(y),
        }),
    }
    .encode_to_vec()
}

fn decode_public_key(raw: &[u8]) -> Result<PublicKey, HandshakeError> {
    let key = sm::GenericPublicKey::decode(raw).map_err(|_| HandshakeError::BadPublicKey)?;
    if key.r#type != sm::PublicKeyType::EcP256 as i32 {
        return Err(HandshakeError::BadPublicKey);
    }
    let ec = key.ec_p256_public_key.ok_or(HandshakeError::BadPublicKey)?;
    let x = from_java_bigint(&ec.x).ok_or(HandshakeError::BadPublicKey)?;
    let y = from_java_bigint(&ec.y).ok_or(HandshakeError::BadPublicKey)?;
    let mut sec1 = [0u8; 65];
    sec1[0] = 0x04;
    sec1[1..33].copy_from_slice(&x);
    sec1[33..].copy_from_slice(&y);
    // from_sec1_bytes rejects points that are not on the curve.
    PublicKey::from_sec1_bytes(&sec1).map_err(|_| HandshakeError::BadPublicKey)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_agrees_on_keys_and_pin() {
        let (client, client_init) = ClientHandshake::start();
        let (server, server_init) = ServerHandshake::accept_client_init(&client_init).unwrap();
        let (client_finish, client_keys) = client.accept_server_init(&server_init).unwrap();
        let server_keys = server.accept_client_finish(&client_finish).unwrap();
        assert_eq!(client_keys.auth_string, server_keys.auth_string);
        assert_eq!(client_keys.next_secret, server_keys.next_secret);
        assert_eq!(client_keys.pin(), server_keys.pin());
        assert_eq!(client_keys.pin().len(), 4);
    }

    #[test]
    fn rejects_finish_that_breaks_commitment() {
        let (_client, client_init) = ClientHandshake::start();
        let (server, _) = ServerHandshake::accept_client_init(&client_init).unwrap();
        let (other, _) = ClientHandshake::start();
        // A ClientFinished from a different key does not match the commitment.
        let forged = other.client_finish_raw.clone();
        assert_eq!(
            server.accept_client_finish(&forged).unwrap_err(),
            HandshakeError::CommitmentMismatch
        );
    }

    #[test]
    fn rejects_wrong_next_protocol() {
        let init = gcm::Ukey2ClientInit {
            version: Some(1),
            random: Some(vec![0; 32]),
            cipher_commitments: vec![gcm::ukey2_client_init::CipherCommitment {
                handshake_cipher: Some(Ukey2HandshakeCipher::P256Sha512 as i32),
                commitment: Some(vec![0; 64]),
            }],
            next_protocol: Some("SOMETHING_ELSE".into()),
        };
        let raw = wrap(MsgType::ClientInit, init.encode_to_vec());
        assert_eq!(
            ServerHandshake::accept_client_init(&raw).err(),
            Some(HandshakeError::BadNextProtocol)
        );
    }

    #[test]
    fn rejects_point_not_on_curve() {
        let bogus = sm::GenericPublicKey {
            r#type: sm::PublicKeyType::EcP256 as i32,
            ec_p256_public_key: Some(sm::EcP256PublicKey {
                x: vec![1; 32],
                y: vec![2; 32],
            }),
        }
        .encode_to_vec();
        assert_eq!(
            decode_public_key(&bogus).err(),
            Some(HandshakeError::BadPublicKey)
        );
    }

    #[test]
    fn java_bigint_round_trip() {
        let mut high = [0u8; 32];
        high[0] = 0x80;
        assert_eq!(to_java_bigint(&high).len(), 33);
        assert_eq!(from_java_bigint(&to_java_bigint(&high)), Some(high));

        let mut low = [0u8; 32];
        low[2] = 0x12;
        low[31] = 0x34;
        assert_eq!(to_java_bigint(&low).len(), 30);
        assert_eq!(from_java_bigint(&to_java_bigint(&low)), Some(low));

        assert_eq!(from_java_bigint(&[1u8; 33]), None);
    }

    #[test]
    fn pin_is_four_digits_and_uses_signed_bytes() {
        assert_eq!(pin_code(&[]), "0000");
        assert_eq!(pin_code(&[1]), "0001");
        // 0xFF is -1 as a signed byte.
        assert_eq!(pin_code(&[0xFF]), "0001");
        assert_eq!(pin_code(&[0, 1]), "0031");
    }
}
