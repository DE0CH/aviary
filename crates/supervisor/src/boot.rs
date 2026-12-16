//! What the supervisor takes from its boot environment, and the environment it gives the processes it starts.
//!
//! - The sandbox token travels only as the proxy credential in `HTTP_PROXY`'s userinfo (DESIGN 12 D1, platform
//!   R32, hermit 5.1): there is no `HERMIT_SANDBOX_TOKEN`. Every call to a fixed name (`magpie`, `hermit`, `model`)
//!   is an absolute-form request through that proxy with `Proxy-Authorization: Basic sbx:<token>` (the only
//!   addressing mode).
//! - Every process the supervisor starts gets exactly the image's `PATH`, `LANG` and `LC_ALL`, its `HOME`, then the
//!   descriptor's `env` unchanged, then the caller's fixed table, which wins on a clash (supervisor 6.2). Nothing of
//!   the boot environment itself is passed on.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use aviary_core::env;
use aviary_core::version::Build;
use serde::Deserialize;

use crate::limits::{CONNECT_TIMEOUT, POOL_PER_NAME};

/// The variable carrying the proxy and the credential.
pub const PROXY_VAR: &str = "HTTP_PROXY";
/// Set to `"1"` during AMI template checkpoint baking so supervisor pauses after runtime init
/// and awaits per-conversation rebinding from [`TEMPLATE_BIND_PATH`] after `runsc restore`.
pub const TEMPLATE_ENV: &str = "SBX_TEMPLATE";
/// Sentinel written by supervisor in template mode once runtime/TLS init is complete and ready to checkpoint.
pub const TEMPLATE_READY_PATH: &str = "/tmp/.sbx-template-ready";
/// Per-sandbox bind payload written by `sandboxd` onto the restored sandbox's `/tmp` before `runsc restore`.
pub const TEMPLATE_BIND_PATH: &str = "/tmp/.sbx-bind.json";
/// `HOME` of the agent's processes (uid 1000).
pub const AGENT_HOME: &str = "/home/sandbox";
/// `HOME` of root's processes (dockerd).
pub const ROOT_HOME: &str = "/root";

/// Optional spawn-identity environment variables forwarded verbatim to child processes
/// (used by external vault/secret clients such as `vault-secret`, never interpreted by supervisor).
pub const ENV_SPAWN_CERT: &str = "AVIARY_SPAWN_CERT";
pub const ENV_SPAWN_KEY: &str = "AVIARY_SPAWN_KEY";
pub const ENV_SECRETS_URL: &str = "AVIARY_SECRETS_URL";

/// The boot environment's parts the supervisor uses.
#[derive(Clone, Default)]
pub struct BootEnv {
    /// `http://sbx:<token>@<proxy address>`.
    pub proxy: String,
    pub path: String,
    pub lang: Option<String>,
    pub lc_all: Option<String>,
    /// Optional Aviary spawn certificate (`AVIARY_SPAWN_CERT`) forwarded verbatim to child processes.
    pub spawn_cert: Option<String>,
    /// Optional sandbox ephemeral P-256 private key (`AVIARY_SPAWN_KEY`) forwarded verbatim to child processes.
    pub spawn_key: Option<String>,
    /// Optional vault base URL override (`AVIARY_SECRETS_URL`) forwarded verbatim to child processes.
    pub secrets_url: Option<String>,
}

impl std::fmt::Debug for BootEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BootEnv")
            .field("proxy", &aviary_core::log::redact(&self.proxy))
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

/// The proxy URL has no sandbox token in its userinfo.
#[derive(Debug, thiserror::Error)]
#[error("{PROXY_VAR} carries no sandbox credential")]
pub struct NoCredential;

impl BootEnv {
    /// Reads the boot environment; a missing `HTTP_PROXY` or `PATH` aborts start (`aviary_core::env`).
    #[must_use]
    pub fn from_process() -> Self {
        Self {
            proxy: env::required(PROXY_VAR),
            path: env::required("PATH"),
            // image facts: an image may set neither
            lang: env::try_required("LANG").ok(),
            lc_all: env::try_required("LC_ALL").ok(),
            spawn_cert: env::try_required(ENV_SPAWN_CERT).ok(),
            spawn_key: env::try_required(ENV_SPAWN_KEY).ok(),
            secrets_url: env::try_required(ENV_SECRETS_URL).ok(),
        }
    }

    /// Whether this sandbox was started in AMI template-bake mode (`SBX_TEMPLATE=1`).
    #[must_use]
    pub fn is_template_mode() -> bool {
        env::try_required(TEMPLATE_ENV).is_ok_and(|v| v == "1")
    }

    /// Signals template readiness at `ready_path`, waits until `sandboxd` writes `bind_path` for a
    /// restored conversation, applies the rebound credentials to `self`, removes both sentinel files,
    /// and returns the sandbox's newly assigned IPv4 address (if present).
    ///
    /// # Errors
    /// Writing `ready_path` or parsing `bind_path` failed.
    pub async fn await_template_bind_at(
        &mut self,
        ready_path: &Path,
        bind_path: &Path,
    ) -> Result<Option<String>, String> {
        std::fs::write(ready_path, b"ready\n").map_err(|e| format!("write {}: {e}", ready_path.display()))?;
        let raw = loop {
            match std::fs::read_to_string(bind_path) {
                Ok(s) if !s.trim().is_empty() => break s,
                Ok(_) | Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        };
        let _ = std::fs::remove_file(bind_path);
        let _ = std::fs::remove_file(ready_path);
        let bind: TemplateBind =
            serde_json::from_str(&raw).map_err(|e| format!("parse {}: {e}", bind_path.display()))?;
        if let Some(proxy) = bind.env.get(PROXY_VAR).or_else(|| bind.env.get("http_proxy")) {
            self.proxy.clone_from(proxy);
        }
        self.spawn_cert = bind.env.get(ENV_SPAWN_CERT).cloned();
        self.spawn_key = bind.env.get(ENV_SPAWN_KEY).cloned();
        self.secrets_url = bind.env.get(ENV_SECRETS_URL).cloned();
        Ok(bind.ip.filter(|s| !s.is_empty()))
    }

    /// The sandbox token from the proxy URL's password.
    ///
    /// # Errors
    /// When the URL has no `user:password@`.
    pub fn token(&self) -> Result<String, NoCredential> {
        proxy_token(&self.proxy).ok_or(NoCredential)
    }

    /// The environment of a process the supervisor starts (6.2): the image's basics and `home`, the descriptor's
    /// `env`, then `fixed`, which wins on a clash (logged once per name).
    #[must_use]
    pub fn child_env(
        &self,
        home: &str,
        descriptor: &BTreeMap<String, String>,
        fixed: &[(&str, String)],
    ) -> Vec<String> {
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        m.insert("PATH".into(), self.path.clone());
        if let Some(v) = &self.lang {
            m.insert("LANG".into(), v.clone());
        }
        if let Some(v) = &self.lc_all {
            m.insert("LC_ALL".into(), v.clone());
        }
        if let Some(v) = &self.spawn_cert {
            m.insert(ENV_SPAWN_CERT.into(), v.clone());
        }
        if let Some(v) = &self.spawn_key {
            m.insert(ENV_SPAWN_KEY.into(), v.clone());
        }
        if let Some(v) = &self.secrets_url {
            m.insert(ENV_SECRETS_URL.into(), v.clone());
        }
        m.insert("HOME".into(), home.to_owned());
        for (k, v) in descriptor {
            if valid_name(k) && !v.contains('\0') {
                m.insert(k.clone(), v.clone());
            }
        }
        for (k, v) in fixed {
            if let Some(old) = m.insert((*k).to_owned(), v.clone())
                && old != *v
                && descriptor.contains_key(*k)
            {
                tracing::info!(name = %k, "descriptor env overridden by the fixed table");
            }
        }
        m.into_iter().map(|(k, v)| format!("{k}={v}")).collect()
    }

    /// The client for the fixed names: every request through the boot proxy (its URL's userinfo becomes the
    /// `Proxy-Authorization`), HTTP/1.1 keep-alive with at most 8 idle connections per name, 10 s to connect,
    /// `User-Agent: supervisor/<sha12>`, and no other proxy from the environment.
    ///
    /// # Errors
    /// When the proxy URL does not parse.
    pub fn fixed_names_client(&self, build: &Build) -> Result<reqwest::Client, reqwest::Error> {
        let proxy = reqwest::Proxy::all(&self.proxy)?;
        aviary_core::http::client_builder(build, None)
            .no_proxy()
            .proxy(proxy)
            .http1_only()
            .pool_max_idle_per_host(POOL_PER_NAME)
            .pool_idle_timeout(Duration::from_secs(50))
            .connect_timeout(CONNECT_TIMEOUT)
            .build()
    }
}

#[derive(Deserialize)]
struct TemplateBind {
    #[serde(default)]
    ip: Option<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

/// Reconfigures `eth0` inside gVisor's restored netstack to `ip/32` with the standard fabric default route.
///
/// # Errors
/// `ip` is not a valid IPv4 address or `ip(8)` failed.
pub fn rebind_eth0(ip: &str) -> Result<(), String> {
    let addr: std::net::Ipv4Addr = ip.parse().map_err(|e| format!("invalid bind ip {ip:?}: {e}"))?;
    let cidr = format!("{addr}/32");
    for args in [
        vec!["addr", "flush", "dev", "eth0"],
        vec!["addr", "add", &cidr, "dev", "eth0"],
        vec!["route", "replace", "169.254.1.1", "dev", "eth0", "scope", "link"],
        vec!["route", "replace", "default", "via", "169.254.1.1", "dev", "eth0"],
    ] {
        let out = std::process::Command::new("ip")
            .args(&args)
            .output()
            .map_err(|e| format!("ip {}: {e}", args.join(" ")))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!("ip {} failed: {}", args.join(" "), err.trim()));
        }
    }
    Ok(())
}

/// An environment variable name: `[A-Za-z_][A-Za-z0-9_]*`.
#[must_use]
pub fn valid_name(k: &str) -> bool {
    let b = k.as_bytes();
    !b.is_empty()
        && (b[0].is_ascii_alphabetic() || b[0] == b'_')
        && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

/// The password of `http://user:password@host:port` (percent-decoded), `None` without one.
#[must_use]
pub fn proxy_token(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let (userinfo, _) = authority.rsplit_once('@')?;
    let (_, password) = userinfo.split_once(':')?;
    let token = percent_decode(password)?;
    (!token.is_empty()).then_some(token)
}

fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boot() -> BootEnv {
        BootEnv {
            proxy: "http://sbx:hst1.1.payload.sig@192.0.2.1:3128".into(),
            path: "/usr/local/bin:/usr/bin:/bin".into(),
            lang: Some("C.UTF-8".into()),
            lc_all: None,
            ..BootEnv::default()
        }
    }

    #[test]
    fn the_token_comes_from_the_proxy_userinfo() {
        assert_eq!(boot().token().unwrap(), "hst1.1.payload.sig");
        assert_eq!(proxy_token("http://sbx:a%2Eb@h:1/").as_deref(), Some("a.b"));
        assert_eq!(proxy_token("http://192.0.2.1:3128"), None);
        assert_eq!(proxy_token("http://sbx@192.0.2.1:3128"), None);
        assert_eq!(proxy_token("http://sbx:@h:1"), None);
        assert_eq!(proxy_token("not a url"), None);
        let d = format!("{:?}", boot());
        assert!(!d.contains("payload.sig"), "{d}");
    }

    #[test]
    fn child_env_is_basics_then_descriptor_then_fixed() {
        let mut desc = BTreeMap::new();
        desc.insert("HTTP_PROXY".into(), "http://sbx:t@p:3128".into());
        desc.insert("NO_PROXY".into(), "everything".into());
        desc.insert("PATH".into(), "/evil".into());
        desc.insert("bad name".into(), "x".into());
        let env = boot().child_env(
            AGENT_HOME,
            &desc,
            &[
                ("NO_PROXY", "localhost,127.0.0.1,::1".into()),
                ("ANTHROPIC_BASE_URL", "http://model".into()),
            ],
        );
        assert!(env.contains(&"HOME=/home/sandbox".to_owned()));
        assert!(env.contains(&"LANG=C.UTF-8".to_owned()));
        assert!(!env.iter().any(|e| e.starts_with("LC_ALL=")));
        assert!(env.contains(&"HTTP_PROXY=http://sbx:t@p:3128".to_owned()));
        assert!(env.contains(&"NO_PROXY=localhost,127.0.0.1,::1".to_owned()));
        assert!(env.contains(&"ANTHROPIC_BASE_URL=http://model".to_owned()));
        // the descriptor's env is applied unchanged, even over the image's PATH
        assert!(env.contains(&"PATH=/evil".to_owned()));
        assert!(!env.iter().any(|e| e.starts_with("bad name")));
    }

    #[test]
    fn the_client_builds_with_the_proxy() {
        let build = Build::new("supervisor");
        assert!(boot().fixed_names_client(&build).is_ok());
    }

    #[tokio::test]
    async fn template_bind_updates_boot_env_and_removes_sentinels() {
        let dir = std::env::temp_dir().join(format!("sbx-tpl-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ready = dir.join(".sbx-template-ready");
        let bind = dir.join(".sbx-bind.json");
        let bind_writer = bind.clone();
        let ready_reader = ready.clone();
        let writer = tokio::spawn(async move {
            while !ready_reader.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            std::fs::write(
                &bind_writer,
                r#"{"ip":"10.203.1.42","env":{"HTTP_PROXY":"http://sbx:real-tok@10.202.1.1:3128","AVIARY_SPAWN_CERT":"cert-json","AVIARY_SPAWN_KEY":"key-b64"}}"#,
            )
            .unwrap();
        });
        let mut b = boot();
        let ip = b.await_template_bind_at(&ready, &bind).await.unwrap();
        writer.await.unwrap();
        assert_eq!(ip.as_deref(), Some("10.203.1.42"));
        assert_eq!(b.token().unwrap(), "real-tok");
        assert_eq!(b.spawn_cert.as_deref(), Some("cert-json"));
        assert_eq!(b.spawn_key.as_deref(), Some("key-b64"));
        assert!(!ready.exists());
        assert!(!bind.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
