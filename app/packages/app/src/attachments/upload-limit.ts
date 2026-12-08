/** Largest single-shot file sent through `client.uploadFile` / terminal paste. */
export const FILE_UPLOAD_MAX_BYTES = 50 * 1024 * 1024;

/** Largest chat attachment accepted by the resumable tus upload backend (500 GiB, matching magpie UPLOAD_SESSION_MAX_BYTES). */
export const CHAT_FILE_UPLOAD_MAX_BYTES = 500 * 1024 * 1024 * 1024;
export const CHAT_FILE_UPLOAD_MAX_LABEL = "500GB";

/** Chat files larger than this stream in 50 MiB tus chunks instead of single-shot POST. */
export const RESUMABLE_UPLOAD_MIN_BYTES = 5 * 1024 * 1024;
