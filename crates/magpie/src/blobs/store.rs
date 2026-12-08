//! The bucket (magpie 5.2): one private S3-compatible bucket per deployment, path-style, any endpoint.
//!
//! ```text
//! blobs/<first 2 hex>/<sha256 hex>        the stored bytes
//! thumbs/<sha256 hex>-512.webp            image thumbnail (long edge 512 px), made on first request
//! display/<sha256 hex>-2000.webp          display copy (long edge <= 2000 px) of a non-upload image
//! ```
//!
//! Every object magpie writes is at most 64 MiB (an upload is at most 50 MiB, a sent file 64 MiB, a staged blob is
//! one extracted string of a line of at most 64 MiB), so one `PUT` carries each; magpie 5.2's multipart path for
//! larger objects has nothing to carry. A `PUT` of an existing key is harmless: the key is the content's hash.
//!
//! The bucket is never called inside a transaction (platform 4.3): callers commit first, or call before.

use std::time::Duration;

use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};
use aws_sdk_s3::error::SdkError;
use aws_sdk_s3::primitives::ByteStream;
use axum::body::Bytes;

use crate::limits;

/// Where the bucket is and how to sign in to it (`MAGPIE_S3_*`, magpie 18.2): bindings and credentials, no behaviour.
#[derive(Clone)]
pub struct BucketConfig {
    /// `MAGPIE_S3_ENDPOINT`.
    pub endpoint: String,
    /// `MAGPIE_S3_REGION`.
    pub region: String,
    /// `MAGPIE_S3_BUCKET`.
    pub bucket: String,
    /// `MAGPIE_S3_ACCESS_KEY_ID`.
    pub access_key_id: String,
    /// `MAGPIE_S3_SECRET_ACCESS_KEY`.
    pub secret_access_key: String,
}

impl std::fmt::Debug for BucketConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // never the credentials
        f.debug_struct("BucketConfig")
            .field("endpoint", &self.endpoint)
            .field("region", &self.region)
            .field("bucket", &self.bucket)
            .finish_non_exhaustive()
    }
}

/// A bucket call that failed.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// No such object.
    #[error("no such object")]
    NotFound,
    /// Requested byte range is out of bounds (`416`).
    #[error("range not satisfiable")]
    RangeNotSatisfiable,
    /// The bucket could not be reached or refused (retried by the caller).
    #[error("bucket: {0}")]
    Failed(String),
}

/// An object opened for streaming from the bucket (no full-object RAM buffer).
#[derive(Debug)]
pub struct StreamedObject {
    /// The byte stream from S3.
    pub body: ByteStream,
    /// `Content-Length` of the streamed slice (or full object).
    pub content_length: Option<u64>,
    /// `Content-Range` when S3 answered `206 Partial Content`.
    pub content_range: Option<String>,
    /// True when S3 answered `206 Partial Content`.
    pub is_partial: bool,
}

/// The bucket.
#[derive(Debug, Clone)]
#[allow(clippy::struct_field_names)]
pub struct Bucket {
    s3: aws_sdk_s3::Client,
    /// Streaming client without an overall operation timeout (connect + read timeouts only) so multi-GB downloads
    /// never abort at [`limits::BUCKET_CALL_TIMEOUT`].
    s3_stream: aws_sdk_s3::Client,
    bucket: String,
}

/// The key of a blob's stored bytes.
#[must_use]
pub fn blob_key(hex: &str) -> String {
    format!("blobs/{}/{hex}", &hex[..2.min(hex.len())])
}

/// The temporary staging key of an in-flight resumable upload session.
#[must_use]
pub fn upload_wip_key(id: uuid::Uuid) -> String {
    format!("uploads-wip/{id}")
}

/// The key of a blob's thumbnail.
#[must_use]
pub fn thumb_key(hex: &str) -> String {
    format!("thumbs/{hex}-{}.webp", limits::THUMB_EDGE)
}

/// The key of a blob's display copy.
#[must_use]
pub fn display_key(hex: &str) -> String {
    format!("display/{hex}-{}.webp", limits::DISPLAY_EDGE)
}

fn failed<E: std::error::Error + 'static, R: std::fmt::Debug>(e: &SdkError<E, R>) -> StoreError {
    StoreError::Failed(aws_sdk_s3::error::DisplayErrorContext(e).to_string())
}

fn status<E>(e: &SdkError<E, aws_sdk_s3::config::http::HttpResponse>) -> u16 {
    match e {
        SdkError::ServiceError(s) => s.raw().status().as_u16(),
        SdkError::ResponseError(r) => r.raw().status().as_u16(),
        _ => 0,
    }
}

impl Bucket {
    /// A client for `cfg`, on the workspace's rustls/ring HTTPS client (no request is made).
    #[must_use]
    pub fn new(cfg: &BucketConfig) -> Self {
        use aws_smithy_http_client::tls;
        let http = aws_smithy_http_client::Builder::new()
            .tls_provider(tls::Provider::Rustls(tls::rustls_provider::CryptoMode::Ring))
            .build_https();
        let conf = aws_sdk_s3::config::Builder::new()
            .behavior_version(BehaviorVersion::latest())
            .http_client(http.clone())
            .region(Region::new(cfg.region.clone()))
            .endpoint_url(cfg.endpoint.clone())
            .credentials_provider(Credentials::new(
                cfg.access_key_id.clone(),
                cfg.secret_access_key.clone(),
                None,
                None,
                "magpie",
            ))
            .force_path_style(true)
            .retry_config(aws_sdk_s3::config::retry::RetryConfig::standard().with_max_attempts(2))
            .timeout_config(
                aws_sdk_s3::config::timeout::TimeoutConfig::builder()
                    .connect_timeout(Duration::from_secs(5))
                    .operation_timeout(limits::BUCKET_CALL_TIMEOUT)
                    .build(),
            )
            .build();
        let stream_conf = aws_sdk_s3::config::Builder::new()
            .behavior_version(BehaviorVersion::latest())
            .http_client(http)
            .region(Region::new(cfg.region.clone()))
            .endpoint_url(cfg.endpoint.clone())
            .credentials_provider(Credentials::new(
                cfg.access_key_id.clone(),
                cfg.secret_access_key.clone(),
                None,
                None,
                "magpie",
            ))
            .force_path_style(true)
            .retry_config(aws_sdk_s3::config::retry::RetryConfig::standard().with_max_attempts(2))
            .timeout_config(
                aws_sdk_s3::config::timeout::TimeoutConfig::builder()
                    .connect_timeout(Duration::from_secs(5))
                    .read_timeout(limits::SEND_IDLE)
                    .build(),
            )
            .build();
        Self {
            s3: aws_sdk_s3::Client::from_conf(conf),
            s3_stream: aws_sdk_s3::Client::from_conf(stream_conf),
            bucket: cfg.bucket.clone(),
        }
    }

    /// Stores `bytes` at `key`.
    ///
    /// # Errors
    /// [`StoreError::Failed`].
    pub async fn put(&self, key: &str, bytes: Bytes, content_type: Option<&str>) -> Result<(), StoreError> {
        let mut req = self
            .s3
            .put_object()
            .bucket(&self.bucket)
            .key(key)
            .body(ByteStream::from(bytes));
        if let Some(ct) = content_type {
            req = req.content_type(ct);
        }
        req.send().await.map(|_| ()).map_err(|e| failed(&e))
    }

    /// The object at `key`.
    ///
    /// # Errors
    /// [`StoreError::NotFound`], [`StoreError::Failed`].
    pub async fn get(&self, key: &str) -> Result<Bytes, StoreError> {
        let out = self
            .s3
            .get_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
            .map_err(|e| {
                if status(&e) == 404 {
                    StoreError::NotFound
                } else {
                    failed(&e)
                }
            })?;
        // one buffer of the object's length, filled chunk by chunk: collecting the chunks and joining them would hold
        // the object twice while it is read
        let len = out.content_length().and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
        let mut buf = Vec::with_capacity(len);
        let mut body = out.body;
        while let Some(chunk) = body
            .try_next()
            .await
            .map_err(|e| StoreError::Failed(format!("reading the body: {e}")))?
        {
            buf.extend_from_slice(&chunk);
        }
        Ok(Bytes::from(buf))
    }

    /// Streams the object at `key` directly from S3 (optional HTTP `Range` header), without buffering it in memory.
    ///
    /// # Errors
    /// [`StoreError::NotFound`], [`StoreError::RangeNotSatisfiable`], [`StoreError::Failed`].
    pub async fn get_stream(&self, key: &str, range: Option<&str>) -> Result<StreamedObject, StoreError> {
        let mut req = self.s3_stream.get_object().bucket(&self.bucket).key(key);
        if let Some(r) = range {
            req = req.range(r);
        }
        let out = req.send().await.map_err(|e| match status(&e) {
            404 => StoreError::NotFound,
            416 => StoreError::RangeNotSatisfiable,
            _ => failed(&e),
        })?;
        let content_length = out.content_length().and_then(|n| u64::try_from(n).ok());
        let content_range = out.content_range().map(str::to_owned);
        let is_partial = content_range.is_some();
        Ok(StreamedObject {
            body: out.body,
            content_length,
            content_range,
            is_partial,
        })
    }

    /// Starts an S3 multipart upload at `key`, returning the S3 upload id.
    ///
    /// # Errors
    /// [`StoreError::Failed`].
    pub async fn create_multipart(&self, key: &str, content_type: Option<&str>) -> Result<String, StoreError> {
        let mut req = self.s3.create_multipart_upload().bucket(&self.bucket).key(key);
        if let Some(ct) = content_type {
            req = req.content_type(ct);
        }
        let out = req.send().await.map_err(|e| failed(&e))?;
        out.upload_id()
            .map(str::to_owned)
            .ok_or_else(|| StoreError::Failed("create_multipart_upload returned no upload_id".into()))
    }

    /// Uploads one part (`part_number` 1..=10000) of an S3 multipart upload; returns its `ETag`.
    ///
    /// # Errors
    /// [`StoreError::Failed`].
    pub async fn upload_part(
        &self,
        key: &str,
        upload_id: &str,
        part_number: i32,
        bytes: Bytes,
    ) -> Result<String, StoreError> {
        let out = self
            .s3
            .upload_part()
            .bucket(&self.bucket)
            .key(key)
            .upload_id(upload_id)
            .part_number(part_number)
            .body(ByteStream::from(bytes))
            .send()
            .await
            .map_err(|e| failed(&e))?;
        out.e_tag()
            .map(str::to_owned)
            .ok_or_else(|| StoreError::Failed("upload_part returned no etag".into()))
    }

    /// Completes an S3 multipart upload from its ordered `(part_number, etag)` list.
    ///
    /// # Errors
    /// [`StoreError::Failed`].
    pub async fn complete_multipart(
        &self,
        key: &str,
        upload_id: &str,
        parts: &[(i32, String)],
    ) -> Result<(), StoreError> {
        use aws_sdk_s3::types::{CompletedMultipartUpload, CompletedPart};
        let completed: Vec<CompletedPart> = parts
            .iter()
            .map(|(n, etag)| CompletedPart::builder().part_number(*n).e_tag(etag).build())
            .collect();
        self.s3
            .complete_multipart_upload()
            .bucket(&self.bucket)
            .key(key)
            .upload_id(upload_id)
            .multipart_upload(CompletedMultipartUpload::builder().set_parts(Some(completed)).build())
            .send()
            .await
            .map(|_| ())
            .map_err(|e| failed(&e))
    }

    /// Aborts an S3 multipart upload (best-effort; missing upload is fine).
    ///
    /// # Errors
    /// [`StoreError::Failed`].
    pub async fn abort_multipart(&self, key: &str, upload_id: &str) -> Result<(), StoreError> {
        match self
            .s3
            .abort_multipart_upload()
            .bucket(&self.bucket)
            .key(key)
            .upload_id(upload_id)
            .send()
            .await
        {
            Ok(_) => Ok(()),
            Err(e) if status(&e) == 404 => Ok(()),
            Err(e) => Err(failed(&e)),
        }
    }

    /// Server-side copies `src_key` to `dst_key` inside the bucket (`CopyObject` up to 4 GiB, multipart
    /// `UploadPartCopy` in 1 GiB ranges above that, so arbitrarily large blobs copy with zero pod bandwidth).
    ///
    /// # Errors
    /// [`StoreError::Failed`].
    pub async fn copy_object(&self, src_key: &str, dst_key: &str, size: u64) -> Result<(), StoreError> {
        const SINGLE_COPY_MAX: u64 = 4 << 30;
        const COPY_PART_BYTES: u64 = 1 << 30;
        let source = format!("{}/{src_key}", self.bucket);
        if size <= SINGLE_COPY_MAX {
            self.s3
                .copy_object()
                .bucket(&self.bucket)
                .key(dst_key)
                .copy_source(&source)
                .send()
                .await
                .map(|_| ())
                .map_err(|e| failed(&e))?;
            return Ok(());
        }
        let upload_id = self.create_multipart(dst_key, None).await?;
        let mut parts: Vec<(i32, String)> = Vec::new();
        let mut start: u64 = 0;
        let mut part_no: i32 = 1;
        while start < size {
            let end = (start + COPY_PART_BYTES - 1).min(size - 1);
            let res = self
                .s3
                .upload_part_copy()
                .bucket(&self.bucket)
                .key(dst_key)
                .upload_id(&upload_id)
                .part_number(part_no)
                .copy_source(&source)
                .copy_source_range(format!("bytes={start}-{end}"))
                .send()
                .await;
            let etag = match res {
                Ok(out) => out
                    .copy_part_result()
                    .and_then(|r| r.e_tag())
                    .map(str::to_owned)
                    .ok_or_else(|| StoreError::Failed("upload_part_copy returned no etag".into())),
                Err(e) => Err(failed(&e)),
            };
            match etag {
                Ok(e) => parts.push((part_no, e)),
                Err(e) => {
                    let _ = self.abort_multipart(dst_key, &upload_id).await;
                    return Err(e);
                }
            }
            start = end + 1;
            part_no += 1;
        }
        if let Err(e) = self.complete_multipart(dst_key, &upload_id, &parts).await {
            let _ = self.abort_multipart(dst_key, &upload_id).await;
            return Err(e);
        }
        Ok(())
    }

    /// Whether an object is at `key` (`HEAD`).
    ///
    /// # Errors
    /// [`StoreError::Failed`].
    pub async fn exists(&self, key: &str) -> Result<bool, StoreError> {
        match self.s3.head_object().bucket(&self.bucket).key(key).send().await {
            Ok(_) => Ok(true),
            Err(e) if status(&e) == 404 => Ok(false),
            Err(e) => Err(failed(&e)),
        }
    }

    /// Deletes the object at `key` (absent is fine).
    ///
    /// # Errors
    /// [`StoreError::Failed`].
    pub async fn delete(&self, key: &str) -> Result<(), StoreError> {
        match self.s3.delete_object().bucket(&self.bucket).key(key).send().await {
            Ok(_) => Ok(()),
            Err(e) if status(&e) == 404 => Ok(()),
            Err(e) => Err(failed(&e)),
        }
    }

    /// One page of the objects under `prefix`: `(key, last modified)` and the token of the next page.
    ///
    /// # Errors
    /// [`StoreError::Failed`].
    pub async fn list(
        &self,
        prefix: &str,
        token: Option<String>,
    ) -> Result<(Vec<(String, Option<time::OffsetDateTime>)>, Option<String>), StoreError> {
        let out = self
            .s3
            .list_objects_v2()
            .bucket(&self.bucket)
            .prefix(prefix)
            .set_continuation_token(token)
            .send()
            .await
            .map_err(|e| failed(&e))?;
        let items = out
            .contents()
            .iter()
            .filter_map(|o| {
                let key = o.key()?.to_owned();
                let at = o
                    .last_modified()
                    .and_then(|d| time::OffsetDateTime::from_unix_timestamp(d.secs()).ok());
                Some((key, at))
            })
            .collect();
        let next = if out.is_truncated() == Some(true) {
            out.next_continuation_token().map(str::to_owned)
        } else {
            None
        };
        Ok((items, next))
    }

    /// Creates the bucket (tests: each makes its own).
    ///
    /// # Errors
    /// [`StoreError::Failed`].
    pub async fn create(&self) -> Result<(), StoreError> {
        self.s3
            .create_bucket()
            .bucket(&self.bucket)
            .send()
            .await
            .map(|_| ())
            .map_err(|e| failed(&e))
    }
}
