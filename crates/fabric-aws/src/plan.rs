//! The pure parts: what to ask AWS for, from the config and what AWS answered. No I/O here.

use crate::config::{Config, release_pin};
use anyhow::{Result, bail};
use serde_json::{Value, json};

/// The IAM user hermit's scaler runs as (`iam`, `iam-key`).
pub const SCALER_USER: &str = "hermit-scaler";
/// The IAM user the AMI workflow runs as (`ci-iam`, `ci-iam-key`).
pub const CI_USER: &str = "hermit-ami-ci";
/// The builder's SSH rule's description: how a later bake finds a rule an earlier one left.
pub const SSH_RULE: &str = "ami build";
/// The pre-promote verifier's `WireGuard` rule's description: how `clear_leftovers` finds a rule an earlier run left.
pub const VERIFY_WG_RULE: &str = "ami verify";

/// The config's tags plus `extra` (which win over a tag of the same key), sorted by key, as an EC2 `TagSpecification`
/// for one resource type.
#[must_use]
pub fn tagspec(cfg: &Config, resource: &str, extra: &[(&str, &str)]) -> Value {
    let mut tags: Vec<(String, String)> = cfg.tags.clone();
    for (k, v) in extra {
        tags.retain(|(tk, _)| tk != k);
        tags.push(((*k).to_owned(), (*v).to_owned()));
    }
    tags.sort_by(|a, b| a.0.cmp(&b.0));
    json!({"ResourceType": resource, "Tags": tags.iter().map(|(k, v)| json!({"Key": k, "Value": v})).collect::<Vec<_>>()})
}

/// The config's tags as an S3 or IAM `TagSet` list.
#[must_use]
pub fn tag_set(cfg: &Config) -> Value {
    Value::Array(cfg.tags.iter().map(|(k, v)| json!({"Key": k, "Value": v})).collect())
}

/// The AMI builder's target volume size (GiB): matches `cfg.disk_gib` (e.g. 220 GiB) so the baked GPT partition
/// and ext4 rootfs are already full-sized at boot without relying on runtime online resize. EBS snapshots are sparse
/// (only written blocks are stored/copied), so baking at full `cfg.disk_gib` adds negligible snapshot cost or time.
#[must_use]
pub fn builder_disk_gib(cfg: &Config) -> u32 {
    cfg.disk_gib
}

/// The S3 URL of an image published to `fabric.aws.imageBucket`, reachable by the AMI builder through the subnet's S3
/// gateway endpoint without credentials.
#[must_use]
pub fn image_bucket_url(cfg: &Config, digest: &str) -> Option<String> {
    cfg.image_bucket
        .as_deref()
        .map(|b| format!("https://{b}.s3.{}.amazonaws.com/images/{digest}.tar.zst", cfg.region))
}

/// The S3 URL of a cached minimal host kernel published to `fabric.aws.imageBucket`, reachable by the AMI builder
/// through the subnet's S3 gateway endpoint without credentials.
#[must_use]
pub fn kernel_bucket_url(cfg: &Config, kernel_hash: &str) -> Option<String> {
    cfg.image_bucket.as_deref().map(|b| {
        format!(
            "https://{b}.s3.{}.amazonaws.com/kernels/vmlinuz-{kernel_hash}",
            cfg.region
        )
    })
}

/// Deterministic 12-hex SHA-256 prefix over the minimal kernel config so compiled `vmlinuz` artifacts are cached in S3
/// across AMI bakes and rebuilt automatically whenever `kernel.config` changes.
///
/// # Errors
/// Reading `kernel.config` failed.
pub fn kernel_recipe_hash(host_dir: &std::path::Path) -> Result<String> {
    let mut bytes = b"kernel-v1-6.12.22\n".to_vec();
    bytes.extend_from_slice(&std::fs::read(host_dir.join("kernel.config"))?);
    Ok(sha256_hex12(&bytes))
}

/// Deterministic tag (`minimal-<sha12>`) over the minimal non-Ubuntu host recipe (`build-minimal-root.sh`,
/// `kernel.config`, `udhcpc.script`) stored in the AMI's `host` tag so any recipe change triggers an automatic rebake.
///
/// # Errors
/// Reading any host recipe file failed.
pub fn host_recipe_hash(host_dir: &std::path::Path) -> Result<String> {
    let mut bytes = b"host-minimal-v1\n".to_vec();
    for name in ["build-minimal-root.sh", "kernel.config", "udhcpc.script"] {
        bytes.extend_from_slice(name.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(&std::fs::read(host_dir.join(name))?);
        bytes.push(0);
    }
    Ok(format!("minimal-{}", sha256_hex12(&bytes)))
}

/// Compact pure-Rust FIPS 180-4 SHA-256 returning the first 12 lowercase hex chars (zero extra dependencies).
#[allow(clippy::many_single_char_names, clippy::too_many_lines)]
fn sha256_hex12(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (dst, add) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *dst = dst.wrapping_add(add);
        }
    }
    format!("{:08x}{:04x}", h[0], h[1] >> 16)
}

/// The launch template's data: the config's instance type, that AMI, the group, a public IPv4 and an IPv6 address in
/// the config's subnet (one AZ: host-to-host traffic is free), `IMDSv2` with hop limit 1, no instance profile, no key
/// pair, gp3 of `fabric.aws.diskGiB` deleted with the instance, terminate on shutdown.
#[must_use]
pub fn template_data(cfg: &Config, ami: &str, sg: &str) -> Value {
    json!({
        "ImageId": ami, "InstanceType": cfg.instance_type,
        "NetworkInterfaces": [{"DeviceIndex": 0, "SubnetId": cfg.subnet, "Groups": [sg], "AssociatePublicIpAddress": true,
                               "Ipv6AddressCount": 1, "DeleteOnTermination": true}],
        "MetadataOptions": {"HttpTokens": "required", "HttpPutResponseHopLimit": 1, "HttpEndpoint": "enabled",
                            "InstanceMetadataTags": "disabled"},
        "BlockDeviceMappings": [{"DeviceName": "/dev/sda1",
                                 "Ebs": {"VolumeSize": cfg.disk_gib, "VolumeType": "gp3", "DeleteOnTermination": true}}],
        "InstanceInitiatedShutdownBehavior": "terminate",
        "TagSpecifications": [tagspec(cfg, "network-interface", &[])]
    })
}

/// A policy's placeholders, in the order they are matched.
const PLACEHOLDERS: [&str; 6] = ["ACCOUNT", "LT_ID", "REGION", "TAG_APP", "TEMPLATE", "INSTANCE_TYPE"];

fn plain_name(v: &str) -> bool {
    let b = v.as_bytes();
    b.first().is_some_and(u8::is_ascii_alphanumeric)
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

fn fill_str(s: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    'outer: while !rest.is_empty() {
        for p in PLACEHOLDERS {
            if let Some(after) = rest.strip_prefix(p) {
                let v = values.iter().find(|(k, _)| *k == p).map_or(p, |(_, v)| v);
                out.push_str(v);
                rest = after;
                continue 'outer;
            }
        }
        let mut chars = rest.chars();
        if let Some(c) = chars.next() {
            out.push(c);
        }
        rest = chars.as_str();
    }
    out
}

fn walk(v: &Value, values: &[(&str, &str)]) -> Value {
    match v {
        Value::String(s) => Value::String(fill_str(s, values)),
        Value::Array(a) => Value::Array(a.iter().map(|x| walk(x, values)).collect()),
        Value::Object(m) => Value::Object(m.iter().map(|(k, x)| (k.clone(), walk(x, values))).collect()),
        other => other.clone(),
    }
}

/// A policy template with its placeholders filled in, in one pass (a value is never read as another placeholder).
/// Every value must be a plain name (`[A-Za-z0-9][A-Za-z0-9._-]*`), so nothing in the config can change the policy's
/// shape or widen an ARN.
///
/// # Errors
/// The template is not JSON, or a value is not a plain name.
pub fn fill_policy(template: &str, values: &[(&str, &str)]) -> Result<Value> {
    let bad: Vec<&str> = values.iter().filter(|(_, v)| !plain_name(v)).map(|(k, _)| *k).collect();
    if !bad.is_empty() {
        bail!("not a plain name in the config: {}", bad.join(", "));
    }
    let t: Value = serde_json::from_str(template)?;
    Ok(walk(&t, values))
}

/// The policy values of a deployment, for [`fill_policy`].
#[must_use]
pub fn policy_values<'a>(cfg: &'a Config, account: &'a str, lt_id: &'a str) -> [(&'static str, &'a str); 6] {
    [
        ("ACCOUNT", account),
        ("LT_ID", lt_id),
        ("REGION", &cfg.region),
        ("TAG_APP", &cfg.app),
        ("TEMPLATE", &cfg.name),
        ("INSTANCE_TYPE", &cfg.instance_type),
    ]
}

/// Fills `scaler-policy.json` for `cfg`, expanding `ec2:InstanceType` to all configured `fabric.aws.instanceTypes`
/// when multiple Spot/on-demand families are configured.
///
/// # Errors
/// The template is invalid JSON, a config value is not a plain name, or the resulting inline policy exceeds
/// AWS IAM's 2048-character inline user policy limit.
pub fn fill_scaler_policy(template: &str, cfg: &Config, account: &str, lt_id: &str) -> Result<Value> {
    for t in &cfg.instance_types {
        if !plain_name(t) {
            bail!("not a plain name in the config: INSTANCE_TYPES ({t})");
        }
    }
    let mut v = fill_policy(template, &policy_values(cfg, account, lt_id))?;
    if cfg.instance_types.len() > 1
        && let Some(stmts) = v.get_mut("Statement").and_then(Value::as_array_mut)
    {
        for st in stmts {
            if let Some(eq) = st
                .get_mut("Condition")
                .and_then(|c| c.get_mut("StringEquals"))
                .and_then(Value::as_object_mut)
                && eq.contains_key("ec2:InstanceType")
            {
                eq.insert(
                    "ec2:InstanceType".to_owned(),
                    Value::Array(cfg.instance_types.iter().cloned().map(Value::String).collect()),
                );
            }
        }
    }
    let len = serde_json::to_string(&v)?.len();
    if len > 2048 {
        bail!("scaler inline policy is {len} bytes (> AWS IAM 2048-byte inline user policy limit)");
    }
    Ok(v)
}

/// Fills `ami-ci-policy.json` for `cfg`, appending S3 permissions for `fabric.aws.imageBucket` (`images/*` and
/// `kernels/*`) when configured so minimal-AMI kernel caching works out of the box on new orgs.
///
/// # Errors
/// The template is invalid JSON or a config value is not a plain name.
pub fn fill_ci_policy(template: &str, cfg: &Config, account: &str, lt_id: &str) -> Result<Value> {
    let mut v = fill_policy(template, &policy_values(cfg, account, lt_id))?;
    if let Some(bucket) = cfg.image_bucket.as_deref() {
        if !plain_name(bucket) {
            bail!("not a plain name in the config: IMAGE_BUCKET ({bucket})");
        }
        if let Some(stmts) = v.get_mut("Statement").and_then(Value::as_array_mut) {
            stmts.push(json!({
                "Effect": "Allow",
                "Action": ["s3:GetObject", "s3:PutObject"],
                "Resource": [
                    format!("arn:aws:s3:::{bucket}/images/*"),
                    format!("arn:aws:s3:::{bucket}/kernels/*")
                ]
            }));
            stmts.push(json!({
                "Effect": "Allow",
                "Action": "s3:ListBucket",
                "Resource": format!("arn:aws:s3:::{bucket}")
            }));
        }
    }
    Ok(v)
}

/// The image bucket's policy: anyone may read `images/*` through the hosts' S3 endpoint only (the hosts have no
/// instance profile; sandboxd fetches with plain curl), the scaler user may read (hermit asks whether an image is
/// there), the AMI workflow's user may write.
#[must_use]
pub fn bucket_policy(bucket: &str, endpoint: &str, account: &str) -> Value {
    let b = format!("arn:aws:s3:::{bucket}");
    let images = format!("arn:aws:s3:::{bucket}/images/*");
    let kernels = format!("arn:aws:s3:::{bucket}/kernels/*");
    json!({"Version": "2012-10-17", "Statement": [
        {"Sid": "HostsReadThroughTheEndpoint", "Effect": "Allow", "Principal": "*", "Action": "s3:GetObject",
         "Resource": [images, kernels], "Condition": {"StringEquals": {"aws:SourceVpce": endpoint}}},
        {"Sid": "TheScalerAsksWhetherAnImageIsThere", "Effect": "Allow",
         "Principal": {"AWS": format!("arn:aws:iam::{account}:user/{SCALER_USER}")},
         "Action": ["s3:GetObject", "s3:ListBucket"], "Resource": [b, images]},
        {"Sid": "TheAmiWorkflowPublishes", "Effect": "Allow",
         "Principal": {"AWS": format!("arn:aws:iam::{account}:user/{CI_USER}")},
         "Action": ["s3:PutObject", "s3:GetObject", "s3:ListBucket", "s3:AbortMultipartUpload",
                    "s3:ListBucketMultipartUploads", "s3:ListMultipartUploadParts"],
         "Resource": [b, images, kernels]}]})
}

/// What an AMI holds, from its tags.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Held {
    pub image: Option<String>,
    pub sandboxd: Option<String>,
    pub runsc: Option<String>,
    pub host: Option<String>,
}

/// `check`'s verdict on the template's AMI against the pins.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The AMI holds the three pins and the template's disk is the config's.
    Ok(String),
    /// The AMI must be baked again (or never can match: the reason says).
    Stale(String),
    /// The AMI is right; only the template's disk differs: a new template version, no bake.
    DiskOnly(String),
}

impl Verdict {
    /// `check`'s exit status: 0, 1 (bake), 4 (template only).
    #[must_use]
    pub fn code(&self) -> u8 {
        match self {
            Verdict::Ok(_) => 0,
            Verdict::Stale(_) => 1,
            Verdict::DiskOnly(_) => 4,
        }
    }
}

/// Whether the template's AMI holds exactly the pins (the image's digest `want`) and the disk is the config's.
#[must_use]
pub fn verdict(cfg: &Config, want: &str, ami: &str, held: &Held, disk: Option<u32>) -> Verdict {
    verdict_with_host(cfg, want, None, ami, held, disk)
}

/// Whether the template's AMI holds the three pins plus an optional host recipe pin (`host=<minimal-sha12>`).
#[must_use]
pub fn verdict_with_host(
    cfg: &Config,
    want: &str,
    want_host: Option<&str>,
    ami: &str,
    held: &Held,
    disk: Option<u32>,
) -> Verdict {
    if !release_pin(&cfg.pin_sandboxd) {
        return Verdict::Stale(format!(
            "fabric.sandboxd '{}' is not an aviary-<sha12> release, so no AMI can hold it",
            cfg.pin_sandboxd
        ));
    }
    let q = |o: &Option<String>| o.clone().unwrap_or_else(|| "?".to_owned());
    if held.sandboxd.as_deref() == Some("local") {
        return Verdict::Stale(format!(
            "{ami} holds a local sandboxd build (sandboxd=local), which never matches the pin {}",
            cfg.pin_sandboxd
        ));
    }
    let host_ok = want_host.is_none_or(|h| held.host.as_deref() == Some(h));
    let same = !want.is_empty()
        && held.image.as_deref() == Some(want)
        && held.sandboxd.as_deref() == Some(cfg.pin_sandboxd.as_str())
        && held.runsc.as_deref() == Some(cfg.pin_runsc.as_str())
        && host_ok;
    if !same {
        return Verdict::Stale(format!(
            "{ami} holds image {} sandboxd {} runsc {} host {}; the pins are {want} {} {} {}",
            q(&held.image),
            q(&held.sandboxd),
            q(&held.runsc),
            q(&held.host),
            cfg.pin_sandboxd,
            cfg.pin_runsc,
            want_host.unwrap_or("*")
        ));
    }
    if disk != Some(cfg.disk_gib) {
        return Verdict::DiskOnly(format!(
            "the template's disk is {} GiB; fabric.aws.diskGiB is {} ({ami} holds the pins)",
            disk.map_or_else(|| "?".to_owned(), |d| d.to_string()),
            cfg.disk_gib
        ));
    }
    Verdict::Ok(format!(
        "{ami} holds image {want}, sandboxd {}, runsc {}; disk {} GiB",
        cfg.pin_sandboxd, cfg.pin_runsc, cfg.disk_gib
    ))
}

/// An image reference's manifest digest (64 hex) when it is pinned by digest; `None` when the registry must be asked.
#[must_use]
pub fn pinned_digest(image: &str) -> Option<&str> {
    image.split_once("@sha256:").map(|(_, d)| d)
}

/// The repository of an image reference, without its tag or digest (`ghcr.io/a/b:t@sha256:…` → `ghcr.io/a/b`).
#[must_use]
pub fn repository(image: &str) -> &str {
    let no_digest = image.split_once('@').map_or(image, |(r, _)| r);
    // a tag's colon comes after the last slash (a registry's port comes before it)
    match (no_digest.rfind(':'), no_digest.rfind('/')) {
        (Some(c), Some(s)) if c > s => &no_digest[..c],
        (Some(c), None) => &no_digest[..c],
        _ => no_digest,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_are_filled_once() {
        let v = fill_policy(
            r#"{"a": "x:REGION:ACCOUNT", "b": ["TAG_APP-build"]}"#,
            &[("REGION", "eu-1"), ("ACCOUNT", "12"), ("TAG_APP", "REGION")],
        )
        .unwrap();
        assert_eq!(v, json!({"a": "x:eu-1:12", "b": ["REGION-build"]}));
    }

    #[test]
    fn a_value_that_is_not_a_plain_name_is_refused() {
        assert!(fill_policy("{}", &[("TEMPLATE", "a/*")]).is_err());
        assert!(fill_policy("{}", &[("TEMPLATE", "-a")]).is_err());
    }

    #[test]
    fn repositories() {
        assert_eq!(repository("ghcr.io/a/b:t@sha256:00"), "ghcr.io/a/b");
        assert_eq!(repository("ghcr.io/a/b@sha256:00"), "ghcr.io/a/b");
        assert_eq!(repository("localhost:5000/a/b:t"), "localhost:5000/a/b");
        assert_eq!(repository("localhost:5000/a/b"), "localhost:5000/a/b");
        assert_eq!(pinned_digest("x@sha256:ab"), Some("ab"));
        assert_eq!(pinned_digest("x:t"), None);
    }

    #[test]
    fn builder_disk_and_image_bucket_url() {
        let mut cfg = Config::from_value(&json!({
            "sandbox": {"image": "ghcr.io/x/s@sha256:aa"},
            "fabric": {
                "sandboxd": "aviary-0123456789ab",
                "runsc": "r1",
                "aws": {
                    "region": "eu-central-1",
                    "subnet": "subnet-1",
                    "launchTemplate": "t",
                    "diskGiB": 220,
                    "imageBucket": "my-bucket",
                    "tags": {"app": "t"}
                }
            }
        }))
        .unwrap();
        assert_eq!(builder_disk_gib(&cfg), 220);
        assert_eq!(
            image_bucket_url(&cfg, "abcd").as_deref(),
            Some("https://my-bucket.s3.eu-central-1.amazonaws.com/images/abcd.tar.zst")
        );
        cfg.disk_gib = 20;
        cfg.image_bucket = None;
        assert_eq!(builder_disk_gib(&cfg), 20);
        assert_eq!(image_bucket_url(&cfg, "abcd"), None);
    }

    #[test]
    fn scaler_policy_supports_multi_family_instance_types_within_inline_limit() {
        let cfg = Config::from_value(&json!({
            "sandbox": {"image": "ghcr.io/x/s@sha256:aa"},
            "fabric": {
                "sandboxd": "aviary-0123456789ab",
                "runsc": "r1",
                "aws": {
                    "region": "eu-central-1",
                    "subnet": "subnet-1",
                    "launchTemplate": "jarvis4-fabric-host",
                    "instanceType": "m6id.xlarge",
                    "instanceTypes": [
                        "m6id.xlarge",
                        "r6id.xlarge",
                        "m6idn.xlarge",
                        "r6idn.xlarge",
                        "c6id.2xlarge"
                    ],
                    "tags": {"app": "jarvis4-fabric-host"}
                }
            }
        }))
        .unwrap();
        let pol = fill_scaler_policy(crate::SCALER_POLICY, &cfg, "795109470764", "lt-09e36aaeb5096d39b").unwrap();
        let raw = serde_json::to_string(&pol).unwrap();
        assert!(raw.len() <= 2048, "policy too long: {} bytes", raw.len());
        let types = &pol["Statement"][0]["Condition"]["StringEquals"]["ec2:InstanceType"];
        assert_eq!(
            types,
            &json!([
                "m6id.xlarge",
                "r6id.xlarge",
                "m6idn.xlarge",
                "r6idn.xlarge",
                "c6id.2xlarge"
            ])
        );
    }

    #[test]
    fn sha256_matches_nist_vector_and_verdict_checks_host_recipe_tag() {
        assert_eq!(sha256_hex12(b"abc"), "ba7816bf8f01");
        assert_eq!(sha256_hex12(b""), "e3b0c44298fc");

        let host_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fabric/host");
        let kh = kernel_recipe_hash(&host_dir).unwrap();
        let hh = host_recipe_hash(&host_dir).unwrap();
        assert_eq!(kh.len(), 12);
        assert!(hh.starts_with("minimal-") && hh.len() == 20, "{hh}");

        let cfg = Config::from_value(&json!({
            "sandbox": {"image": "ghcr.io/x/s@sha256:aa"},
            "fabric": {
                "sandboxd": "aviary-0123456789ab",
                "runsc": "r1",
                "aws": {
                    "region": "eu-central-1",
                    "subnet": "subnet-1",
                    "launchTemplate": "t",
                    "diskGiB": 40,
                    "imageBucket": "my-bucket",
                    "tags": {"app": "t"}
                }
            }
        }))
        .unwrap();
        assert_eq!(
            kernel_bucket_url(&cfg, &kh).as_deref(),
            Some(format!("https://my-bucket.s3.eu-central-1.amazonaws.com/kernels/vmlinuz-{kh}").as_str())
        );
        let mut held = Held {
            image: Some("aa".into()),
            sandboxd: Some("aviary-0123456789ab".into()),
            runsc: Some("r1".into()),
            host: None,
        };
        assert!(matches!(
            verdict_with_host(&cfg, "aa", Some(&hh), "ami-1", &held, Some(40)),
            Verdict::Stale(_)
        ));
        held.host = Some(hh.clone());
        assert!(matches!(
            verdict_with_host(&cfg, "aa", Some(&hh), "ami-1", &held, Some(40)),
            Verdict::Ok(_)
        ));
    }
}
