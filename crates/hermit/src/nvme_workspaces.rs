//! Unified local-`NVMe` + same-region S3 workspace backend (Priority 1D).
//!
//! Active sandboxes mount `/workspace` directly from host-local `NVMe` (`/var/lib/sbx/scratch/ws/<name>`).
//! While a conversation has a live sandbox, `entries` and `file` proxy to that host's `sandboxd`;
//! when paused/gone, `NvmeS3Workspaces` reads and writes directly against the same-region S3 bucket
//! (`workspaces/<wid>/manifest.json`, `workspaces/<wid>/snapshot.tar.zst`, and `projects/<pid>/files/<path>`),
//! removing any need for a `/jfs` FUSE mount inside `hermit` pods.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use axum::body::Bytes;
use futures_util::StreamExt as _;
use hermit_api::Timestamp;
use hermit_api::error::{self, codes};
use hermit_api::workspaces::{
    Amount, ByteRange, ENTRIES_PAGE, Entries, Entry, EntryType, FileContent, FileMeta, PROJECT_FILE_MAX_BYTES,
    PROJECT_UPLOAD_CHUNK_MAX_BYTES, PROJECT_UPLOAD_MAX_BYTES, ProjectUpload, Workspace,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::Core;
use crate::fabric::gvisor::Gvisor;
use crate::fabric::{Fut, StoreHealth, WorkspaceError, Workspaces};

/// Canonical S3 key for a conversation's compressed workspace archive.
#[must_use]
pub fn workspace_archive_key(wid: Uuid) -> String {
    format!("workspaces/{wid}/snapshot.tar.zst")
}

/// Canonical S3 key for a conversation's JSON directory manifest.
#[must_use]
pub fn workspace_manifest_key(wid: Uuid) -> String {
    format!("workspaces/{wid}/manifest.json")
}

fn project_marker_key(pid: Uuid) -> String {
    format!("projects/{pid}/.marker")
}

fn project_files_prefix(pid: Uuid) -> String {
    format!("projects/{pid}/files/")
}

fn project_file_key(pid: Uuid, rel: &str) -> String {
    format!("projects/{pid}/files/{}", rel.trim_start_matches('/'))
}

fn project_upload_meta_key(pid: Uuid, uid: Uuid) -> String {
    format!("projects/{pid}/.uploads/{uid}.json")
}

fn project_upload_data_key(pid: Uuid, uid: Uuid) -> String {
    format!("projects/{pid}/.uploads/{uid}.part")
}

/// One stored object returned by [`S3Store::list`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedObject {
    pub key: String,
    pub size: u64,
    pub mtime_ms: i64,
}

/// Bytes and modification timestamp (epoch ms) returned by [`S3Store::get`].
pub type S3GetResult = Result<Option<(Vec<u8>, i64)>, String>;

/// Minimal object-storage seam so [`NvmeS3Workspaces`] is 100% unit-testable offline.
pub trait S3Store: Send + Sync + 'static {
    fn get<'a>(&'a self, bucket: &'a str, key: &'a str) -> Fut<'a, S3GetResult>;
    fn head<'a>(&'a self, bucket: &'a str, key: &'a str) -> Fut<'a, Result<Option<(u64, i64)>, String>>;
    fn put<'a>(&'a self, bucket: &'a str, key: &'a str, body: Vec<u8>) -> Fut<'a, Result<(), String>>;
    fn copy<'a>(&'a self, bucket: &'a str, from_key: &'a str, to_key: &'a str) -> Fut<'a, Result<(), String>>;
    fn delete<'a>(&'a self, bucket: &'a str, key: &'a str) -> Fut<'a, Result<(), String>>;
    fn list<'a>(&'a self, bucket: &'a str, prefix: &'a str) -> Fut<'a, Result<Vec<ListedObject>, String>>;
    fn probe<'a>(&'a self, bucket: &'a str) -> Fut<'a, Result<(), String>>;
}

/// Production [`S3Store`] backed by `aws_sdk_s3::Client`.
#[derive(Debug)]
pub struct AwsS3Store {
    s3: aws_sdk_s3::Client,
}

impl AwsS3Store {
    #[must_use]
    pub fn new(s3: aws_sdk_s3::Client) -> Self {
        Self { s3 }
    }
}

fn is_not_found_code(code: Option<&str>) -> bool {
    matches!(code, Some("NoSuchKey" | "NotFound" | "404"))
}

fn s3_err<E: std::fmt::Display + std::error::Error + 'static>(e: &aws_sdk_s3::error::SdkError<E>) -> String {
    aws_sdk_s3::error::DisplayErrorContext(e).to_string()
}

impl S3Store for AwsS3Store {
    fn get<'a>(&'a self, bucket: &'a str, key: &'a str) -> Fut<'a, Result<Option<(Vec<u8>, i64)>, String>> {
        use aws_sdk_s3::error::ProvideErrorMetadata as _;
        Box::pin(async move {
            match self.s3.get_object().bucket(bucket).key(key).send().await {
                Ok(out) => {
                    let mtime_ms = out.last_modified().and_then(|t| t.to_millis().ok()).unwrap_or(0);
                    let bytes = out
                        .body
                        .collect()
                        .await
                        .map_err(|e| e.to_string())?
                        .into_bytes()
                        .to_vec();
                    Ok(Some((bytes, mtime_ms)))
                }
                Err(e) if is_not_found_code(e.code()) => Ok(None),
                Err(e) => Err(s3_err(&e)),
            }
        })
    }

    fn head<'a>(&'a self, bucket: &'a str, key: &'a str) -> Fut<'a, Result<Option<(u64, i64)>, String>> {
        use aws_sdk_s3::error::ProvideErrorMetadata as _;
        Box::pin(async move {
            match self.s3.head_object().bucket(bucket).key(key).send().await {
                Ok(out) => {
                    let size = u64::try_from(out.content_length().unwrap_or(0)).unwrap_or(0);
                    let mtime_ms = out.last_modified().and_then(|t| t.to_millis().ok()).unwrap_or(0);
                    Ok(Some((size, mtime_ms)))
                }
                Err(e) if is_not_found_code(e.code()) => Ok(None),
                Err(e) => Err(s3_err(&e)),
            }
        })
    }

    fn put<'a>(&'a self, bucket: &'a str, key: &'a str, body: Vec<u8>) -> Fut<'a, Result<(), String>> {
        Box::pin(async move {
            self.s3
                .put_object()
                .bucket(bucket)
                .key(key)
                .body(body.into())
                .send()
                .await
                .map(|_| ())
                .map_err(|e| s3_err(&e))
        })
    }

    fn copy<'a>(&'a self, bucket: &'a str, from_key: &'a str, to_key: &'a str) -> Fut<'a, Result<(), String>> {
        Box::pin(async move {
            let source = format!("{bucket}/{from_key}");
            self.s3
                .copy_object()
                .bucket(bucket)
                .copy_source(source)
                .key(to_key)
                .send()
                .await
                .map(|_| ())
                .map_err(|e| s3_err(&e))
        })
    }

    fn delete<'a>(&'a self, bucket: &'a str, key: &'a str) -> Fut<'a, Result<(), String>> {
        Box::pin(async move {
            self.s3
                .delete_object()
                .bucket(bucket)
                .key(key)
                .send()
                .await
                .map(|_| ())
                .map_err(|e| s3_err(&e))
        })
    }

    fn list<'a>(&'a self, bucket: &'a str, prefix: &'a str) -> Fut<'a, Result<Vec<ListedObject>, String>> {
        Box::pin(async move {
            let mut out = Vec::new();
            let mut token: Option<String> = None;
            loop {
                let page = self
                    .s3
                    .list_objects_v2()
                    .bucket(bucket)
                    .prefix(prefix)
                    .set_continuation_token(token.take())
                    .send()
                    .await
                    .map_err(|e| s3_err(&e))?;
                for o in page.contents() {
                    if let Some(k) = o.key() {
                        out.push(ListedObject {
                            key: k.to_owned(),
                            size: u64::try_from(o.size().unwrap_or(0)).unwrap_or(0),
                            mtime_ms: o.last_modified().and_then(|t| t.to_millis().ok()).unwrap_or(0),
                        });
                    }
                }
                match page.next_continuation_token() {
                    Some(t) if page.is_truncated() == Some(true) => token = Some(t.to_owned()),
                    _ => return Ok(out),
                }
            }
        })
    }

    fn probe<'a>(&'a self, bucket: &'a str) -> Fut<'a, Result<(), String>> {
        Box::pin(async move {
            self.s3
                .list_objects_v2()
                .bucket(bucket)
                .max_keys(1)
                .send()
                .await
                .map(|_| ())
                .map_err(|e| s3_err(&e))
        })
    }
}

/// Manifest JSON format uploaded by `sandboxd ws-manifest` alongside `snapshot.tar.zst`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManifestDoc {
    #[serde(default)]
    entries: Vec<sandboxd_api::WorkspaceEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UploadMeta {
    id: Uuid,
    path: String,
    length: u64,
    offset: u64,
}

/// Optional handle to proxy live workspace reads straight to a running sandbox's `sandboxd` `NVMe` host.
struct LiveHandle {
    core: Weak<Core>,
    gvisor: Weak<Gvisor>,
}

/// Local `NVMe` + same-region S3 implementation of [`Workspaces`].
pub struct NvmeS3Workspaces {
    bucket: String,
    quota_bytes: u64,
    quota_inodes: u64,
    s3: Arc<dyn S3Store>,
    health: Mutex<StoreHealth>,
    live: OnceLock<LiveHandle>,
}

impl std::fmt::Debug for NvmeS3Workspaces {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NvmeS3Workspaces")
            .field("bucket", &self.bucket)
            .field("quota_bytes", &self.quota_bytes)
            .field("quota_inodes", &self.quota_inodes)
            .finish_non_exhaustive()
    }
}

impl NvmeS3Workspaces {
    #[must_use]
    pub fn new(bucket: String, quota_gib: u32, quota_inodes: u64, s3: Arc<dyn S3Store>) -> Self {
        Self {
            bucket,
            quota_bytes: u64::from(quota_gib) << 30,
            quota_inodes,
            s3,
            health: Mutex::new(StoreHealth::default()),
            live: OnceLock::new(),
        }
    }

    /// Attaches the live [`Core`] and [`Gvisor`] fabric so reads on running conversations proxy to `sandboxd`.
    pub fn attach_live(&self, core: &Arc<Core>, gvisor: &Arc<Gvisor>) {
        let _ = self.live.set(LiveHandle {
            core: Arc::downgrade(core),
            gvisor: Arc::downgrade(gvisor),
        });
    }

    fn set_health_error(&self, err: Option<String>) {
        if let Ok(mut h) = self.health.lock() {
            h.unmounted = err;
        }
    }

    /// Finds a `ready` sandbox for conversation `wid` and returns `(client, sandbox_name)` when live.
    async fn live_sandbox(&self, wid: Uuid) -> Option<(sandboxd_api::Client, String)> {
        let handle = self.live.get()?;
        let core = handle.core.upgrade()?;
        let gvisor = handle.gvisor.upgrade()?;
        let row = crate::db::latest_of(&core.pool, wid).await.ok()??;
        if row.status != hermit_api::sandbox::SandboxState::Ready {
            return None;
        }
        let host_name = row.host.as_deref()?;
        let host = crate::fabric::hosts::get(&core.pool, host_name).await.ok()??;
        if host.status == crate::fabric::hosts::HostStatus::Gone {
            return None;
        }
        let client = gvisor.client(&host).ok()?;
        Some((client, row.name))
    }

    fn workspace_obj(&self, wid: Uuid, created_at: Timestamp, usage_bytes: u64, usage_inodes: u64) -> Workspace {
        Workspace {
            id: wid,
            created_at,
            quota: Amount {
                bytes: self.quota_bytes,
                inodes: self.quota_inodes,
            },
            usage: Amount {
                bytes: usage_bytes,
                inodes: usage_inodes,
            },
        }
    }
}

fn parse_entry_kind(s: &str) -> EntryType {
    match s {
        "file" => EntryType::File,
        "dir" => EntryType::Dir,
        "symlink" => EntryType::Symlink,
        _ => EntryType::Other,
    }
}

fn parse_ts(opt: Option<&str>) -> Timestamp {
    opt.and_then(|s| time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok())
        .map_or_else(Timestamp::now, Timestamp::from)
}

fn paginate_entries(path: &str, mut all: Vec<Entry>, cursor: Option<&str>) -> Entries {
    all.sort_by(|a, b| a.name.cmp(&b.name));
    if let Some(c) = cursor {
        all.retain(|e| e.name.as_str() > c);
    }
    let next_cursor = if all.len() > ENTRIES_PAGE {
        all.truncate(ENTRIES_PAGE);
        all.last().map(|e| e.name.clone())
    } else {
        None
    };
    Entries {
        path: path.to_owned(),
        entries: all,
        next_cursor,
    }
}

fn clean_rel(path: &str) -> Result<String, WorkspaceError> {
    let trimmed = path.trim_start_matches('/').trim_end_matches('/');
    if trimmed.contains('\0') {
        return Err(WorkspaceError::Api(error::api(400, codes::BAD_PATH, "bad path")));
    }
    for seg in trimmed.split('/').filter(|s| !s.is_empty()) {
        if seg == "." || seg == ".." {
            return Err(WorkspaceError::Api(error::api(400, codes::BAD_PATH, "bad path")));
        }
    }
    Ok(trimmed.to_owned())
}

fn slice_for_range(bytes: Vec<u8>, mtime: Timestamp, range: Option<ByteRange>) -> Result<FileContent, WorkspaceError> {
    let size = bytes.len() as u64;
    let mtime_ns = i128::from(mtime.unix_millis()) * 1_000_000;
    let etag = FileMeta::etag_for(size, mtime_ns);
    match range {
        None => Ok(FileContent::from_bytes(
            FileMeta {
                size,
                mtime,
                etag,
                served: None,
            },
            Bytes::from(bytes),
        )),
        Some(r) => {
            let Some((first, last)) = r.resolve(size) else {
                return Err(WorkspaceError::Api(error::range_not_satisfiable(size)));
            };
            let start = usize::try_from(first).unwrap_or(bytes.len());
            let end_excl = usize::try_from(last.saturating_add(1))
                .unwrap_or(bytes.len())
                .min(bytes.len());
            Ok(FileContent::from_bytes(
                FileMeta {
                    size,
                    mtime,
                    etag,
                    served: Some((first, last)),
                },
                Bytes::copy_from_slice(&bytes[start..end_excl]),
            ))
        }
    }
}

async fn collect_body(body: axum::body::Body, cap: u64) -> Result<Vec<u8>, WorkspaceError> {
    let mut stream = body.into_data_stream();
    let mut out = Vec::new();
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| WorkspaceError::Unavailable(format!("read body: {e}")))?;
        if (out.len() as u64).saturating_add(bytes.len() as u64) > cap {
            return Err(WorkspaceError::Api(error::api(413, codes::TOO_LARGE, "file too large")));
        }
        out.extend_from_slice(&bytes);
    }
    Ok(out)
}

/// Extracts a single file `rel` from a zstd-compressed tar archive in memory using `tar -I "zstd -d" -xOf -`.
async fn extract_from_tar_zst(archive: Vec<u8>, rel: &str) -> Result<Option<Vec<u8>>, WorkspaceError> {
    use tokio::io::AsyncWriteExt as _;
    let member = format!("./{rel}");
    let mut child = tokio::process::Command::new("tar")
        .args(["-I", "zstd -d", "-xOf", "-", &member])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| WorkspaceError::Unavailable(format!("spawn tar: {e}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(&archive).await;
        let _ = stdin.shutdown().await;
    }
    let out = child
        .wait_with_output()
        .await
        .map_err(|e| WorkspaceError::Unavailable(format!("wait tar: {e}")))?;
    if out.status.success() {
        Ok(Some(out.stdout))
    } else {
        Ok(None)
    }
}

/// Lists direct children of `dir` (`""` for root) from a flat list of `(rel_path, kind, size, mtime)`.
fn direct_children(dir: &str, items: &[(String, EntryType, u64, Timestamp)]) -> Result<Vec<Entry>, WorkspaceError> {
    let prefix = if dir.is_empty() {
        String::new()
    } else {
        format!("{dir}/")
    };
    let mut dir_exists = dir.is_empty();
    let mut seen: BTreeMap<String, Entry> = BTreeMap::new();
    for (rel, kind, size, mtime) in items {
        if !dir.is_empty() && rel == dir {
            if *kind != EntryType::Dir {
                return Err(WorkspaceError::Api(error::api(
                    400,
                    codes::NOT_A_DIR,
                    "not a directory",
                )));
            }
            dir_exists = true;
            continue;
        }
        let Some(rest) = rel.strip_prefix(&prefix) else {
            continue;
        };
        if rest.is_empty() {
            continue;
        }
        dir_exists = true;
        if let Some((child_dir, _)) = rest.split_once('/') {
            seen.entry(child_dir.to_owned()).or_insert_with(|| Entry {
                name: child_dir.to_owned(),
                kind: EntryType::Dir,
                size: 0,
                mtime: *mtime,
            });
        } else {
            seen.insert(
                rest.to_owned(),
                Entry {
                    name: rest.to_owned(),
                    kind: *kind,
                    size: *size,
                    mtime: *mtime,
                },
            );
        }
    }
    if !dir_exists {
        return Err(WorkspaceError::Api(error::not_found(codes::NO_PATH, "path not found")));
    }
    Ok(seen.into_values().collect())
}

impl Workspaces for NvmeS3Workspaces {
    fn ensure(&self, wid: Uuid) -> Fut<'_, Result<(Workspace, bool), WorkspaceError>> {
        Box::pin(async move {
            let key = workspace_manifest_key(wid);
            match self.s3.head(&self.bucket, &key).await {
                Ok(Some((size, mtime_ms))) => {
                    let ts = Timestamp::from_unix_millis(mtime_ms).unwrap_or_else(Timestamp::now);
                    Ok((self.workspace_obj(wid, ts, size, 1), false))
                }
                Ok(None) => {
                    let body = serde_json::to_vec(&ManifestDoc::default())
                        .map_err(|e| WorkspaceError::Unavailable(e.to_string()))?;
                    self.s3
                        .put(&self.bucket, &key, body)
                        .await
                        .map_err(WorkspaceError::Unavailable)?;
                    Ok((self.workspace_obj(wid, Timestamp::now(), 0, 0), true))
                }
                Err(e) => Err(WorkspaceError::Unavailable(e)),
            }
        })
    }

    fn get(&self, wid: Uuid) -> Fut<'_, Result<Option<Workspace>, WorkspaceError>> {
        Box::pin(async move {
            let key = workspace_manifest_key(wid);
            match self.s3.head(&self.bucket, &key).await {
                Ok(Some((size, mtime_ms))) => {
                    let ts = Timestamp::from_unix_millis(mtime_ms).unwrap_or_else(Timestamp::now);
                    Ok(Some(self.workspace_obj(wid, ts, size, 1)))
                }
                Ok(None) => Ok(None),
                Err(e) => Err(WorkspaceError::Unavailable(e)),
            }
        })
    }

    fn entries<'a>(
        &'a self,
        wid: Uuid,
        path: &'a str,
        cursor: Option<&'a str>,
    ) -> Fut<'a, Result<Entries, WorkspaceError>> {
        Box::pin(async move {
            let rel = clean_rel(path)?;
            if let Some((client, name)) = self.live_sandbox(wid).await
                && let Ok(resp) = client.workspace_entries(&name, &rel).await
            {
                let entries: Vec<Entry> = resp
                    .entries
                    .into_iter()
                    .map(|e| Entry {
                        name: e.name,
                        kind: parse_entry_kind(&e.kind),
                        size: e.size,
                        mtime: parse_ts(e.modified.as_deref()),
                    })
                    .collect();
                return Ok(paginate_entries(&rel, entries, cursor));
            }
            let key = workspace_manifest_key(wid);
            let Some((raw, _)) = self
                .s3
                .get(&self.bucket, &key)
                .await
                .map_err(WorkspaceError::Unavailable)?
            else {
                return Err(WorkspaceError::Api(error::not_found(
                    codes::NO_WORKSPACE,
                    "workspace not found",
                )));
            };
            let doc: ManifestDoc =
                serde_json::from_slice(&raw).map_err(|e| WorkspaceError::Unavailable(format!("bad manifest: {e}")))?;
            let flat: Vec<(String, EntryType, u64, Timestamp)> = doc
                .entries
                .into_iter()
                .map(|e| {
                    (
                        e.name,
                        parse_entry_kind(&e.kind),
                        e.size,
                        parse_ts(e.modified.as_deref()),
                    )
                })
                .collect();
            let children = direct_children(&rel, &flat)?;
            Ok(paginate_entries(&rel, children, cursor))
        })
    }

    fn file<'a>(
        &'a self,
        wid: Uuid,
        path: &'a str,
        range: Option<ByteRange>,
    ) -> Fut<'a, Result<FileContent, WorkspaceError>> {
        Box::pin(async move {
            let rel = clean_rel(path)?;
            if rel.is_empty() {
                return Err(WorkspaceError::Api(error::api(400, codes::NOT_A_FILE, "not a file")));
            }
            if let Some((client, name)) = self.live_sandbox(wid).await {
                // Read full file in bounded 64 KiB slices from the running host's NVMe workspace.
                const CHUNK: usize = 64 << 10;
                let mut buf = Vec::new();
                let mut offset = 0u64;
                let mut ok = true;
                loop {
                    match client.workspace_file_slice(&name, &rel, offset, CHUNK).await {
                        Ok(slice) => {
                            let n = slice.len();
                            buf.extend_from_slice(&slice);
                            offset = offset.saturating_add(n as u64);
                            if n < CHUNK || buf.len() as u64 >= PROJECT_FILE_MAX_BYTES {
                                break;
                            }
                        }
                        Err(sandboxd_api::Error::Status { status: 404, .. }) => {
                            return Err(WorkspaceError::Api(error::not_found(codes::NO_PATH, "path not found")));
                        }
                        Err(sandboxd_api::Error::Status { status: 400, .. }) => {
                            return Err(WorkspaceError::Api(error::api(400, codes::NOT_A_FILE, "not a file")));
                        }
                        Err(_) => {
                            ok = false;
                            break;
                        }
                    }
                }
                if ok {
                    return slice_for_range(buf, Timestamp::now(), range);
                }
            }
            // Paused/gone fallback: extract from workspaces/<wid>/snapshot.tar.zst.
            let arch_key = workspace_archive_key(wid);
            let Some((archive, mtime_ms)) = self
                .s3
                .get(&self.bucket, &arch_key)
                .await
                .map_err(WorkspaceError::Unavailable)?
            else {
                return Err(WorkspaceError::Api(error::not_found(codes::NO_PATH, "path not found")));
            };
            let Some(bytes) = extract_from_tar_zst(archive, &rel).await? else {
                return Err(WorkspaceError::Api(error::not_found(codes::NO_PATH, "path not found")));
            };
            let mtime = Timestamp::from_unix_millis(mtime_ms).unwrap_or_else(Timestamp::now);
            slice_for_range(bytes, mtime, range)
        })
    }

    fn clone_workspace(&self, wid: Uuid, from: Uuid) -> Fut<'_, Result<Workspace, WorkspaceError>> {
        Box::pin(async move {
            let dst_manifest = workspace_manifest_key(wid);
            if self
                .s3
                .head(&self.bucket, &dst_manifest)
                .await
                .map_err(WorkspaceError::Unavailable)?
                .is_some()
            {
                return Err(WorkspaceError::Api(error::api(
                    409,
                    codes::EXISTS,
                    "workspace already exists",
                )));
            }
            let src_manifest = workspace_manifest_key(from);
            if self
                .s3
                .head(&self.bucket, &src_manifest)
                .await
                .map_err(WorkspaceError::Unavailable)?
                .is_none()
            {
                return Err(WorkspaceError::Api(error::not_found(
                    codes::NO_WORKSPACE,
                    "source workspace not found",
                )));
            }
            self.s3
                .copy(&self.bucket, &src_manifest, &dst_manifest)
                .await
                .map_err(WorkspaceError::Unavailable)?;
            let src_arch = workspace_archive_key(from);
            if self
                .s3
                .head(&self.bucket, &src_arch)
                .await
                .map_err(WorkspaceError::Unavailable)?
                .is_some()
            {
                self.s3
                    .copy(&self.bucket, &src_arch, &workspace_archive_key(wid))
                    .await
                    .map_err(WorkspaceError::Unavailable)?;
            }
            Ok(self.workspace_obj(wid, Timestamp::now(), 0, 1))
        })
    }

    fn delete(&self, wid: Uuid) -> Fut<'_, Result<(), WorkspaceError>> {
        Box::pin(async move {
            let prefix = format!("workspaces/{wid}/");
            let objs = self
                .s3
                .list(&self.bucket, &prefix)
                .await
                .map_err(WorkspaceError::Unavailable)?;
            for o in objs {
                self.s3
                    .delete(&self.bucket, &o.key)
                    .await
                    .map_err(WorkspaceError::Unavailable)?;
            }
            Ok(())
        })
    }

    fn ensure_project(&self, pid: Uuid) -> Fut<'_, Result<(Workspace, bool), WorkspaceError>> {
        Box::pin(async move {
            let key = project_marker_key(pid);
            match self.s3.head(&self.bucket, &key).await {
                Ok(Some((_, mtime_ms))) => {
                    let ts = Timestamp::from_unix_millis(mtime_ms).unwrap_or_else(Timestamp::now);
                    Ok((self.workspace_obj(pid, ts, 0, 0), false))
                }
                Ok(None) => {
                    self.s3
                        .put(&self.bucket, &key, b"{}".to_vec())
                        .await
                        .map_err(WorkspaceError::Unavailable)?;
                    Ok((self.workspace_obj(pid, Timestamp::now(), 0, 0), true))
                }
                Err(e) => Err(WorkspaceError::Unavailable(e)),
            }
        })
    }

    fn delete_project(&self, pid: Uuid) -> Fut<'_, Result<(), WorkspaceError>> {
        Box::pin(async move {
            let prefix = format!("projects/{pid}/");
            let objs = self
                .s3
                .list(&self.bucket, &prefix)
                .await
                .map_err(WorkspaceError::Unavailable)?;
            for o in objs {
                self.s3
                    .delete(&self.bucket, &o.key)
                    .await
                    .map_err(WorkspaceError::Unavailable)?;
            }
            Ok(())
        })
    }

    fn project_entries<'a>(
        &'a self,
        pid: Uuid,
        path: &'a str,
        cursor: Option<&'a str>,
    ) -> Fut<'a, Result<Entries, WorkspaceError>> {
        Box::pin(async move {
            let rel = clean_rel(path)?;
            if self
                .s3
                .head(&self.bucket, &project_marker_key(pid))
                .await
                .map_err(WorkspaceError::Unavailable)?
                .is_none()
            {
                return Err(WorkspaceError::Api(error::not_found(
                    codes::NO_WORKSPACE,
                    "project not found",
                )));
            }
            let prefix = project_files_prefix(pid);
            let objs = self
                .s3
                .list(&self.bucket, &prefix)
                .await
                .map_err(WorkspaceError::Unavailable)?;
            let flat: Vec<(String, EntryType, u64, Timestamp)> = objs
                .into_iter()
                .filter_map(|o| {
                    let r = o.key.strip_prefix(&prefix)?.to_owned();
                    let ts = Timestamp::from_unix_millis(o.mtime_ms).unwrap_or_else(Timestamp::now);
                    Some((r, EntryType::File, o.size, ts))
                })
                .collect();
            let children = direct_children(&rel, &flat)?;
            Ok(paginate_entries(&rel, children, cursor))
        })
    }

    fn project_file<'a>(
        &'a self,
        pid: Uuid,
        path: &'a str,
        range: Option<ByteRange>,
    ) -> Fut<'a, Result<FileContent, WorkspaceError>> {
        Box::pin(async move {
            let rel = clean_rel(path)?;
            if rel.is_empty() {
                return Err(WorkspaceError::Api(error::api(400, codes::NOT_A_FILE, "not a file")));
            }
            let key = project_file_key(pid, &rel);
            let Some((bytes, mtime_ms)) = self
                .s3
                .get(&self.bucket, &key)
                .await
                .map_err(WorkspaceError::Unavailable)?
            else {
                return Err(WorkspaceError::Api(error::not_found(codes::NO_PATH, "path not found")));
            };
            let mtime = Timestamp::from_unix_millis(mtime_ms).unwrap_or_else(Timestamp::now);
            slice_for_range(bytes, mtime, range)
        })
    }

    fn put_project_file<'a>(
        &'a self,
        pid: Uuid,
        path: &'a str,
        body: axum::body::Body,
    ) -> Fut<'a, Result<(), WorkspaceError>> {
        Box::pin(async move {
            let rel = clean_rel(path)?;
            if rel.is_empty() {
                return Err(WorkspaceError::Api(error::api(400, codes::BAD_PATH, "bad path")));
            }
            let data = collect_body(body, PROJECT_FILE_MAX_BYTES).await?;
            let _ = self.ensure_project(pid).await?;
            self.s3
                .put(&self.bucket, &project_file_key(pid, &rel), data)
                .await
                .map_err(WorkspaceError::Unavailable)
        })
    }

    fn delete_project_file<'a>(&'a self, pid: Uuid, path: &'a str) -> Fut<'a, Result<(), WorkspaceError>> {
        Box::pin(async move {
            let rel = clean_rel(path)?;
            if rel.is_empty() {
                return Err(WorkspaceError::Api(error::api(400, codes::BAD_PATH, "bad path")));
            }
            self.s3
                .delete(&self.bucket, &project_file_key(pid, &rel))
                .await
                .map_err(WorkspaceError::Unavailable)
        })
    }

    fn clone_project(&self, pid: Uuid, from: Uuid) -> Fut<'_, Result<Workspace, WorkspaceError>> {
        Box::pin(async move {
            if self
                .s3
                .head(&self.bucket, &project_marker_key(pid))
                .await
                .map_err(WorkspaceError::Unavailable)?
                .is_some()
            {
                return Err(WorkspaceError::Api(error::api(
                    409,
                    codes::EXISTS,
                    "project already exists",
                )));
            }
            if self
                .s3
                .head(&self.bucket, &project_marker_key(from))
                .await
                .map_err(WorkspaceError::Unavailable)?
                .is_none()
            {
                return Err(WorkspaceError::Api(error::not_found(
                    codes::NO_WORKSPACE,
                    "source project not found",
                )));
            }
            self.s3
                .put(&self.bucket, &project_marker_key(pid), b"{}".to_vec())
                .await
                .map_err(WorkspaceError::Unavailable)?;
            let src_prefix = project_files_prefix(from);
            let objs = self
                .s3
                .list(&self.bucket, &src_prefix)
                .await
                .map_err(WorkspaceError::Unavailable)?;
            for o in objs {
                if let Some(rel) = o.key.strip_prefix(&src_prefix) {
                    self.s3
                        .copy(&self.bucket, &o.key, &project_file_key(pid, rel))
                        .await
                        .map_err(WorkspaceError::Unavailable)?;
                }
            }
            Ok(self.workspace_obj(pid, Timestamp::now(), 0, 0))
        })
    }

    fn create_project_upload<'a>(
        &'a self,
        pid: Uuid,
        path: &'a str,
        length: u64,
    ) -> Fut<'a, Result<ProjectUpload, WorkspaceError>> {
        Box::pin(async move {
            let rel = clean_rel(path)?;
            if rel.is_empty() {
                return Err(WorkspaceError::Api(error::api(400, codes::BAD_PATH, "bad path")));
            }
            if length > PROJECT_UPLOAD_MAX_BYTES {
                return Err(WorkspaceError::Api(error::api(
                    413,
                    codes::TOO_LARGE,
                    "upload too large",
                )));
            }
            let _ = self.ensure_project(pid).await?;
            let id = Uuid::now_v7();
            if length == 0 {
                self.s3
                    .put(&self.bucket, &project_file_key(pid, &rel), Vec::new())
                    .await
                    .map_err(WorkspaceError::Unavailable)?;
                return Ok(ProjectUpload {
                    id,
                    path: rel,
                    length: 0,
                    offset: 0,
                    completed: true,
                });
            }
            let meta = UploadMeta {
                id,
                path: rel.clone(),
                length,
                offset: 0,
            };
            let raw = serde_json::to_vec(&meta).map_err(|e| WorkspaceError::Unavailable(e.to_string()))?;
            self.s3
                .put(&self.bucket, &project_upload_meta_key(pid, id), raw)
                .await
                .map_err(WorkspaceError::Unavailable)?;
            self.s3
                .put(&self.bucket, &project_upload_data_key(pid, id), Vec::new())
                .await
                .map_err(WorkspaceError::Unavailable)?;
            Ok(ProjectUpload {
                id,
                path: rel,
                length,
                offset: 0,
                completed: false,
            })
        })
    }

    fn get_project_upload(&self, pid: Uuid, uid: Uuid) -> Fut<'_, Result<ProjectUpload, WorkspaceError>> {
        Box::pin(async move {
            let Some((raw, _)) = self
                .s3
                .get(&self.bucket, &project_upload_meta_key(pid, uid))
                .await
                .map_err(WorkspaceError::Unavailable)?
            else {
                return Err(WorkspaceError::Api(error::not_found(
                    codes::NOT_FOUND,
                    "upload not found",
                )));
            };
            let meta: UploadMeta =
                serde_json::from_slice(&raw).map_err(|e| WorkspaceError::Unavailable(e.to_string()))?;
            Ok(ProjectUpload {
                id: meta.id,
                path: meta.path,
                length: meta.length,
                offset: meta.offset,
                completed: meta.offset >= meta.length,
            })
        })
    }

    fn patch_project_upload(
        &self,
        pid: Uuid,
        uid: Uuid,
        offset: u64,
        body: axum::body::Body,
    ) -> Fut<'_, Result<ProjectUpload, WorkspaceError>> {
        Box::pin(async move {
            let meta_key = project_upload_meta_key(pid, uid);
            let data_key = project_upload_data_key(pid, uid);
            let Some((raw, _)) = self
                .s3
                .get(&self.bucket, &meta_key)
                .await
                .map_err(WorkspaceError::Unavailable)?
            else {
                return Err(WorkspaceError::Api(error::not_found(
                    codes::NOT_FOUND,
                    "upload not found",
                )));
            };
            let mut meta: UploadMeta =
                serde_json::from_slice(&raw).map_err(|e| WorkspaceError::Unavailable(e.to_string()))?;
            if offset != meta.offset {
                return Err(WorkspaceError::Api(
                    error::api(409, codes::OFFSET_MISMATCH, "upload offset mismatch").with("offset", meta.offset),
                ));
            }
            let chunk = collect_body(body, PROJECT_UPLOAD_CHUNK_MAX_BYTES).await?;
            let mut existing = self
                .s3
                .get(&self.bucket, &data_key)
                .await
                .map_err(WorkspaceError::Unavailable)?
                .map_or_else(Vec::new, |(b, _)| b);
            existing.extend_from_slice(&chunk);
            let new_offset = existing.len() as u64;
            if new_offset > meta.length {
                return Err(WorkspaceError::Api(error::api(
                    413,
                    codes::TOO_LARGE,
                    "chunk exceeds declared length",
                )));
            }
            if new_offset == meta.length {
                self.s3
                    .put(&self.bucket, &project_file_key(pid, &meta.path), existing)
                    .await
                    .map_err(WorkspaceError::Unavailable)?;
                let _ = self.s3.delete(&self.bucket, &meta_key).await;
                let _ = self.s3.delete(&self.bucket, &data_key).await;
                return Ok(ProjectUpload {
                    id: meta.id,
                    path: meta.path,
                    length: meta.length,
                    offset: new_offset,
                    completed: true,
                });
            }
            meta.offset = new_offset;
            self.s3
                .put(&self.bucket, &data_key, existing)
                .await
                .map_err(WorkspaceError::Unavailable)?;
            let updated = serde_json::to_vec(&meta).map_err(|e| WorkspaceError::Unavailable(e.to_string()))?;
            self.s3
                .put(&self.bucket, &meta_key, updated)
                .await
                .map_err(WorkspaceError::Unavailable)?;
            Ok(ProjectUpload {
                id: meta.id,
                path: meta.path,
                length: meta.length,
                offset: new_offset,
                completed: false,
            })
        })
    }

    fn delete_project_upload(&self, pid: Uuid, uid: Uuid) -> Fut<'_, Result<(), WorkspaceError>> {
        Box::pin(async move {
            let _ = self.s3.delete(&self.bucket, &project_upload_meta_key(pid, uid)).await;
            let _ = self.s3.delete(&self.bucket, &project_upload_data_key(pid, uid)).await;
            Ok(())
        })
    }

    fn health(&self) -> StoreHealth {
        self.health.lock().map(|h| h.clone()).unwrap_or_default()
    }

    fn probe(&self) -> Fut<'_, StoreHealth> {
        Box::pin(async move {
            match self.s3.probe(&self.bucket).await {
                Ok(()) => self.set_health_error(None),
                Err(e) => self.set_health_error(Some(format!("S3 bucket {} unreachable: {e}", self.bucket))),
            }
            self.health()
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[derive(Default)]
    struct MemoryS3 {
        objects: Mutex<BTreeMap<String, (Vec<u8>, i64)>>,
    }

    impl S3Store for MemoryS3 {
        fn get<'a>(&'a self, _bucket: &'a str, key: &'a str) -> Fut<'a, Result<Option<(Vec<u8>, i64)>, String>> {
            let found = self.objects.lock().unwrap().get(key).cloned();
            Box::pin(async move { Ok(found) })
        }

        fn head<'a>(&'a self, _bucket: &'a str, key: &'a str) -> Fut<'a, Result<Option<(u64, i64)>, String>> {
            let found = self.objects.lock().unwrap().get(key).map(|(b, t)| (b.len() as u64, *t));
            Box::pin(async move { Ok(found) })
        }

        fn put<'a>(&'a self, _bucket: &'a str, key: &'a str, body: Vec<u8>) -> Fut<'a, Result<(), String>> {
            self.objects
                .lock()
                .unwrap()
                .insert(key.to_owned(), (body, Timestamp::now().unix_millis()));
            Box::pin(async { Ok(()) })
        }

        fn copy<'a>(&'a self, _bucket: &'a str, from_key: &'a str, to_key: &'a str) -> Fut<'a, Result<(), String>> {
            let mut m = self.objects.lock().unwrap();
            let v = m.get(from_key).cloned().ok_or_else(|| "NoSuchKey".to_owned());
            let r = v.map(|val| {
                m.insert(to_key.to_owned(), val);
            });
            Box::pin(async move { r })
        }

        fn delete<'a>(&'a self, _bucket: &'a str, key: &'a str) -> Fut<'a, Result<(), String>> {
            self.objects.lock().unwrap().remove(key);
            Box::pin(async { Ok(()) })
        }

        fn list<'a>(&'a self, _bucket: &'a str, prefix: &'a str) -> Fut<'a, Result<Vec<ListedObject>, String>> {
            let out: Vec<ListedObject> = self
                .objects
                .lock()
                .unwrap()
                .iter()
                .filter(|(k, _)| k.starts_with(prefix))
                .map(|(k, (b, t))| ListedObject {
                    key: k.clone(),
                    size: b.len() as u64,
                    mtime_ms: *t,
                })
                .collect();
            Box::pin(async move { Ok(out) })
        }

        fn probe<'a>(&'a self, _bucket: &'a str) -> Fut<'a, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn workspace_ensure_manifest_browse_clone_and_delete() {
        let s3 = Arc::new(MemoryS3::default());
        let ws = NvmeS3Workspaces::new("test-bucket".into(), 10, 100_000, s3.clone());
        let wid = Uuid::now_v7();
        let (w, created) = ws.ensure(wid).await.unwrap();
        assert!(created);
        assert_eq!(w.id, wid);
        assert!(!ws.ensure(wid).await.unwrap().1);

        // Seed a manifest as sandboxd ws-manifest produces.
        let manifest = ManifestDoc {
            entries: vec![
                sandboxd_api::WorkspaceEntry {
                    name: "src".into(),
                    kind: "dir".into(),
                    size: 0,
                    modified: None,
                },
                sandboxd_api::WorkspaceEntry {
                    name: "src/main.rs".into(),
                    kind: "file".into(),
                    size: 42,
                    modified: None,
                },
                sandboxd_api::WorkspaceEntry {
                    name: "README.md".into(),
                    kind: "file".into(),
                    size: 12,
                    modified: None,
                },
            ],
        };
        s3.put(
            "test-bucket",
            &workspace_manifest_key(wid),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .await
        .unwrap();

        let root = ws.entries(wid, "", None).await.unwrap();
        assert_eq!(root.entries.len(), 2);
        assert_eq!(root.entries[0].name, "README.md");
        assert_eq!(root.entries[1].name, "src");
        assert_eq!(root.entries[1].kind, EntryType::Dir);

        let sub = ws.entries(wid, "src", None).await.unwrap();
        assert_eq!(sub.entries.len(), 1);
        assert_eq!(sub.entries[0].name, "main.rs");
        assert_eq!(sub.entries[0].size, 42);

        let wid2 = Uuid::now_v7();
        ws.clone_workspace(wid2, wid).await.unwrap();
        assert_eq!(ws.entries(wid2, "src", None).await.unwrap().entries[0].name, "main.rs");

        ws.delete(wid).await.unwrap();
        assert!(ws.get(wid).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn project_files_range_and_resumable_upload() {
        let s3 = Arc::new(MemoryS3::default());
        let ws = NvmeS3Workspaces::new("test-bucket".into(), 10, 100_000, s3);
        let pid = Uuid::now_v7();

        ws.put_project_file(pid, "docs/plan.txt", axum::body::Body::from("hello world"))
            .await
            .unwrap();
        let listing = ws.project_entries(pid, "docs", None).await.unwrap();
        assert_eq!(listing.entries.len(), 1);
        assert_eq!(listing.entries[0].name, "plan.txt");

        let partial = ws
            .project_file(
                pid,
                "docs/plan.txt",
                Some(ByteRange {
                    start: 6,
                    end: Some(10),
                }),
            )
            .await
            .unwrap();
        assert_eq!(partial.meta.served, Some((6, 10)));
        let bytes = collect_body(partial.body, 1024).await.unwrap();
        assert_eq!(bytes, b"world");

        let up = ws.create_project_upload(pid, "bin/data.bin", 10).await.unwrap();
        assert!(!up.completed);
        let up2 = ws
            .patch_project_upload(pid, up.id, 0, axum::body::Body::from("12345"))
            .await
            .unwrap();
        assert_eq!(up2.offset, 5);
        assert!(!up2.completed);
        let up3 = ws
            .patch_project_upload(pid, up.id, 5, axum::body::Body::from("67890"))
            .await
            .unwrap();
        assert!(up3.completed);

        let full = ws.project_file(pid, "bin/data.bin", None).await.unwrap();
        assert_eq!(collect_body(full.body, 1024).await.unwrap(), b"1234567890");
        assert!(ws.probe().await.unmounted.is_none());
    }
}
