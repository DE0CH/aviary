//! Aviary spawn certification: `hermit` signs a short-lived P-256 certificate at sandbox boot binding the sandbox's
//! identity `(sandboxId, conversationId, person, image)` to an ephemeral P-256 keypair delivered only in the
//! sandbox's RAM environment. Downstream vaults trust `hermit`'s public key (`GET /v1/spawn-signing-key`) and verify
//! both the certificate and a fresh proof-of-possession signed by the sandbox's key.

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use ring::rand::SystemRandom;
use ring::signature::{
    ECDSA_P256_SHA256_ASN1, ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair as _, UnparsedPublicKey,
};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

/// Environment variable carrying the signed spawn certificate JSON (`SignedDoc`).
pub const ENV_SPAWN_CERT: &str = "AVIARY_SPAWN_CERT";
/// Environment variable carrying the sandbox's ephemeral PKCS#8 P-256 private key (base64 DER).
pub const ENV_SPAWN_KEY: &str = "AVIARY_SPAWN_KEY";
/// Certificate `kind` tag.
pub const CERT_KIND: &str = "aviary-spawn-cert";
/// Signature algorithm reported by `GET /v1/spawn-signing-key`.
pub const ALGORITHM: &str = "ECDSA-P256-SHA256";

/// Errors loading or using a spawn-signing key.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("spawn signing key: invalid base64 or PEM")]
    Encoding,
    #[error("spawn signing key: not a valid PKCS#8 P-256 private key")]
    KeyRejected,
    #[error("spawn signing key: key generation failed")]
    KeyGen,
    #[error("spawn signing key: signing failed")]
    Sign,
    #[error("spawn signing key: JSON encoding failed: {0}")]
    Json(#[from] serde_json::Error),
}

/// A signed JSON document (`{payload, sig}`), byte-for-byte compatible with P-256 ASN.1 DER verification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedDoc {
    pub payload: String,
    pub sig: String,
}

/// Canonical payload of an Aviary spawn certificate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpawnCertPayload {
    pub kind: String,
    pub sandbox_id: Uuid,
    pub conversation_id: Uuid,
    pub person: String,
    pub image: String,
    /// Base64 of the 65-byte uncompressed SEC1 P-256 public point.
    pub sandbox_key: String,
    pub issued_at: String,
    pub expires_at: String,
}

/// Public response of `GET /v1/spawn-signing-key`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicSpawnKey {
    pub algorithm: String,
    pub public_key: String,
}

/// Certified material handed to one newly created sandbox in RAM.
#[derive(Clone)]
pub struct CertifiedSandbox {
    /// JSON-serialized [`SignedDoc`] whose payload is [`SpawnCertPayload`].
    pub cert_json: String,
    /// Base64 PKCS#8 DER of the sandbox's ephemeral P-256 private key.
    pub private_key_b64: String,
    /// Base64 65-byte uncompressed SEC1 P-256 public key.
    pub public_key_b64: String,
}

impl fmt::Debug for CertifiedSandbox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CertifiedSandbox")
            .field("public_key_b64", &self.public_key_b64)
            .finish_non_exhaustive()
    }
}

/// `hermit`'s long-lived P-256 spawn-certifying key.
pub struct SpawnSigner {
    key_pair: EcdsaKeyPair,
    public_key_b64: String,
    rng: SystemRandom,
}

impl fmt::Debug for SpawnSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SpawnSigner")
            .field("public_key_b64", &self.public_key_b64)
            .finish_non_exhaustive()
    }
}

impl SpawnSigner {
    /// Parses a PKCS#8 P-256 private key from PEM (`-----BEGIN PRIVATE KEY-----`) or raw base64 DER.
    ///
    /// # Errors
    /// When the input is neither valid PEM nor base64 PKCS#8 P-256 DER.
    pub fn parse(raw: &str) -> Result<Self, Error> {
        let der = decode_pkcs8(raw)?;
        let rng = SystemRandom::new();
        let key_pair =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &der, &rng).map_err(|_| Error::KeyRejected)?;
        let public_key_b64 = B64.encode(key_pair.public_key().as_ref());
        Ok(Self {
            key_pair,
            public_key_b64,
            rng,
        })
    }

    /// Generates a fresh random P-256 spawn-signing key (tests and keygen).
    ///
    /// # Errors
    /// When system randomness or PKCS#8 generation fails.
    pub fn generate() -> Result<Self, Error> {
        let rng = SystemRandom::new();
        let doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).map_err(|_| Error::KeyGen)?;
        let key_pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, doc.as_ref(), &rng)
            .map_err(|_| Error::KeyRejected)?;
        let public_key_b64 = B64.encode(key_pair.public_key().as_ref());
        Ok(Self {
            key_pair,
            public_key_b64,
            rng,
        })
    }

    /// Base64 of the 65-byte uncompressed SEC1 P-256 public key.
    #[must_use]
    pub fn public_key_b64(&self) -> &str {
        &self.public_key_b64
    }

    /// Response payload for `GET /v1/spawn-signing-key`.
    #[must_use]
    pub fn public_info(&self) -> PublicSpawnKey {
        PublicSpawnKey {
            algorithm: ALGORITHM.to_owned(),
            public_key: self.public_key_b64.clone(),
        }
    }

    /// Generates an ephemeral P-256 keypair for a sandbox and signs its spawn certificate.
    ///
    /// # Errors
    /// When key generation, JSON encoding, or signing fails.
    pub fn certify(
        &self,
        sandbox_id: Uuid,
        conversation_id: Uuid,
        person: &str,
        image: &str,
        expires_at: OffsetDateTime,
    ) -> Result<CertifiedSandbox, Error> {
        let pkcs8 =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &self.rng).map_err(|_| Error::KeyGen)?;
        let sbx_kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &self.rng)
            .map_err(|_| Error::KeyRejected)?;
        let public_key_b64 = B64.encode(sbx_kp.public_key().as_ref());
        let issued_at = OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default();
        let expires_s = expires_at
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default();
        let payload = go_json(&SpawnCertPayload {
            kind: CERT_KIND.to_owned(),
            sandbox_id,
            conversation_id,
            person: person.to_owned(),
            image: image.to_owned(),
            sandbox_key: public_key_b64.clone(),
            issued_at,
            expires_at: expires_s,
        })?;
        let sig = self
            .key_pair
            .sign(&self.rng, payload.as_bytes())
            .map_err(|_| Error::Sign)?;
        let doc = SignedDoc {
            payload,
            sig: B64.encode(sig.as_ref()),
        };
        Ok(CertifiedSandbox {
            cert_json: go_json(&doc)?,
            private_key_b64: B64.encode(pkcs8.as_ref()),
            public_key_b64,
        })
    }
}

/// Verifies a [`SignedDoc`] against a base64-encoded 65-byte uncompressed P-256 public key.
#[must_use]
pub fn verify_doc(public_key_b64: &str, doc: &SignedDoc) -> bool {
    let (Ok(pub_bytes), Ok(sig_bytes)) = (B64.decode(public_key_b64), B64.decode(&doc.sig)) else {
        return false;
    };
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, &pub_bytes)
        .verify(doc.payload.as_bytes(), &sig_bytes)
        .is_ok()
}

fn decode_pkcs8(raw: &str) -> Result<Vec<u8>, Error> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Error::Encoding);
    }
    let b64_body: String = if trimmed.contains("-----BEGIN") {
        trimmed
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with("-----"))
            .collect()
    } else {
        trimmed.chars().filter(|c| !c.is_whitespace()).collect()
    };
    B64.decode(b64_body).map_err(|_| Error::Encoding)
}

/// Compact JSON with Go-compatible escaping (`<`, `>`, `&`, U+2028, U+2029).
fn go_json<T: Serialize + ?Sized>(v: &T) -> Result<String, serde_json::Error> {
    let s = serde_json::to_string(v)?;
    if !s.contains(['<', '>', '&', '\u{2028}', '\u{2029}']) {
        return Ok(s);
    }
    let mut out = String::with_capacity(s.len() + 16);
    for c in s.chars() {
        match c {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c => out.push(c),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn certify_round_trip_and_tamper_rejection() {
        let signer = SpawnSigner::generate().unwrap();
        let pub_bytes = B64.decode(signer.public_key_b64()).unwrap();
        assert_eq!(pub_bytes.len(), 65);
        assert_eq!(pub_bytes[0], 0x04);

        let sid = Uuid::from_u128(10);
        let cid = Uuid::from_u128(20);
        let exp = OffsetDateTime::now_utc() + time::Duration::hours(8);
        let cert = signer.certify(sid, cid, "dev@example.com", "sha256:abcd", exp).unwrap();
        let doc: SignedDoc = serde_json::from_str(&cert.cert_json).unwrap();
        assert!(verify_doc(signer.public_key_b64(), &doc));

        let payload: SpawnCertPayload = serde_json::from_str(&doc.payload).unwrap();
        assert_eq!(payload.kind, CERT_KIND);
        assert_eq!(payload.sandbox_id, sid);
        assert_eq!(payload.conversation_id, cid);
        assert_eq!(payload.person, "dev@example.com");
        assert_eq!(payload.image, "sha256:abcd");
        assert_eq!(payload.sandbox_key, cert.public_key_b64);

        // Tampered payload or wrong key must fail verification.
        let mut tampered = doc.clone();
        tampered.payload = tampered.payload.replace("dev@example.com", "evil@example.com");
        assert!(!verify_doc(signer.public_key_b64(), &tampered));
        let other = SpawnSigner::generate().unwrap();
        assert!(!verify_doc(other.public_key_b64(), &doc));

        // Sandbox private key parses back as PKCS#8 P-256 and matches the certified public key.
        let sbx_signer = SpawnSigner::parse(&cert.private_key_b64).unwrap();
        assert_eq!(sbx_signer.public_key_b64(), cert.public_key_b64);
    }

    #[test]
    fn parses_pem_and_raw_base64_pkcs8() {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let b64 = B64.encode(pkcs8.as_ref());
        let pem = format!("-----BEGIN PRIVATE KEY-----\n{b64}\n-----END PRIVATE KEY-----\n");

        let from_b64 = SpawnSigner::parse(&b64).unwrap();
        let from_pem = SpawnSigner::parse(&pem).unwrap();
        assert_eq!(from_b64.public_key_b64(), from_pem.public_key_b64());
        assert!(SpawnSigner::parse("").is_err());
        assert!(SpawnSigner::parse("not-a-key").is_err());
    }
}
