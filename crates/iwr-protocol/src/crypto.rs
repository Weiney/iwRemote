use std::fmt;

use base64::engine::general_purpose::STANDARD as B64_STD;
use base64::Engine as _;
use chacha20poly1305::aead::{Aead, AeadInPlace, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use hmac::{Hmac, Mac};
use pbkdf2::pbkdf2_hmac;
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret as X25519StaticSecret};

type HmacSha256 = Hmac<Sha256>;

const TRANSCRIPT_DOMAIN: &[u8] = b"iwr-v3-hello";
const C2H_DOMAIN: &[u8] = b"iwr-v3-c2h";
const H2C_DOMAIN: &[u8] = b"iwr-v3-h2c";
const AUTH_DOMAIN: &[u8] = b"iwr-v3-auth";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    InvalidSharedSecret,
    InvalidSequence { expected: u64, got: u64 },
    SequenceExhausted,
    FrameTooShort { len: usize },
    AeadFailure,
    InvalidBase64,
    InvalidHex,
    InvalidLength { expected: usize, got: usize },
    InvalidJson(String),
    InvalidWireHeader(&'static str),
    InvalidConnectLink(&'static str),
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSharedSecret => write!(f, "invalid or low-order X25519 shared secret"),
            Self::InvalidSequence { expected, got } => {
                write!(f, "invalid frame sequence: expected {expected}, got {got}")
            }
            Self::SequenceExhausted => write!(f, "directional cipher sequence exhausted"),
            Self::FrameTooShort { len } => write!(f, "encrypted frame too short ({len} bytes)"),
            Self::AeadFailure => write!(f, "ChaCha20-Poly1305 authentication failed"),
            Self::InvalidBase64 => write!(f, "invalid base64 encoding"),
            Self::InvalidHex => write!(f, "invalid hex encoding"),
            Self::InvalidLength { expected, got } => {
                write!(f, "invalid byte length: expected {expected}, got {got}")
            }
            Self::InvalidJson(err) => write!(f, "invalid JSON payload: {err}"),
            Self::InvalidWireHeader(msg) => write!(f, "invalid binary wire header: {msg}"),
            Self::InvalidConnectLink(msg) => write!(f, "invalid connect link: {msg}"),
        }
    }
}

impl std::error::Error for ProtocolError {}

#[derive(Clone)]
pub struct IdentityKeypair {
    signing: SigningKey,
}

impl fmt::Debug for IdentityKeypair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IdentityKeypair")
            .field("fingerprint", &self.fingerprint())
            .finish()
    }
}

impl IdentityKeypair {
    pub fn generate() -> Self {
        let mut secret = [0u8; 32];
        OsRng.fill_bytes(&mut secret);
        Self::from_secret_bytes(secret)
    }

    pub fn from_secret_bytes(secret: [u8; 32]) -> Self {
        Self {
            signing: SigningKey::from_bytes(&secret),
        }
    }

    pub fn secret_bytes(&self) -> [u8; 32] {
        self.signing.to_bytes()
    }

    pub fn public_bytes(&self) -> [u8; 32] {
        self.signing.verifying_key().to_bytes()
    }

    pub fn fingerprint(&self) -> String {
        fingerprint_of(&self.public_bytes())
    }

    pub fn sign(&self, msg: &[u8]) -> [u8; 64] {
        self.signing.sign(msg).to_bytes()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionKeys {
    pub c2h_key: [u8; 32],
    pub h2c_key: [u8; 32],
    pub auth_token: [u8; 32],
}

pub fn x25519_keypair() -> ([u8; 32], [u8; 32]) {
    let mut secret = [0u8; 32];
    OsRng.fill_bytes(&mut secret);
    let public = x25519_public_key(&secret);
    (secret, public)
}

pub fn x25519_public_key(secret: &[u8; 32]) -> [u8; 32] {
    let sk = X25519StaticSecret::from(*secret);
    X25519PublicKey::from(&sk).to_bytes()
}

pub fn x25519_diffie_hellman(
    secret: &[u8; 32],
    peer_public: &[u8; 32],
) -> Result<[u8; 32], ProtocolError> {
    let sk = X25519StaticSecret::from(*secret);
    let pk = X25519PublicKey::from(*peer_public);
    let shared = sk.diffie_hellman(&pk).to_bytes();
    if bool::from(shared.ct_eq(&[0u8; 32])) {
        return Err(ProtocolError::InvalidSharedSecret);
    }
    Ok(shared)
}

pub fn verify_identity_sig(pk: &[u8; 32], msg: &[u8], sig: &[u8; 64]) -> bool {
    let Ok(verifying) = VerifyingKey::from_bytes(pk) else {
        return false;
    };
    let signature = Signature::from_bytes(sig);
    verifying.verify_strict(msg, &signature).is_ok()
}

pub fn fingerprint_of(identity_pk: &[u8; 32]) -> String {
    let digest = Sha256::digest(identity_pk);
    encode_hex(&digest[0..8])
}

pub fn compute_transcript_hash(
    ctl_pk: &[u8; 32],
    ctl_nonce: &[u8; 16],
    host_pk: &[u8; 32],
    host_nonce: &[u8; 16],
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(TRANSCRIPT_DOMAIN);
    hasher.update(ctl_pk);
    hasher.update(ctl_nonce);
    hasher.update(host_pk);
    hasher.update(host_nonce);
    hasher.finalize().into()
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(key).expect("HMAC accepts any key size");
    mac.update(data);
    mac.finalize().into_bytes().into()
}

fn hmac_sha256_labeled(key: &[u8], label: &[u8], data: &[u8]) -> [u8; 32] {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(key).expect("HMAC accepts any key size");
    mac.update(label);
    mac.update(data);
    mac.finalize().into_bytes().into()
}

pub fn derive_session_keys(
    shared_secret: &[u8; 32],
    ctl_nonce: &[u8; 16],
    host_nonce: &[u8; 16],
    transcript_hash: &[u8; 32],
) -> Result<SessionKeys, ProtocolError> {
    if bool::from(shared_secret.ct_eq(&[0u8; 32])) {
        return Err(ProtocolError::InvalidSharedSecret);
    }
    let mut salt_key = [0u8; 32];
    salt_key[0..16].copy_from_slice(ctl_nonce);
    salt_key[16..32].copy_from_slice(host_nonce);

    let prk = hmac_sha256(&salt_key, shared_secret);
    let c2h_key = hmac_sha256_labeled(&prk, C2H_DOMAIN, transcript_hash);
    let h2c_key = hmac_sha256_labeled(&prk, H2C_DOMAIN, transcript_hash);
    let auth_token = hmac_sha256_labeled(&prk, AUTH_DOMAIN, transcript_hash);

    Ok(SessionKeys {
        c2h_key,
        h2c_key,
        auth_token,
    })
}

pub fn derive_password_key(password: &str, salt: &[u8], iterations: u32) -> [u8; 32] {
    let rounds = iterations.max(1);
    let mut out = [0u8; 32];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), salt, rounds, &mut out);
    out
}

pub fn compute_password_proof(pw_key: &[u8; 32], auth_token: &[u8; 32]) -> [u8; 32] {
    hmac_sha256(pw_key, auth_token)
}

pub fn verify_password_proof(
    pw_key: &[u8; 32],
    auth_token: &[u8; 32],
    candidate_proof: &[u8],
) -> bool {
    if candidate_proof.len() != 32 {
        return false;
    }
    let expected = compute_password_proof(pw_key, auth_token);
    bool::from(expected.as_slice().ct_eq(candidate_proof))
}

pub struct DirectionalCipher {
    cipher: ChaCha20Poly1305,
    seq: u64,
}

impl fmt::Debug for DirectionalCipher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DirectionalCipher")
            .field("seq", &self.seq)
            .finish()
    }
}

impl DirectionalCipher {
    pub const MIN_FRAME_LEN: usize = 8 + 1 + 16;

    pub fn new(key: [u8; 32]) -> Self {
        Self {
            cipher: ChaCha20Poly1305::new(Key::from_slice(&key)),
            seq: 0,
        }
    }

    pub fn seq(&self) -> u64 {
        self.seq
    }

    pub fn seal_into(
        &mut self,
        channel: u8,
        payload: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<(), ProtocolError> {
        if self.seq == u64::MAX {
            return Err(ProtocolError::SequenceExhausted);
        }
        let seq_bytes = self.seq.to_be_bytes();
        let mut nonce_bytes = [0u8; 12];
        nonce_bytes[4..12].copy_from_slice(&seq_bytes);

        let total_len = 8usize
            .checked_add(1)
            .and_then(|n| n.checked_add(payload.len()))
            .and_then(|n| n.checked_add(16))
            .ok_or(ProtocolError::AeadFailure)?;

        out.clear();
        out.reserve(total_len);
        out.extend_from_slice(&seq_bytes);
        out.push(channel);
        out.extend_from_slice(payload);

        let tag = self
            .cipher
            .encrypt_in_place_detached(
                Nonce::from_slice(&nonce_bytes),
                &seq_bytes,
                &mut out[8..],
            )
            .map_err(|_| ProtocolError::AeadFailure)?;
        out.extend_from_slice(tag.as_slice());

        self.seq += 1;
        Ok(())
    }

    pub fn seal(&mut self, channel: u8, payload: &[u8]) -> Result<Vec<u8>, ProtocolError> {
        let mut out = Vec::with_capacity(8 + 1 + payload.len() + 16);
        self.seal_into(channel, payload, &mut out)?;
        Ok(out)
    }

    pub fn open(&mut self, frame: &[u8]) -> Result<(u8, Vec<u8>), ProtocolError> {
        if frame.len() < Self::MIN_FRAME_LEN {
            return Err(ProtocolError::FrameTooShort { len: frame.len() });
        }
        let seq_bytes: [u8; 8] = frame[0..8].try_into().expect("slice len checked");
        let frame_seq = u64::from_be_bytes(seq_bytes);
        if frame_seq != self.seq {
            return Err(ProtocolError::InvalidSequence {
                expected: self.seq,
                got: frame_seq,
            });
        }

        let mut nonce_bytes = [0u8; 12];
        nonce_bytes[4..12].copy_from_slice(&seq_bytes);

        let plaintext = self
            .cipher
            .decrypt(
                Nonce::from_slice(&nonce_bytes),
                Payload {
                    msg: &frame[8..],
                    aad: &seq_bytes,
                },
            )
            .map_err(|_| ProtocolError::AeadFailure)?;

        if plaintext.is_empty() {
            return Err(ProtocolError::FrameTooShort { len: frame.len() });
        }

        self.seq = self
            .seq
            .checked_add(1)
            .ok_or(ProtocolError::SequenceExhausted)?;
        Ok((plaintext[0], plaintext[1..].to_vec()))
    }
}

pub fn encode_base64(bytes: &[u8]) -> String {
    B64_STD.encode(bytes)
}

pub fn decode_base64(s: &str) -> Result<Vec<u8>, ProtocolError> {
    B64_STD.decode(s).map_err(|_| ProtocolError::InvalidBase64)
}

pub fn decode_base64_fixed<const N: usize>(s: &str) -> Result<[u8; N], ProtocolError> {
    let bytes = decode_base64(s)?;
    let got = bytes.len();
    bytes
        .try_into()
        .map_err(|_| ProtocolError::InvalidLength { expected: N, got })
}

pub fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0x0f)]));
    }
    out
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn decode_hex(s: &str) -> Result<Vec<u8>, ProtocolError> {
    let raw = s.as_bytes();
    if !raw.len().is_multiple_of(2) {
        return Err(ProtocolError::InvalidHex);
    }
    let mut out = Vec::with_capacity(raw.len() / 2);
    for &[hi_b, lo_b] in raw.as_chunks::<2>().0 {
        let hi = hex_nibble(hi_b).ok_or(ProtocolError::InvalidHex)?;
        let lo = hex_nibble(lo_b).ok_or(ProtocolError::InvalidHex)?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}
