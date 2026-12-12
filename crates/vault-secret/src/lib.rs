//! Stateless vault secret client (`vault-secret` / `session-secret`).
//!
//! Fetches requested keys per invocation over HTTP (through `HTTP_PROXY` to the configured vault route, e.g.
//! `http://kernel/aviary/*`), authenticated by the sandbox's Aviary spawn certificate (`AVIARY_SPAWN_CERT`) and a
//! fresh ECDSA P-256 proof-of-possession signed by `AVIARY_SPAWN_KEY`.
//!
//! Every pull generates a one-shot ephemeral P-256 ECDH keypair in RAM; the vault seals the requested key/value map
//! directly to that ephemeral public key (`ECDH-P256 + HKDF-SHA256("aviary/vault-secrets") + AES-256-GCM`), so the
//! egress proxy never sees plaintext secrets and no secret ever sits on disk or in idle sandbox RAM.

use std::collections::{BTreeMap, HashSet};
use std::io::Write as _;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::os::unix::process::CommandExt as _;
use std::process::Command;
use std::time::Duration;

use aviary_core::env;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::agreement::{ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey, agree_ephemeral};
use ring::hkdf::{HKDF_SHA256, KeyType, Salt};
use ring::rand::{SecureRandom as _, SystemRandom};
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

/// Environment variable carrying the sandbox proxy URL (`http://sbx:<token>@<proxy>`).
pub const ENV_HTTP_PROXY: &str = "HTTP_PROXY";
/// Environment variable carrying the signed spawn certificate JSON (`{payload, sig}`).
pub const ENV_SPAWN_CERT: &str = "AVIARY_SPAWN_CERT";
/// Environment variable carrying the sandbox's ephemeral PKCS#8 P-256 private key (base64 DER).
pub const ENV_SPAWN_KEY: &str = "AVIARY_SPAWN_KEY";
/// Optional vault base URL override (defaults to `http://kernel`, routed through `HTTP_PROXY`).
pub const ENV_SECRETS_URL: &str = "AVIARY_SECRETS_URL";
/// Default vault base URL routed through the sandbox egress proxy.
pub const DEFAULT_SECRETS_URL: &str = "http://kernel";
/// HKDF info label shared with the vault's `/aviary/pull` sealing.
pub const SEAL_INFO: &str = "aviary/vault-secrets";

const USAGE: &str = "\
Usage:
  vault-secret --names                          # list available key names, one per line
  vault-secret --keys K1,K2 --exec CMD [ARG...] # run CMD with K1,K2 injected into its env
  vault-secret --keys K1,K2 --write FILE        # write `export K='value'` lines to FILE (mode 0600)";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedDoc {
    pub payload: String,
    pub sig: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sealed {
    /// Base64 of the 65-byte uncompressed ephemeral P-256 public key.
    pub e: String,
    /// Base64 of `nonce(12B) || AES-256-GCM ciphertext+tag`.
    pub data: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CertClaims {
    sandbox_id: String,
    conversation_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NamesPayload<'a> {
    kind: &'static str,
    sandbox_id: &'a str,
    conversation_id: &'a str,
    nonce: &'a str,
    ts: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PullPayload<'a> {
    kind: &'static str,
    sandbox_id: &'a str,
    conversation_id: &'a str,
    nonce: &'a str,
    ts: i64,
    reply_key: &'a str,
    keys: &'a [String],
}

#[derive(Serialize)]
struct VaultRequest {
    cert: SignedDoc,
    request: SignedDoc,
}

#[derive(Deserialize)]
struct NamesReplyPayload {
    #[serde(default)]
    names: Vec<String>,
}

#[derive(Deserialize)]
struct PullReplyPayload {
    sealed: Sealed,
}

#[derive(Deserialize)]
struct ErrorReplyPayload {
    #[serde(default)]
    error: String,
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Names,
    Write { keys: Vec<String>, path: String },
    Exec { keys: Vec<String>, cmd: Vec<String> },
}

fn valid_env_name(name: &str) -> bool {
    let mut b = name.bytes();
    let Some(first) = b.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_') && b.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

fn parse_action(args: &[String]) -> Option<Action> {
    if args.len() == 1 && args[0] == "--names" {
        return Some(Action::Names);
    }
    if args.len() == 4 && args[0] == "--keys" && args[2] == "--write" && !args[3].starts_with('-') {
        let keys = parse_keys(&args[1])?;
        return Some(Action::Write {
            keys,
            path: args[3].clone(),
        });
    }
    if args.len() >= 4 && args[0] == "--keys" && args[2] == "--exec" {
        let keys = parse_keys(&args[1])?;
        return Some(Action::Exec {
            keys,
            cmd: args[3..].to_vec(),
        });
    }
    None
}

fn parse_keys(raw: &str) -> Option<Vec<String>> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for k in raw.split(',').filter(|s| !s.is_empty()) {
        if !valid_env_name(k) {
            return None;
        }
        if seen.insert(k) {
            out.push(k.to_owned());
        }
    }
    (!out.is_empty()).then_some(out)
}

fn err_line(msg: &str) -> i32 {
    let _ = writeln!(std::io::stderr(), "vault-secret: {msg}");
    1
}

/// CLI entrypoint for `vault-secret` (and symlinked `session-secret`).
#[must_use]
pub fn cli(args: &[String]) -> i32 {
    let Some(action) = parse_action(args) else {
        let _ = writeln!(std::io::stderr(), "{USAGE}");
        return 2;
    };
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
        return err_line("runtime failed to start");
    };
    let res = rt.block_on(run_action(action));
    match res {
        Ok(code) => code,
        Err(msg) => err_line(&msg),
    }
}

async fn run_action(action: Action) -> Result<i32, String> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let cert_raw = env::try_required(ENV_SPAWN_CERT).map_err(|_| format!("{ENV_SPAWN_CERT} is not set"))?;
    let key_raw = env::try_required(ENV_SPAWN_KEY).map_err(|_| format!("{ENV_SPAWN_KEY} is not set"))?;
    let base_url = env::try_required(ENV_SECRETS_URL).unwrap_or_else(|_| DEFAULT_SECRETS_URL.to_owned());
    let base_url = base_url.trim_end_matches('/').to_owned();

    let cert: SignedDoc = serde_json::from_str(&cert_raw).map_err(|e| format!("invalid {ENV_SPAWN_CERT}: {e}"))?;
    let claims: CertClaims =
        serde_json::from_str(&cert.payload).map_err(|e| format!("invalid spawn cert payload: {e}"))?;
    let der = B64
        .decode(key_raw.trim())
        .map_err(|_| format!("invalid base64 in {ENV_SPAWN_KEY}"))?;
    let rng = SystemRandom::new();
    let signer = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &der, &rng)
        .map_err(|_| format!("invalid PKCS#8 P-256 key in {ENV_SPAWN_KEY}"))?;

    let mut builder = reqwest::Client::builder()
        .tls_backend_preconfigured(aviary_core::http::tls_config())
        .timeout(Duration::from_secs(60));
    if let Ok(proxy_url) = env::try_required(ENV_HTTP_PROXY) {
        let proxy = reqwest::Proxy::all(&proxy_url).map_err(|e| format!("invalid proxy: {e}"))?;
        builder = builder.no_proxy().proxy(proxy);
    }
    let http = builder.build().map_err(|e| format!("http client: {e}"))?;

    let nonce = random_nonce_hex(&rng)?;
    let ts = OffsetDateTime::now_utc().unix_timestamp();

    match action {
        Action::Names => {
            let payload = go_json(&NamesPayload {
                kind: "aviary-secret-names",
                sandbox_id: &claims.sandbox_id,
                conversation_id: &claims.conversation_id,
                nonce: &nonce,
                ts,
            })?;
            let req_doc = sign_doc(&signer, &rng, payload)?;
            let doc = post_vault(
                &http,
                &format!("{base_url}/aviary/names"),
                &VaultRequest { cert, request: req_doc },
            )
            .await?;
            let parsed: NamesReplyPayload =
                serde_json::from_str(&doc.payload).map_err(|e| format!("vault names response: {e}"))?;
            let mut out = std::io::stdout().lock();
            for name in parsed.names {
                let _ = writeln!(out, "{name}");
            }
            Ok(0)
        }
        Action::Write { keys, path } => {
            let values = fetch_keys(&http, &base_url, &cert, &claims, &signer, &rng, &nonce, ts, &keys).await?;
            write_env_file(&path, &keys, &values)?;
            let _ = writeln!(
                std::io::stdout(),
                "wrote {} secret(s) to {path}: {}",
                keys.len(),
                keys.join(", ")
            );
            Ok(0)
        }
        Action::Exec { keys, cmd } => {
            let values = fetch_keys(&http, &base_url, &cert, &claims, &signer, &rng, &nonce, ts, &keys).await?;
            let mut command = Command::new(&cmd[0]);
            command.args(&cmd[1..]);
            for k in &keys {
                if let Some(v) = values.get(k) {
                    command.env(k, v);
                }
            }
            let err = command.exec();
            Err(format!("exec {}: {err}", cmd[0]))
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn fetch_keys(
    http: &reqwest::Client,
    base_url: &str,
    cert: &SignedDoc,
    claims: &CertClaims,
    signer: &EcdsaKeyPair,
    rng: &SystemRandom,
    nonce: &str,
    ts: i64,
    keys: &[String],
) -> Result<BTreeMap<String, String>, String> {
    let eph = EphemeralPrivateKey::generate(&ECDH_P256, rng).map_err(|_| "ephemeral keygen failed".to_owned())?;
    let reply_pub = eph
        .compute_public_key()
        .map_err(|_| "ephemeral pubkey failed".to_owned())?;
    let reply_key_b64 = B64.encode(reply_pub.as_ref());
    let payload = go_json(&PullPayload {
        kind: "aviary-secret-pull",
        sandbox_id: &claims.sandbox_id,
        conversation_id: &claims.conversation_id,
        nonce,
        ts,
        reply_key: &reply_key_b64,
        keys,
    })?;
    let req_doc = sign_doc(signer, rng, payload)?;
    let doc = post_vault(
        http,
        &format!("{base_url}/aviary/pull"),
        &VaultRequest {
            cert: cert.clone(),
            request: req_doc,
        },
    )
    .await?;
    let reply: PullReplyPayload =
        serde_json::from_str(&doc.payload).map_err(|e| format!("vault pull response: {e}"))?;
    let plain = open_sealed(eph, &reply.sealed, SEAL_INFO)?;
    let map: BTreeMap<String, String> =
        serde_json::from_slice(&plain).map_err(|e| format!("unsealed secrets JSON: {e}"))?;
    let missing: Vec<&str> = keys
        .iter()
        .filter(|k| !map.contains_key(k.as_str()))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        return Err(format!("not held in this session: {}", missing.join(", ")));
    }
    Ok(map)
}

async fn post_vault(http: &reqwest::Client, url: &str, body: &VaultRequest) -> Result<SignedDoc, String> {
    let resp = http
        .post(url)
        .json(body)
        .send()
        .await
        .map_err(|e| format!("vault unreachable: {e}"))?;
    let status = resp.status();
    let text = resp.text().await.map_err(|e| format!("reading vault response: {e}"))?;
    if !status.is_success() {
        let msg = serde_json::from_str::<SignedDoc>(&text)
            .ok()
            .and_then(|d| serde_json::from_str::<ErrorReplyPayload>(&d.payload).ok())
            .filter(|e| !e.error.is_empty())
            .map_or_else(|| text.chars().take(300).collect(), |e| e.error);
        return Err(format!("vault HTTP {}: {msg}", status.as_u16()));
    }
    serde_json::from_str(&text).map_err(|e| format!("invalid vault document: {e}"))
}

fn sign_doc(signer: &EcdsaKeyPair, rng: &SystemRandom, payload: String) -> Result<SignedDoc, String> {
    let sig = signer
        .sign(rng, payload.as_bytes())
        .map_err(|_| "proof-of-possession signing failed".to_owned())?;
    Ok(SignedDoc {
        payload,
        sig: B64.encode(sig.as_ref()),
    })
}

fn random_nonce_hex(rng: &SystemRandom) -> Result<String, String> {
    let mut b = [0u8; 16];
    rng.fill(&mut b).map_err(|_| "random nonce failed".to_owned())?;
    let mut s = String::with_capacity(32);
    for x in b {
        use std::fmt::Write as _;
        let _ = write!(s, "{x:02x}");
    }
    Ok(s)
}

fn write_env_file(path: &str, keys: &[String], values: &BTreeMap<String, String>) -> Result<(), String> {
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("opening {path}: {e}"))?;
    for k in keys {
        if let Some(v) = values.get(k) {
            let quoted = shell_quote(v);
            writeln!(f, "export {k}={quoted}").map_err(|e| format!("writing {path}: {e}"))?;
        }
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(|e| format!("chmod {path}: {e}"))?;
    Ok(())
}

fn shell_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("'\"'\"'");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

struct KeyLen32;
impl KeyType for KeyLen32 {
    fn len(&self) -> usize {
        32
    }
}

/// Opens a `Sealed` payload (`ECDH-P256 + HKDF-SHA256(info) + AES-256-GCM(nonce || ct)`).
///
/// # Errors
/// When base64 decoding, ECDH agreement, HKDF expansion, or AES-GCM decryption fails.
pub fn open_sealed(eph: EphemeralPrivateKey, sealed: &Sealed, info: &str) -> Result<Vec<u8>, String> {
    let peer_bytes = B64
        .decode(&sealed.e)
        .map_err(|_| "sealed ephemeral key: bad base64".to_owned())?;
    let mut raw = B64
        .decode(&sealed.data)
        .map_err(|_| "sealed data: bad base64".to_owned())?;
    if raw.len() < 12 + 16 {
        return Err("sealed data too short".to_owned());
    }
    let nonce_arr: [u8; 12] = raw[..12].try_into().map_err(|_| "sealed nonce length".to_owned())?;
    let peer = UnparsedPublicKey::new(&ECDH_P256, &peer_bytes);
    let key_bytes: [u8; 32] = agree_ephemeral(eph, &peer, |shared| {
        let prk = Salt::new(HKDF_SHA256, &[]).extract(shared);
        let info_slice = [info.as_bytes()];
        let okm = prk.expand(&info_slice, KeyLen32).ok()?;
        let mut out = [0u8; 32];
        okm.fill(&mut out).ok()?;
        Some(out)
    })
    .map_err(|_| "ECDH agreement failed".to_owned())?
    .ok_or_else(|| "HKDF expand failed".to_owned())?;
    let unbound = UnboundKey::new(&AES_256_GCM, &key_bytes).map_err(|_| "AES key init failed".to_owned())?;
    let key = LessSafeKey::new(unbound);
    let nonce = Nonce::assume_unique_for_key(nonce_arr);
    let pt = key
        .open_in_place(nonce, Aad::empty(), &mut raw[12..])
        .map_err(|_| "sealed data failed authentication".to_owned())?;
    Ok(pt.to_vec())
}

fn go_json<T: Serialize + ?Sized>(v: &T) -> Result<String, String> {
    let s = serde_json::to_string(v).map_err(|e| e.to_string())?;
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
    #![allow(clippy::unwrap_used, clippy::similar_names)]

    use super::*;

    fn seal_to(recipient_b64: &str, plain: &[u8], info: &str) -> Sealed {
        let rng = SystemRandom::new();
        let recipient = B64.decode(recipient_b64).unwrap();
        let eph = EphemeralPrivateKey::generate(&ECDH_P256, &rng).unwrap();
        let eph_pub = B64.encode(eph.compute_public_key().unwrap().as_ref());
        let mut nonce_bytes = [0u8; 12];
        rng.fill(&mut nonce_bytes).unwrap();
        let peer = UnparsedPublicKey::new(&ECDH_P256, &recipient);
        let key_bytes: [u8; 32] = agree_ephemeral(eph, &peer, |shared| {
            let prk = Salt::new(HKDF_SHA256, &[]).extract(shared);
            let info_slice = [info.as_bytes()];
            let okm = prk.expand(&info_slice, KeyLen32).unwrap();
            let mut out = [0u8; 32];
            okm.fill(&mut out).unwrap();
            out
        })
        .unwrap();
        let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &key_bytes).unwrap());
        let mut buf = plain.to_vec();
        key.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce_bytes), Aad::empty(), &mut buf)
            .unwrap();
        let mut data = nonce_bytes.to_vec();
        data.extend_from_slice(&buf);
        Sealed {
            e: eph_pub,
            data: B64.encode(data),
        }
    }

    #[test]
    fn sealed_round_trip_and_wrong_info_rejected() {
        let rng = SystemRandom::new();
        let eph = EphemeralPrivateKey::generate(&ECDH_P256, &rng).unwrap();
        let pub_b64 = B64.encode(eph.compute_public_key().unwrap().as_ref());
        let sealed = seal_to(&pub_b64, br#"{"DEMO_VAR":"hello-world"}"#, SEAL_INFO);
        let opened = open_sealed(eph, &sealed, SEAL_INFO).unwrap();
        assert_eq!(opened, br#"{"DEMO_VAR":"hello-world"}"#);

        // Wrong info must fail authentication.
        let eph2 = EphemeralPrivateKey::generate(&ECDH_P256, &rng).unwrap();
        let pub2_b64 = B64.encode(eph2.compute_public_key().unwrap().as_ref());
        let sealed2 = seal_to(&pub2_b64, b"plain", SEAL_INFO);
        assert!(open_sealed(eph2, &sealed2, "wrong/info").is_err());
    }

    #[test]
    fn cli_arg_validation() {
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        assert_eq!(parse_action(&s(&["--names"])), Some(Action::Names));
        assert_eq!(
            parse_action(&s(&["--keys", "A,B,A", "--exec", "env"])),
            Some(Action::Exec {
                keys: s(&["A", "B"]),
                cmd: s(&["env"]),
            })
        );
        assert_eq!(
            parse_action(&s(&["--keys", "TOKEN_1", "--write", "/tmp/x"])),
            Some(Action::Write {
                keys: s(&["TOKEN_1"]),
                path: "/tmp/x".to_owned(),
            })
        );
        assert_eq!(parse_action(&s(&[])), None);
        assert_eq!(parse_action(&s(&["--keys", "bad-name", "--exec", "env"])), None);
        assert_eq!(parse_action(&s(&["--keys", "", "--exec", "env"])), None);
        assert_eq!(parse_action(&s(&["--keys", "A", "--write", "-flag"])), None);
    }

    #[test]
    fn shell_quoting_handles_single_quotes() {
        assert_eq!(shell_quote("abc"), "'abc'");
        assert_eq!(shell_quote("a'b"), "'a'\"'\"'b'");
    }
}
