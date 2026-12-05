import { File as ExpoFile } from "expo-file-system";
import { ImageManipulator, SaveFormat } from "expo-image-manipulator";
import {
  normalizePickedImageAssetsWith,
  normalizePickedLibraryAssetsWith,
  type ExpoImagePickerAssetLike,
  type PickedImageAttachmentInput,
  type PickedLibraryMediaResult,
} from "./picked-image-normalizer";

export type {
  ExportPickedImageAsPng,
  ExpoImagePickerAssetLike,
  PickedImageAttachmentInput,
  PickedImageSource,
  PickedLibraryMediaResult,
} from "./picked-image-normalizer";

async function exportPickedImageAsPng(uri: string): Promise<string> {
  const context = ImageManipulator.manipulate(uri);
  let image: Awaited<ReturnType<typeof context.renderAsync>> | null = null;

  try {
    image = await context.renderAsync();
    const result = await image.saveAsync({
      format: SaveFormat.PNG,
    });
    return result.uri;
  } finally {
    image?.release();
    context.release();
  }
}

export async function normalizePickedImageAssets(
  assets: readonly ExpoImagePickerAssetLike[],
): Promise<PickedImageAttachmentInput[]> {
  return normalizePickedImageAssetsWith(assets, exportPickedImageAsPng);
}

export async function normalizePickedLibraryAssets(
  assets: readonly ExpoImagePickerAssetLike[],
): Promise<PickedLibraryMediaResult> {
  return normalizePickedLibraryAssetsWith(assets, {
    exportAsPng: exportPickedImageAsPng,
    readVideoBytes: (asset) => new ExpoFile(asset.uri).bytes(),
  });
}

export async function pickImagesWithDesktopDialog(
  _dialog?: unknown,
): Promise<PickedImageAttachmentInput[]> {
  throw new Error("Desktop dialog API is not available on native.");
}
