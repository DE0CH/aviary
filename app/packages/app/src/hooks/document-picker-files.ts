import * as DocumentPicker from "expo-document-picker";
import { File, FileMode } from "expo-file-system";
import { getMimeTypeFromPath } from "@/attachments/file-types";
import type { SelectedFile } from "@/attachments/selected-file";

/** Native: the system document picker. The web build uses a file input instead (document-picker-files.web.ts). */
export async function pickFilesWithDocumentPicker(): Promise<SelectedFile[] | null> {
  const result = await DocumentPicker.getDocumentAsync({
    multiple: true,
    copyToCacheDirectory: true,
  });

  if (result.canceled || result.assets.length === 0) {
    return null;
  }

  return result.assets.map((asset) => {
    const file = new File(asset.uri);
    const size =
      typeof asset.size === "number" && Number.isFinite(asset.size)
        ? asset.size
        : file.size > 0
          ? file.size
          : undefined;
    return {
      fileName: asset.name,
      mimeType: asset.mimeType ?? getMimeTypeFromPath(asset.name),
      ...(size !== undefined ? { size } : {}),
      readSlice: async (start: number, end: number) => {
        const handle = file.open(FileMode.ReadOnly);
        try {
          handle.offset = start;
          return handle.readBytes(Math.max(0, end - start));
        } finally {
          handle.close();
        }
      },
      readBytes: () => file.bytes(),
    };
  });
}
