//! Every numeric limit and timeout of magpie (magpie spec 17). Nothing else is configurable: there are no deployment
//! switches (magpie 1), so a limit is changed by changing this file.

use std::time::Duration;

/// List page (M1): at most, and the default.
pub const LIST_MAX: u32 = magpie_api::conversations::LIST_MAX;
/// Change page (M12): at most, and the default.
pub const CHANGES_MAX: u32 = magpie_api::changes::CHANGES_MAX;
/// Long-polls (timeline, changes, commands): the longest `waitMs` honoured.
pub const WAIT_MAX: Duration = Duration::from_secs(25);
/// A held long-poll re-queries this often even without a notification (magpie 14).
pub const REQUERY: Duration = Duration::from_secs(1);

/// Provisional title: this many characters (Unicode scalar values) of the first message, then `…`.
pub const PROVISIONAL_TITLE_CHARS: usize = 24;
/// Rename: 1-200 characters after trimming.
pub const RENAME_MAX_CHARS: usize = magpie_api::conversations::RENAME_MAX_CHARS;
/// `idempotencyKey` of a create: at most this many bytes (a bound for the unique index; the app's keys are short).
pub const IDEMPOTENCY_KEY_MAX: usize = 200;
/// Turn text: 1 MiB of UTF-8.
pub const TURN_TEXT_MAX_BYTES: usize = magpie_api::turns::TURN_TEXT_MAX_BYTES;
/// Attachments per turn: images and files, each.
pub const ATTACHMENTS_MAX: usize = 10;

/// Recently deleted: purged this long after the soft delete.
pub const RECENTLY_DELETED: Duration = Duration::from_hours(30 * 24);
/// Change feed retention.
pub const CHANGES_RETENTION: Duration = Duration::from_hours(30 * 24);
/// Unattached uploads are deleted after this.
pub const UNATTACHED_UPLOAD: Duration = Duration::from_hours(24);
/// Incomplete or finished resumable upload sessions are cleaned up after this.
pub const UPLOAD_SESSION_RETENTION: Duration = Duration::from_hours(24);
/// Minimum S3 multipart part size (5 MiB, S3 requirement for all non-final parts).
pub const UPLOAD_SESSION_PART_MIN: usize = 5 << 20;
/// Raw stored blobs larger than this stream straight from S3 instead of buffering in RAM / `moka` cache.
pub const STREAM_DIRECT_THRESHOLD: i64 = 64 << 20;
/// Acked commands, `cc_ops` and `report_ids` are kept this long.
pub const IDEMPOTENCY_RETENTION: Duration = Duration::from_hours(24);
/// Sent-file staging rows (phase 1 of a snapshot) are kept this long.
pub const SENT_STAGING_RETENTION: Duration = Duration::from_hours(1);
/// `moved` limbo entries expire after this (the moved-limbo match window).
pub const MOVED_LIMBO: Duration = Duration::from_mins(10);
/// A clone recorded in `pending_workspaces` whose creating transaction never ran is given up after this long.
pub const PENDING_WORKSPACE_EXPIRY: Duration = Duration::from_hours(1);

/// cc write body, bytes (16 MiB; the supervisor splits larger writes).
pub const CC_WRITE_MAX: usize = magpie_api::sandbox::CC_WRITE_MAX_BYTES;
/// A JSONL line, including a tail being built, bytes.
pub const CC_LINE_MAX: i64 = 64 << 20;
/// A byte file, bytes (magpie 17; a lines file is bounded by the quota, [`CC_QUOTA`]).
pub const CC_FILE_MAX: i64 = 256 << 20;
/// Claude Code state per conversation (`cc_bytes`).
pub const CC_QUOTA: i64 = 2 << 30;
/// Paths: at most this many bytes, components at most [`CC_COMPONENT_MAX`].
pub const CC_PATH_MAX: usize = 4096;
/// See [`CC_PATH_MAX`].
pub const CC_COMPONENT_MAX: usize = 255;
/// Byte files are stored in pages of this many bytes.
pub const CC_PAGE: i64 = 256 * 1024;
/// Blob staging total: past it, cc writes that add a blob answer 503 until the uploader drains it.
pub const STAGING_MAX: i64 = 2 << 30;
/// Limbo of a truncate is retracted after the file has had no operation for this long (or at the turn's end).
pub const LIMBO_QUIET: Duration = Duration::from_secs(10);
/// The limbo sweeper runs this often.
pub const LIMBO_SWEEP_EVERY: Duration = Duration::from_secs(2);
/// The lease's question to hermit (no wait): its timeout.
pub const LEASE_HERMIT_TIMEOUT: Duration = Duration::from_secs(2);
/// One in this many reconstructed lines has its sha256 checked in a release build (every line in a debug build).
pub const CC_SHA_SAMPLE: u64 = 1000;
/// A byte file is read and streamed this many bytes at a time (16 pages): a whole file of up to [`CC_FILE_MAX`] read
/// in one statement was alive three times over (its rows, its pages, the answer), outside every memory budget.
pub const CC_BYTES_SLICE: i64 = 4 << 20;
/// A file read streams lines in batches of this many, and of at most [`CC_READ_BATCH_BYTES`].
pub const CC_READ_BATCH: i64 = 256;
/// …and of lines totalling at most this many bytes as the file holds them (their blobs put back), a batch's first line
/// whatever its size. Cut by count alone, a batch of image lines (up to [`CC_LINE_MAX`] each) had its blobs and its
/// spliced copy alive together, outside the budgets: three reads of a 384 MiB transcript peaked at 3.7 GiB.
pub const CC_READ_BATCH_BYTES: i64 = 8 << 20;
/// Blobs fetched from the bucket at a time by one request (a read batch, a write's [`crate::error::Error::NeedBlobs`];
/// magpie 6.11).
pub const BLOB_FETCH_CONCURRENCY: usize = 16;
/// Batches of a streamed file read made ahead of the one being sent (magpie 6.11: the next batch's blobs are fetched
/// while the current one streams).
pub const CC_READ_AHEAD: usize = 2;
/// A read that answers at once is made again at most this many times when the file changed under it (6.11).
pub const CC_READ_RETRIES: u32 = 3;

/// The job leader lock is retried this often by the replicas that do not hold it (magpie 15).
pub const LEADER_RETRY: Duration = Duration::from_secs(10);
/// The purge job: how often, and how many conversations per pass.
pub const PURGE_EVERY: Duration = Duration::from_mins(10);
/// See [`PURGE_EVERY`].
pub const PURGE_BATCH: i64 = 20;
/// The outbox: how often due items are tried, and how many per pass.
pub const OUTBOX_EVERY: Duration = Duration::from_secs(5);
/// See [`OUTBOX_EVERY`].
pub const OUTBOX_BATCH: i64 = 50;
/// The outbox backoff: first retry after this, doubling to [`OUTBOX_BACKOFF_MAX`].
pub const OUTBOX_BACKOFF_FIRST: Duration = Duration::from_secs(5);
/// See [`OUTBOX_BACKOFF_FIRST`].
pub const OUTBOX_BACKOFF_MAX: Duration = Duration::from_hours(1);
/// An outbox item failing for this long logs an error (`outbox failing`) every [`OUTBOX_FAILING_LOG_EVERY`].
pub const OUTBOX_FAILING_AFTER: Duration = Duration::from_hours(24);
/// See [`OUTBOX_FAILING_AFTER`].
pub const OUTBOX_FAILING_LOG_EVERY: Duration = Duration::from_hours(1);
/// One hermit call of the outbox: overall timeout.
pub const OUTBOX_CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// The retention job: how often.
pub const RETENTION_EVERY: Duration = Duration::from_hours(1);
/// Retention deletes at most this many rows per statement, looping until nothing is due, so a pass after a long
/// pause (or the first after the import) never runs one statement past the statement timeout.
pub const RETENTION_BATCH: i64 = 5_000;

/// Postgres pool: request connections per replica (R11; plus one LISTEN and one leader connection).
pub const POOL_SIZE: usize = 12;
/// Per-statement timeout of the pool's connections.
pub const STATEMENT_TIMEOUT: Duration = Duration::from_secs(30);
/// A request that could not reach Postgres answers 503 `unavailable` with this `retry-after` (seconds).
pub const UNAVAILABLE_RETRY_AFTER_S: u64 = 1;

/// Request bodies, every route: the largest any route takes (an upload, 50 MiB, with headroom). Routes with a
/// smaller limit check their own (a cc write: 16 MiB; every JSON body: `magpie_api::server::JSON_BODY_MAX`, 8 MiB,
/// read and parsed outside the buffered-body budget below).
pub const BODY_MAX: usize = 64 << 20;
/// Drain: in-flight requests are given this long to finish (magpie 18.3).
pub const DRAIN_IN_FLIGHT: Duration = Duration::from_secs(30);

// Blobs, uploads, files and shares (magpie 5, 10-12, 17).

/// The bucket: overall timeout of one call.
pub const BUCKET_CALL_TIMEOUT: Duration = Duration::from_secs(60);
/// The blob read cache per replica, bytes (the blobs reads fetched; admission by frequency, `TinyLFU`, so often-read blobs stay).
pub const BLOB_CACHE_BYTES: u64 = 224 << 20;
/// The cache of blobs this replica's uploader stored lately, bytes (LRU: always admits), so a cc write that cuts a
/// line of a blob just out of staging answers while the bucket is unreachable (6.13). With [`BLOB_CACHE_BYTES`] it
/// is the 256 MiB the read cache had alone.
pub const RECENT_UPLOADS_BYTES: u64 = 32 << 20;
/// The largest blob kept in the recent-uploads cache ([`RECENT_UPLOADS_BYTES`]); a larger one is left to the bucket.
pub const RECENT_UPLOAD_MAX: usize = 4 << 20;
/// Image decodes at once per replica.
pub const DECODES: usize = 4;
/// The memory image decodes may hold at once per replica (each takes its estimate, `images::decode_memory`; one over
/// the whole budget answers 415). With the read cache ([`BLOB_CACHE_BYTES`]), the recent uploads
/// ([`RECENT_UPLOADS_BYTES`]) and the buffered bodies ([`BODY_MEMORY_BYTES`]) it keeps a replica inside its 1 GiB
/// (magpie 18.2): 384 + 224 + 32 + 256 MiB, and 128 MiB for the rest.
pub const DECODE_MEMORY_BYTES: u64 = 384 << 20;
/// The memory request bodies read whole (uploads, the sandbox's blob `PUT`s), the uploader's staged blobs, the cc
/// store's fetched blobs and blob reads being sent may hold at once per replica; a body waits for its share (its
/// `Content-Length`, else its route's limit) before it is read, a read for its blob's size before it fetches.
pub const BODY_MEMORY_BYTES: u64 = 256 << 20;
/// The part of [`BODY_MEMORY_BYTES`] blob reads being sent may hold at once (bytes the read cache could not answer,
/// and decoded copies): a read is sent at its client's pace, so reads never hold more than this and the rest is
/// always there for uploads, sandbox `PUT`s, the uploader and the cc store.
pub const READ_MEMORY_BYTES: u64 = 128 << 20;
/// How long a blob read waits for its share of [`READ_MEMORY_BYTES`] (and for a fetch of the same blob already in
/// flight) before it answers 503 `unavailable` with a `retry-after`.
pub const READ_WAIT: Duration = Duration::from_secs(20);
/// How long the cc store waits for its fetched blobs' share of [`BODY_MEMORY_BYTES`] before it answers 503.
pub const FETCH_WAIT: Duration = Duration::from_secs(30);
/// A blob response whose client takes no chunk for this long is cut off, and the memory it held given back.
pub const SEND_IDLE: Duration = Duration::from_secs(60);
/// A blob response is sent in chunks of this many bytes, each a copy, so a stalled send pins at most a few chunks
/// once it is cut off ([`SEND_IDLE`]).
pub const SEND_CHUNK: usize = 256 << 10;
/// An image decode over this many pixels answers 415 (40 megapixels).
pub const DECODE_MAX_PIXELS: u64 = 40_000_000;
/// Thumbnail: long edge, pixels.
pub const THUMB_EDGE: u32 = 512;
/// Display copy: long edge, pixels.
pub const DISPLAY_EDGE: u32 = 2_000;
/// The longest edge of an image the model takes as it is, pixels.
pub const MODEL_IMAGE_EDGE: u32 = 2_000;
/// The most bytes of an image the model takes as it is.
pub const MODEL_IMAGE_MAX_BYTES: usize = 3_932_160;
/// Thumbnails and display copies: WebP quality.
pub const WEBP_QUALITY: f32 = 80.0;
/// The uploader: how often each replica looks for staged blobs.
pub const UPLOAD_EVERY: Duration = Duration::from_secs(1);
/// The uploader: blobs in flight per replica.
pub const UPLOAD_IN_FLIGHT: usize = 4;
/// See [`UPLOAD_IN_FLIGHT`].
pub const UPLOAD_IN_FLIGHT_I64: i64 = 4;
/// The uploader: an item's claim (another replica takes it after this).
pub const UPLOAD_CLAIM: Duration = Duration::from_secs(120);
/// The uploader's backoff: first retry after this, doubling to [`UPLOAD_BACKOFF_MAX`].
pub const UPLOAD_BACKOFF_FIRST: Duration = Duration::from_secs(1);
/// See [`UPLOAD_BACKOFF_FIRST`].
pub const UPLOAD_BACKOFF_MAX: Duration = Duration::from_mins(5);
/// `blob upload failing` is logged at most this often per replica.
pub const UPLOAD_FAILING_LOG_EVERY: Duration = Duration::from_mins(10);
/// The blob GC: how often.
pub const BLOB_GC_EVERY: Duration = Duration::from_hours(1);
/// The blob GC: an unreferenced blob is freed only this long after its last reference.
pub const BLOB_GC_GRACE: Duration = Duration::from_hours(24);
/// The blob GC: how long it waits to take back a blob's lock it lost mid-delete, to re-verify the object.
pub const BLOB_REVERIFY_WAIT: Duration = Duration::from_mins(5);
/// The blob GC: candidates per query.
pub const BLOB_GC_BATCH: i64 = 500;
/// The bucket reconcile: how often.
pub const BUCKET_RECONCILE_EVERY: Duration = Duration::from_hours(7 * 24);
/// Turns (magpie 8.8): an admitted or preparing turn whose sandbox is not ready this long after admission fails
/// `sandbox.timeout`. A start in hermit's phase `approval` (it waits for its person's approval elsewhere) keeps the
/// deadline this far ahead: the wait is the person's, not the sandbox's.
pub const ADMIT_TIMEOUT: Duration = Duration::from_mins(15);
/// A turn whose sandboxes keep going away before its `start_turn` is acknowledged gets a fresh [`ADMIT_TIMEOUT`] at
/// each re-acquire, but never past this long after admission (then `sandbox.timeout`).
pub const ADMIT_TOTAL_MAX: Duration = Duration::from_mins(45);
/// The driver shows `sandbox.preparing` when no answer said ready this long after admission.
pub const PREPARING_AFTER: Duration = Duration::from_secs(1);
/// A starting turn whose `start_turn` is not acked this long after ready fails `sandbox.unreachable`.
pub const START_ACK_TIMEOUT: Duration = Duration::from_secs(120);
/// An acked `start_turn` (the `running` report in flight) gets this much more, each time.
pub const START_ACK_GRACE: Duration = Duration::from_secs(30);
/// A running turn's deadline: this long after the later of its last heartbeat and magpie's availability.
pub const HEARTBEAT_DEADLINE: Duration = Duration::from_secs(90);
/// A running turn silent this long while hermit still says alive fails `sandbox.unreachable`.
pub const SILENCE_MAX: Duration = Duration::from_mins(5);
/// hermit's `lastActiveAt` within this counts as alive for the watchdog.
pub const HERMIT_ALIVE_WITHIN: Duration = Duration::from_secs(90);
/// A stop not confirmed this long after it was asked for is forced (`stop.forced`).
pub const STOP_TIMEOUT: Duration = Duration::from_secs(30);
/// A driver's claim on a turn lasts this long and is renewed every [`DRIVER_RENEW`].
pub const DRIVER_CLAIM: Duration = Duration::from_secs(30);
/// See [`DRIVER_CLAIM`].
pub const DRIVER_RENEW: Duration = Duration::from_secs(10);
/// hermit's get-or-start (`PUT`): timeout per call.
pub const HERMIT_PUT_TIMEOUT: Duration = Duration::from_millis(2_500);
/// hermit's long-poll: `waitMs`, and the client timeout per call.
pub const HERMIT_WAIT_MS: u32 = 25_000;
/// See [`HERMIT_WAIT_MS`].
pub const HERMIT_WAIT_TIMEOUT: Duration = Duration::from_secs(35);
/// hermit's sandbox read without a wait (the watchdog, the feed's recovery): timeout per call.
pub const HERMIT_READ_TIMEOUT: Duration = Duration::from_millis(2_500);
/// The driver's retry after a hermit error: this long first, doubling to [`HERMIT_BACKOFF_MAX`].
pub const HERMIT_BACKOFF_FIRST: Duration = Duration::from_millis(500);
/// See [`HERMIT_BACKOFF_FIRST`].
pub const HERMIT_BACKOFF_MAX: Duration = Duration::from_secs(10);
/// The turn sweeper (lapsed claims, deadlines) and the availability tick run this often on every replica.
pub const SWEEP_EVERY: Duration = Duration::from_secs(5);
/// Turns the sweeper handles per pass.
pub const SWEEP_BATCH: i64 = 50;
/// The sweeper claims an expired turn for this long (its deadline moves there), so replicas split the work and a
/// replica that dies mid-pass leaves the turn to the next sweep.
pub const SWEEP_CLAIM: Duration = Duration::from_secs(15);
/// Running turns whose silence the sweeper checks with hermit at once (each call times out after
/// [`HERMIT_READ_TIMEOUT`]).
pub const SWEEP_HERMIT_CALLS: usize = 8;
/// An availability tick that finds the last one older than this starts a new available period (magpie 8.8).
pub const AVAILABILITY_GAP: Duration = Duration::from_secs(20);
/// hermit's sandbox-events feed: page size, `waitMs`, client timeout.
pub const FEED_LIMIT: u32 = 500;
/// See [`FEED_LIMIT`].
pub const FEED_WAIT_MS: u32 = 25_000;
/// See [`FEED_LIMIT`].
pub const FEED_TIMEOUT: Duration = Duration::from_secs(35);
/// The feed follower's pause after a failed call.
pub const FEED_RETRY: Duration = Duration::from_secs(2);
/// The title command: attempts per conversation, characters of the first message, `maxTokens`, the cleaned title.
pub const TITLE_ATTEMPTS: i16 = 3;
/// See [`TITLE_ATTEMPTS`].
pub const TITLE_PROMPT_CHARS: usize = 2_000;
/// See [`TITLE_ATTEMPTS`].
pub const TITLE_MAX_TOKENS: u32 = 100;
/// See [`TITLE_ATTEMPTS`].
pub const TITLE_MAX_CHARS: usize = 80;
/// An attached upload's workspace name: at most this many characters.
pub const WORKSPACE_NAME_MAX_CHARS: usize = 200;
