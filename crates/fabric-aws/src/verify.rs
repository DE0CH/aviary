//! Ephemeral pre-promote staging verification for a freshly baked minimal burst-host AMI.
//!
//! Before `fabric-aws sync` flips the production Launch Template `$Default` to a newly baked AMI, `verify::ami` boots
//! one real ephemeral EC2 instance from that candidate AMI with the production `diskGiB` volume, connects to `sandboxd`
//! over an ephemeral `WireGuard` + mTLS tunnel, and verifies:
//! 1. The minimal AMI boots cleanly to `sandboxd` (`GET /v1/host` answers 200).
//! 2. `diskTotalBytes >= 90% * cfg.disk_gib` and `diskFreeBytes >= 30 GiB` (above `hermit`'s 20 GiB placement floor).
//! 3. The baked `sandbox.image` digest is present in `host.images` and `runsc` is reported.
//! 4. A real gVisor sandbox boots (`POST /v1/sandboxes`) and tears down cleanly (`DELETE /v1/sandboxes/ami-verify`).
//!
//! Every AWS resource (ephemeral EC2 instance, UDP 51820 SG rule) and local `wg-verify` interface is cleaned up in
//! `Drop`, and `cmds::clear_leftovers` sweeps any orphans left by a hard-killed CI job.

use crate::aws::{Aws, call};
use crate::bake::{TempDir, as_root, b64, run};
use crate::cmds::{self, wait_for};
use crate::config::Config;
use crate::plan::{self, VERIFY_WG_RULE};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const GIB: u64 = 1024 * 1024 * 1024;
/// Minimum free space on `/var/lib/sbx` required before promoting an AMI (10 GiB headroom above `hermit`'s 20 GiB
/// `MIN_NVME_FREE_BYTES` placement floor).
pub const MIN_VERIFY_FREE_BYTES: u64 = 30 * GIB;
/// Minimum fraction of `cfg.disk_gib` that `diskTotalBytes` must report (catches unexpanded rootfs volumes).
pub const MIN_DISK_TOTAL_PCT: u64 = 90;

const WG_IFACE: &str = "wg-verify";
const CLIENT_WG_IP: &str = "10.250.0.1";
const HOST_WG_IP: &str = "10.250.0.2";
const WG_PORT: u16 = 51820;
const SANDBOX_NAME: &str = "ami-verify";
const SANDBOX_IP: &str = "10.251.0.2";

/// Verified facts extracted from `GET /v1/host` on the candidate AMI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSummary {
    pub disk_total_bytes: u64,
    pub disk_free_bytes: u64,
    pub runsc: String,
    pub image_count: usize,
}

/// Builds the production-format EC2 user-data JSON consumed by `sandboxd --init` (`crates/sandboxd/src/init.rs`).
#[must_use]
pub fn build_userdata(
    host_wg_priv: &str,
    client_wg_pub: &str,
    ca_pem: &str,
    host_cert_pem: &str,
    host_key_pem: &str,
) -> Value {
    json!({
        "wgPrivateKey": host_wg_priv,
        "tls": {
            "ca": ca_pem,
            "cert": host_cert_pem,
            "key": host_key_pem,
        },
        "juicefs": Value::Null,
        "host": {
            "name": "ami-verify",
            "wgAddress": HOST_WG_IP,
            "wgPort": WG_PORT,
            "hostCidr": "10.250.0.0/24",
            "controlCidr": format!("{CLIENT_WG_IP}/32"),
            "sandboxCidr": "10.251.0.0/24",
            "egressVip": CLIENT_WG_IP,
            "egressPorts": [[3128, 3128]],
            "reserveMemory": 1_610_612_736_u64,
            "imageSource": format!("http://{CLIENT_WG_IP}:7444"),
            "hub": {
                "publicKey": client_wg_pub,
                "endpoint": "127.0.0.1:51820",
                "allowedIps": ["10.250.0.0/24"],
            },
        },
    })
}

/// Builds the minimal `POST /v1/sandboxes` spec used to prove a real gVisor sandbox starts on the candidate AMI.
#[must_use]
pub fn sandbox_spec(want_digest: &str) -> Value {
    json!({
        "name": SANDBOX_NAME,
        "ip": SANDBOX_IP,
        "image": want_digest,
        "cpu": 1.0,
        "memory": 1_073_741_824_u64,
        "workspaceLocal": true,
    })
}

/// Validates the `GET /v1/host` payload returned by the candidate AMI against production disk, image, and runtime
/// invariants.
///
/// # Errors
/// Fails when disk total is below 90% of `cfg.disk_gib`, free space is below 30 GiB, `want_digest` is missing from
/// `images`, or `runsc` is absent.
pub fn check_host_report(host: &Value, cfg: &Config, want_digest: &str) -> Result<HostSummary> {
    let disk_total = host["diskTotalBytes"]
        .as_u64()
        .context("candidate AMI /v1/host missing diskTotalBytes")?;
    let disk_free = host["diskFreeBytes"]
        .as_u64()
        .context("candidate AMI /v1/host missing diskFreeBytes")?;
    let min_total = (u64::from(cfg.disk_gib) * MIN_DISK_TOTAL_PCT / 100) * GIB;
    if disk_total < min_total {
        bail!(
            "candidate AMI diskTotalBytes {} GiB is below {}% of configured diskGiB ({} GiB)",
            disk_total / GIB,
            MIN_DISK_TOTAL_PCT,
            cfg.disk_gib
        );
    }
    if disk_free < MIN_VERIFY_FREE_BYTES {
        bail!(
            "candidate AMI diskFreeBytes {} GiB is below {} GiB minimum (hermit refuses placement below 20 GiB)",
            disk_free / GIB,
            MIN_VERIFY_FREE_BYTES / GIB
        );
    }
    let images = host["images"]
        .as_array()
        .context("candidate AMI /v1/host missing images array")?;
    let has_digest = images.iter().any(|v| v.as_str() == Some(want_digest));
    if !has_digest {
        bail!(
            "candidate AMI /v1/host images ({} present) does not contain baked digest {want_digest}",
            images.len()
        );
    }
    let runsc = host["runsc"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("candidate AMI /v1/host missing runsc version")?
        .to_owned();
    Ok(HostSummary {
        disk_total_bytes: disk_total,
        disk_free_bytes: disk_free,
        runsc,
        image_count: images.len(),
    })
}

struct Verifier<'a> {
    aws: &'a dyn Aws,
    sg: String,
    cidr: String,
    instance: Option<String>,
    wg_up: bool,
}

impl Drop for Verifier<'_> {
    fn drop(&mut self) {
        if self.wg_up {
            let _ = as_root(&["ip", "link", "del", "dev", WG_IFACE])
                .stderr(Stdio::null())
                .status();
        }
        if let Some(id) = &self.instance {
            let _ = call(self.aws, ["ec2", "terminate-instances", "--instance-ids", id]);
        }
        let _ = cmds::revoke_verify_wg(self.aws, &self.sg, &self.cidr);
    }
}

fn wg_keypair() -> Result<(String, String)> {
    let priv_key = run(Command::new("wg").arg("genkey"), "wg genkey")?.trim().to_owned();
    let mut child = Command::new("wg")
        .arg("pubkey")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .context("starting wg pubkey")?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(priv_key.as_bytes())?;
    }
    let out = child.wait_with_output().context("waiting for wg pubkey")?;
    if !out.status.success() {
        bail!("wg pubkey failed ({})", out.status);
    }
    let pub_key = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    Ok((priv_key, pub_key))
}

#[allow(clippy::too_many_lines)]
fn generate_mtls(dir: &Path) -> Result<(String, String, String)> {
    let ca_key = dir.join("ca.key");
    let ca_crt = dir.join("ca.crt");
    let host_key = dir.join("host.key");
    let host_csr = dir.join("host.csr");
    let host_crt = dir.join("host.crt");
    let host_ext = dir.join("host.ext");
    let client_key = dir.join("client.key");
    let client_csr = dir.join("client.csr");
    let client_crt = dir.join("client.crt");
    let client_ext = dir.join("client.ext");

    run(
        Command::new("openssl").args([
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=ami-verify-ca",
            "-keyout",
            &ca_key.display().to_string(),
            "-out",
            &ca_crt.display().to_string(),
        ]),
        "openssl ca",
    )?;
    std::fs::write(
        &host_ext,
        format!("subjectAltName=IP:{HOST_WG_IP}\nextendedKeyUsage=serverAuth\n"),
    )?;
    run(
        Command::new("openssl").args([
            "req",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-subj",
            "/CN=ami-verify",
            "-keyout",
            &host_key.display().to_string(),
            "-out",
            &host_csr.display().to_string(),
        ]),
        "openssl host csr",
    )?;
    run(
        Command::new("openssl").args([
            "x509",
            "-req",
            "-in",
            &host_csr.display().to_string(),
            "-CA",
            &ca_crt.display().to_string(),
            "-CAkey",
            &ca_key.display().to_string(),
            "-CAcreateserial",
            "-days",
            "1",
            "-extfile",
            &host_ext.display().to_string(),
            "-out",
            &host_crt.display().to_string(),
        ]),
        "openssl host cert",
    )?;
    std::fs::write(&client_ext, "extendedKeyUsage=clientAuth\n")?;
    run(
        Command::new("openssl").args([
            "req",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-subj",
            "/CN=ami-verify-client",
            "-keyout",
            &client_key.display().to_string(),
            "-out",
            &client_csr.display().to_string(),
        ]),
        "openssl client csr",
    )?;
    run(
        Command::new("openssl").args([
            "x509",
            "-req",
            "-in",
            &client_csr.display().to_string(),
            "-CA",
            &ca_crt.display().to_string(),
            "-CAkey",
            &ca_key.display().to_string(),
            "-CAcreateserial",
            "-days",
            "1",
            "-extfile",
            &client_ext.display().to_string(),
            "-out",
            &client_crt.display().to_string(),
        ]),
        "openssl client cert",
    )?;

    Ok((
        std::fs::read_to_string(&ca_crt)?,
        std::fs::read_to_string(&host_crt)?,
        std::fs::read_to_string(&host_key)?,
    ))
}

fn mtls_curl(dir: &Path, method: &str, path: &str, body: Option<&str>) -> Result<String> {
    let url = format!("https://{HOST_WG_IP}:7443{path}");
    let mut cmd = Command::new("curl");
    cmd.args([
        "-fsS",
        "--max-time",
        "30",
        "--cacert",
        &dir.join("ca.crt").display().to_string(),
        "--cert",
        &dir.join("client.crt").display().to_string(),
        "--key",
        &dir.join("client.key").display().to_string(),
        "-X",
        method,
    ]);
    if let Some(b) = body {
        cmd.args(["-H", "Content-Type: application/json", "-d", b]);
    }
    cmd.arg(&url);
    run(&mut cmd, &format!("curl {method} {path}"))
}

/// Boots one ephemeral `t3.large` EC2 instance from `ami_id`, verifies disk capacity, baked image visibility, and a
/// real gVisor sandbox create+delete cycle, then terminates the instance and cleans up all temporary rules.
///
/// # Errors
/// Any AWS, `WireGuard`, boot, disk, image, or real sandbox start/delete check fails.
#[allow(clippy::too_many_lines)]
pub fn ami(aws: &dyn Aws, cfg: &Config, ami_id: &str, want_digest: &str, log: &mut dyn Write) -> Result<()> {
    let sg =
        cmds::sg_id(aws, cfg)?.with_context(|| format!("no security group {}; run `fabric-aws sg` first", cfg.name))?;
    cmds::clear_leftovers(aws, cfg, &sg, log)?;

    let tmp = TempDir::new("verify")?;
    let (client_wg_priv, client_wg_pub) = wg_keypair()?;
    let (host_wg_priv, host_wg_pub) = wg_keypair()?;
    let (ca_pem, host_cert_pem, host_key_pem) = generate_mtls(&tmp.0)?;
    let userdata = build_userdata(&host_wg_priv, &client_wg_pub, &ca_pem, &host_cert_pem, &host_key_pem);
    let userdata_b64 = b64(userdata.to_string().as_bytes());

    let myip = run(
        Command::new("curl").args(["-fsS", "https://checkip.amazonaws.com"]),
        "curl checkip",
    )?
    .trim()
    .to_owned();
    let cidr = format!("{myip}/32");

    let mut guard = Verifier {
        aws,
        sg: sg.clone(),
        cidr: cidr.clone(),
        instance: None,
        wg_up: false,
    };

    call(
        aws,
        [
            "ec2",
            "authorize-security-group-ingress",
            "--group-id",
            &sg,
            "--ip-permissions",
            &format!(
                "IpProtocol=udp,FromPort={WG_PORT},ToPort={WG_PORT},IpRanges=[{{CidrIp={cidr},Description={VERIFY_WG_RULE}}}]"
            ),
        ],
    )?;

    let bdm = json!([
        {
            "DeviceName": "/dev/sda1",
            "Ebs": {"VolumeSize": cfg.disk_gib, "VolumeType": "gp3", "DeleteOnTermination": true}
        }
    ])
    .to_string();

    let v = call(
        aws,
        [
            "ec2",
            "run-instances",
            "--image-id",
            ami_id,
            "--instance-type",
            "t3.large",
            "--subnet-id",
            &cfg.subnet,
            "--security-group-ids",
            &sg,
            "--associate-public-ip-address",
            "--metadata-options",
            "HttpTokens=required,HttpPutResponseHopLimit=1",
            "--block-device-mappings",
            &bdm,
            "--user-data",
            &userdata_b64,
            "--tag-specifications",
            &plan::tagspec(
                cfg,
                "instance",
                &[
                    ("app", &format!("{}-build", cfg.app)),
                    ("Name", &format!("{}-ami-verify", cfg.name)),
                ],
            )
            .to_string(),
        ],
    )?;
    let iid = v["Instances"][0]["InstanceId"]
        .as_str()
        .context("no instance id from verify run-instances")?
        .to_owned();
    guard.instance = Some(iid.clone());
    writeln!(
        log,
        "verify-ami: launched ephemeral host {iid} from {ami_id} ({} GiB gp3)",
        cfg.disk_gib
    )?;

    let sleep = |s: u64| std::thread::sleep(Duration::from_secs(s));
    let mut public_ip = String::new();
    wait_for("verify host running", 300, 5, &sleep, log, || {
        let desc = call(aws, ["ec2", "describe-instances", "--instance-ids", &iid])?;
        let inst = &desc["Reservations"][0]["Instances"][0];
        inst["PublicIpAddress"]
            .as_str()
            .unwrap_or_default()
            .clone_into(&mut public_ip);
        let state = inst["State"]["Name"].as_str().unwrap_or("?").to_owned();
        Ok((state == "running" && !public_ip.is_empty(), state))
    })?;

    // Set up local WireGuard interface dialing the candidate host's public IP:51820.
    let client_key_file = tmp.0.join("client.wg.key");
    std::fs::write(&client_key_file, &client_wg_priv)?;
    let _ = as_root(&["ip", "link", "del", "dev", WG_IFACE])
        .stderr(Stdio::null())
        .status();
    run(
        &mut as_root(&["ip", "link", "add", "dev", WG_IFACE, "type", "wireguard"]),
        "ip link add wg-verify",
    )?;
    guard.wg_up = true;
    run(
        &mut as_root(&[
            "wg",
            "set",
            WG_IFACE,
            "private-key",
            &client_key_file.display().to_string(),
            "peer",
            &host_wg_pub,
            "endpoint",
            &format!("{public_ip}:{WG_PORT}"),
            "allowed-ips",
            &format!("{HOST_WG_IP}/32"),
            "persistent-keepalive",
            "5",
        ]),
        "wg set wg-verify",
    )?;
    run(
        &mut as_root(&["ip", "addr", "add", &format!("{CLIENT_WG_IP}/24"), "dev", WG_IFACE]),
        "ip addr add wg-verify",
    )?;
    run(
        &mut as_root(&["ip", "link", "set", "up", "dev", WG_IFACE]),
        "ip link set up wg-verify",
    )?;

    // Wait for sandboxd on the booted minimal AMI to answer GET /v1/host.
    let deadline = Instant::now() + Duration::from_secs(180);
    let host: Value = loop {
        match mtls_curl(&tmp.0, "GET", "/v1/host", None) {
            Ok(body) => {
                break serde_json::from_str(&body).context("parsing /v1/host JSON")?;
            }
            Err(e) if Instant::now() < deadline => {
                let _ = e;
                sleep(3);
            }
            Err(e) => {
                bail!("candidate AMI {ami_id} ({iid}) did not answer /v1/host within 180 s: {e:#}");
            }
        }
    };

    let summary = check_host_report(&host, cfg, want_digest)?;
    writeln!(
        log,
        "verify-ami: /v1/host OK — disk={} GiB total ({} GiB free), images={}, runsc={}",
        summary.disk_total_bytes / GIB,
        summary.disk_free_bytes / GIB,
        summary.image_count,
        summary.runsc
    )?;

    // Boot a real gVisor sandbox from the baked image digest and tear it down cleanly.
    let spec_body = sandbox_spec(want_digest).to_string();
    mtls_curl(&tmp.0, "POST", "/v1/sandboxes", Some(&spec_body))
        .with_context(|| format!("candidate AMI {ami_id} failed to start a real gVisor sandbox"))?;
    writeln!(log, "verify-ami: real gVisor sandbox {SANDBOX_NAME} started OK")?;
    mtls_curl(&tmp.0, "DELETE", &format!("/v1/sandboxes/{SANDBOX_NAME}"), None)
        .with_context(|| format!("candidate AMI {ami_id} failed to delete verification sandbox"))?;
    writeln!(
        log,
        "verify-ami: {ami_id} PASSED all pre-promote checks (terminating ephemeral host {iid})"
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn sample_cfg(disk_gib: u32) -> Config {
        let raw = json!({
            "sandbox": { "image": "ghcr.io/de0ch/aviary/sandbox:abc123456789" },
            "fabric": {
                "sandboxd": "aviary-abc123456789",
                "runsc": "20260401.0",
                "aws": {
                    "region": "eu-central-1",
                    "subnet": "subnet-12345",
                    "launchTemplate": "hermit-host",
                    "diskGiB": disk_gib,
                    "tags": { "app": "hermit-host" }
                }
            }
        });
        Config::from_value(&raw).unwrap()
    }

    const DIGEST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    #[test]
    fn host_report_accepts_healthy_220gib_host() {
        let cfg = sample_cfg(220);
        let host = json!({
            "diskTotalBytes": 216 * GIB,
            "diskFreeBytes": 202 * GIB,
            "images": [DIGEST],
            "runsc": "release-20260401.0",
        });
        let s = check_host_report(&host, &cfg, DIGEST).unwrap();
        assert_eq!(s.disk_total_bytes, 216 * GIB);
        assert_eq!(s.disk_free_bytes, 202 * GIB);
        assert_eq!(s.image_count, 1);
    }

    #[test]
    fn host_report_rejects_unexpanded_31gib_rootfs_from_dec16_outage() {
        let cfg = sample_cfg(220);
        let host = json!({
            "diskTotalBytes": 31 * GIB,
            "diskFreeBytes": 17 * GIB,
            "images": [DIGEST],
            "runsc": "release-20260401.0",
        });
        let err = check_host_report(&host, &cfg, DIGEST).unwrap_err().to_string();
        assert!(err.contains("diskTotalBytes"), "{err}");
    }

    #[test]
    fn host_report_rejects_low_free_space_below_30gib() {
        let cfg = sample_cfg(40);
        let host = json!({
            "diskTotalBytes": 39 * GIB,
            "diskFreeBytes": 17 * GIB,
            "images": [DIGEST],
            "runsc": "release-20260401.0",
        });
        let err = check_host_report(&host, &cfg, DIGEST).unwrap_err().to_string();
        assert!(err.contains("diskFreeBytes"), "{err}");
    }

    #[test]
    fn host_report_rejects_missing_baked_image_digest() {
        let cfg = sample_cfg(220);
        let host = json!({
            "diskTotalBytes": 216 * GIB,
            "diskFreeBytes": 202 * GIB,
            "images": ["bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"],
            "runsc": "release-20260401.0",
        });
        let err = check_host_report(&host, &cfg, DIGEST).unwrap_err().to_string();
        assert!(err.contains("does not contain baked digest"), "{err}");
    }

    #[test]
    fn userdata_and_sandbox_spec_have_required_fields() {
        let ud = build_userdata("priv", "pub", "ca", "cert", "key");
        assert_eq!(ud["wgPrivateKey"], "priv");
        assert_eq!(ud["host"]["wgAddress"], HOST_WG_IP);
        assert!(ud["host"]["imageSource"].as_str().unwrap().starts_with("http"));
        assert!(ud["juicefs"].is_null());

        let sp = sandbox_spec(DIGEST);
        assert_eq!(sp["name"], SANDBOX_NAME);
        assert_eq!(sp["image"], DIGEST);
        assert_eq!(sp["workspaceLocal"], true);
    }
}
