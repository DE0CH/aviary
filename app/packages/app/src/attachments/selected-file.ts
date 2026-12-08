import { getFileExtension } from "@/attachments/file-types";
import { copyDesktopAttachmentFile } from "@/desktop/attachments/desktop-file-commands";
import { readDesktopFileBase64 } from "@/desktop/attachments/desktop-preview-url";

export interface SelectedFile {
  fileName: string;
  mimeType: string;
  /** Known byte length when available without reading the entire file into memory. */
  size?: number;
  /** Web File/Blob handle for zero-copy streaming chunked uploads. */
  blob?: Blob;
  /** Optional slice reader (`start` inclusive, `end` exclusive) for streaming native uploads. */
  readSlice?: (start: number, end: number) => Promise<Uint8Array>;
  readBytes(): Promise<Uint8Array>;
}

function base64ToUint8Array(base64: string): Uint8Array {
  const binaryString = atob(base64);
  const bytes = new Uint8Array(binaryString.length);
  for (let i = 0; i < binaryString.length; i++) {
    bytes[i] = binaryString.charCodeAt(i);
  }
  return bytes;
}

export async function readDesktopFileBytes(path: string): Promise<Uint8Array> {
  const { path: managedPath } = await copyDesktopAttachmentFile({
    attachmentId: crypto.randomUUID(),
    sourcePath: path,
    extension: getFileExtension(path) || null,
  });
  const base64 = await readDesktopFileBase64(managedPath);
  return base64ToUint8Array(base64);
}
