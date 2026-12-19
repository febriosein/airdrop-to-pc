//! The encrypted channel used after the UKEY2 handshake ("D2D" SecureMessage):
//! AES-256-CBC + HMAC-SHA256, with a sequence number inside every message.

use std::fmt;

use aes::cipher::block_padding::Pkcs7;
use aes::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use hmac::{Hmac, Mac};
use prost::Message;
use rand::RngCore;
use rand::rngs::OsRng;
use sha2::Sha256;

use crate::proto::securegcm as gcm;
use crate::proto::securemessage as sm;
use crate::ukey2::{HandshakeKeys, hkdf_sha256};

type Aes256CbcEnc = cbc::Encryptor<aes::Aes256>;
type Aes256CbcDec = cbc::Decryptor<aes::Aes256>;
type HmacSha256 = Hmac<Sha256>;

/// SHA-256("D2D").
pub(crate) const D2D_SALT: [u8; 32] = [
    0x82, 0xAA, 0x55, 0xA0, 0xD3, 0x97, 0xF8, 0x83, 0x46, 0xCA, 0x1C, 0xEE, 0x8D, 0x39, 0x09, 0xB9,
    0x5F, 0x13, 0xFA, 0x7D, 0xEB, 0x1D, 0x4A, 0xB3, 0x83, 0x76, 0xB8, 0x25, 0x6D, 0xA8, 0x55, 0x10,
];

/// SHA-256("SecureMessage").
pub(crate) const SECURE_MESSAGE_SALT: [u8; 32] = [
    0xBF, 0x9D, 0x2A, 0x53, 0xC6, 0x36, 0x16, 0xD7, 0x5D, 0xB0, 0xA7, 0x16, 0x5B, 0x91, 0xC1, 0xEF,
    0x73, 0xE5, 0x37, 0xF2, 0x42, 0x74, 0x05, 0xFA, 0x23, 0x61, 0x0A, 0x4B, 0xE6, 0x57, 0x64, 0x2E,
];

const IV_LEN: usize = 16;

/// Which side of the handshake we were on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Sent ClientInit (the sending device).
    Client,
    /// Answered with ServerInit (the receiving device).
    Server,
}

/// Why an incoming encrypted message was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecureError {
    Malformed(&'static str),
    BadSignature,
    UnsupportedScheme,
    BadPadding,
    /// Replayed, dropped or reordered message.
    SequenceMismatch {
        expected: i32,
        got: i32,
    },
    SequenceOverflow,
}

impl fmt::Display for SecureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(what) => write!(f, "malformed {what}"),
            Self::BadSignature => f.write_str("HMAC verification failed"),
            Self::UnsupportedScheme => f.write_str("unsupported signature/encryption scheme"),
            Self::BadPadding => f.write_str("bad AES-CBC padding"),
            Self::SequenceMismatch { expected, got } => {
                write!(f, "sequence number {got}, expected {expected}")
            }
            Self::SequenceOverflow => f.write_str("sequence number overflow"),
        }
    }
}

impl std::error::Error for SecureError {}

struct DirectionKeys {
    encryption: [u8; 32],
    signing: [u8; 32],
}

fn direction_keys(d2d_key: &[u8; 32]) -> DirectionKeys {
    DirectionKeys {
        encryption: hkdf_sha256(d2d_key, &SECURE_MESSAGE_SALT, b"ENC:2"),
        signing: hkdf_sha256(d2d_key, &SECURE_MESSAGE_SALT, b"SIG:1"),
    }
}

/// Encrypts outgoing frames and decrypts incoming ones.
pub struct SecureChannel {
    send: DirectionKeys,
    recv: DirectionKeys,
    send_seq: i32,
    recv_seq: i32,
}

impl fmt::Debug for SecureChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecureChannel")
            .field("send_seq", &self.send_seq)
            .field("recv_seq", &self.recv_seq)
            .finish_non_exhaustive()
    }
}

impl SecureChannel {
    pub fn new(keys: &HandshakeKeys, role: Role) -> Self {
        let client = direction_keys(&hkdf_sha256(&keys.next_secret, &D2D_SALT, b"client"));
        let server = direction_keys(&hkdf_sha256(&keys.next_secret, &D2D_SALT, b"server"));
        let (send, recv) = match role {
            Role::Client => (client, server),
            Role::Server => (server, client),
        };
        Self {
            send,
            recv,
            send_seq: 0,
            recv_seq: 0,
        }
    }

    /// Wraps `plaintext` (a serialized OfflineFrame) into a serialized
    /// SecureMessage ready to be written as one frame.
    pub fn seal(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, SecureError> {
        self.send_seq = self
            .send_seq
            .checked_add(1)
            .ok_or(SecureError::SequenceOverflow)?;
        let d2d = gcm::DeviceToDeviceMessage {
            message: Some(plaintext.to_vec()),
            sequence_number: Some(self.send_seq),
        }
        .encode_to_vec();

        let mut iv = [0u8; IV_LEN];
        OsRng.fill_bytes(&mut iv);
        let ciphertext = Aes256CbcEnc::new(&self.send.encryption.into(), &iv.into())
            .encrypt_padded_vec_mut::<Pkcs7>(&d2d);

        let metadata = gcm::GcmMetadata {
            r#type: gcm::Type::DeviceToDeviceMessage as i32,
            version: Some(1),
        }
        .encode_to_vec();
        let header_and_body = sm::HeaderAndBody {
            header: sm::Header {
                signature_scheme: sm::SigScheme::HmacSha256 as i32,
                encryption_scheme: sm::EncScheme::Aes256Cbc as i32,
                iv: Some(iv.to_vec()),
                public_metadata: Some(metadata),
                ..Default::default()
            },
            body: ciphertext,
        }
        .encode_to_vec();

        let mut mac = <HmacSha256 as Mac>::new_from_slice(&self.send.signing)
            .expect("HMAC accepts any key length");
        mac.update(&header_and_body);
        let signature = mac.finalize().into_bytes().to_vec();

        Ok(sm::SecureMessage {
            header_and_body,
            signature,
        }
        .encode_to_vec())
    }

    /// Verifies and decrypts one incoming frame. Returns the inner OfflineFrame
    /// bytes. Any failure means the connection must be closed.
    pub fn open(&mut self, frame: &[u8]) -> Result<Vec<u8>, SecureError> {
        let message = sm::SecureMessage::decode(frame)
            .map_err(|_| SecureError::Malformed("SecureMessage"))?;

        let mut mac = <HmacSha256 as Mac>::new_from_slice(&self.recv.signing)
            .expect("HMAC accepts any key length");
        mac.update(&message.header_and_body);
        mac.verify_slice(&message.signature)
            .map_err(|_| SecureError::BadSignature)?;

        let hb = sm::HeaderAndBody::decode(message.header_and_body.as_slice())
            .map_err(|_| SecureError::Malformed("HeaderAndBody"))?;
        let header = hb.header;
        if header.signature_scheme != sm::SigScheme::HmacSha256 as i32
            || header.encryption_scheme != sm::EncScheme::Aes256Cbc as i32
        {
            return Err(SecureError::UnsupportedScheme);
        }
        let iv: [u8; IV_LEN] = header
            .iv()
            .try_into()
            .map_err(|_| SecureError::Malformed("IV"))?;

        let plaintext = Aes256CbcDec::new(&self.recv.encryption.into(), &iv.into())
            .decrypt_padded_vec_mut::<Pkcs7>(&hb.body)
            .map_err(|_| SecureError::BadPadding)?;
        let d2d = gcm::DeviceToDeviceMessage::decode(plaintext.as_slice())
            .map_err(|_| SecureError::Malformed("DeviceToDeviceMessage"))?;

        let expected = self
            .recv_seq
            .checked_add(1)
            .ok_or(SecureError::SequenceOverflow)?;
        if d2d.sequence_number() != expected {
            return Err(SecureError::SequenceMismatch {
                expected,
                got: d2d.sequence_number(),
            });
        }
        self.recv_seq = expected;
        Ok(d2d.message.unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use sha2::Digest;

    use super::*;

    fn keys() -> HandshakeKeys {
        HandshakeKeys {
            auth_string: [7; 32],
            next_secret: [9; 32],
        }
    }

    #[test]
    fn salts_are_sha256_of_their_labels() {
        assert_eq!(Sha256::digest(b"D2D").as_slice(), D2D_SALT);
        assert_eq!(
            Sha256::digest(b"SecureMessage").as_slice(),
            SECURE_MESSAGE_SALT
        );
    }

    #[test]
    fn round_trip_both_directions() {
        let mut client = SecureChannel::new(&keys(), Role::Client);
        let mut server = SecureChannel::new(&keys(), Role::Server);
        for i in 0..3u8 {
            let sealed = client.seal(&[i; 40]).unwrap();
            assert_eq!(server.open(&sealed).unwrap(), vec![i; 40]);
            let sealed = server.seal(b"reply").unwrap();
            assert_eq!(client.open(&sealed).unwrap(), b"reply");
        }
    }

    #[test]
    fn rejects_tampering_replay_and_wrong_direction() {
        let mut client = SecureChannel::new(&keys(), Role::Client);
        let mut server = SecureChannel::new(&keys(), Role::Server);

        let sealed = client.seal(b"hello").unwrap();
        let mut tampered = sealed.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert_eq!(server.open(&tampered), Err(SecureError::BadSignature));

        assert_eq!(server.open(&sealed).unwrap(), b"hello");
        assert_eq!(
            server.open(&sealed),
            Err(SecureError::SequenceMismatch {
                expected: 2,
                got: 1
            })
        );

        // A message sealed with the server's own sending keys must not open.
        let mut other_server = SecureChannel::new(&keys(), Role::Server);
        let reflected = other_server.seal(b"x").unwrap();
        assert_eq!(server.open(&reflected), Err(SecureError::BadSignature));
    }
}
