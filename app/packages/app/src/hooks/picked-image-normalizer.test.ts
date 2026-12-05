import { describe, expect, it } from "vitest";
import {
  normalizePickedImageAssetsWith,
  normalizePickedLibraryAssetsWith,
  type ExportPickedImageAsPng,
} from "./picked-image-normalizer";

function fakeExportAsPng(): {
  exportAsPng: ExportPickedImageAsPng;
  recordedUris: string[];
} {
  const recordedUris: string[] = [];
  return {
    exportAsPng: async (uri: string) => {
      recordedUris.push(uri);
      return "file:///cache/ImageManipulator/safe-picked.png";
    },
    recordedUris,
  };
}

describe("native image attachment picker", () => {
  it("preserves native picked JPEG and PNG attachment inputs", async () => {
    const { exportAsPng, recordedUris } = fakeExportAsPng();

    const result = await normalizePickedImageAssetsWith(
      [
        {
          uri: "file:///photos/IMG_0001.JPG",
          mimeType: "image/jpeg",
          fileName: "picked.jpeg",
        },
        {
          uri: "file:///photos/screenshot.png",
          mimeType: "image/png",
          fileName: "screenshot.png",
        },
      ],
      exportAsPng,
    );

    expect(result).toEqual([
      {
        source: { kind: "file_uri", uri: "file:///photos/IMG_0001.JPG" },
        mimeType: "image/jpeg",
        fileName: "picked.jpg",
      },
      {
        source: { kind: "file_uri", uri: "file:///photos/screenshot.png" },
        mimeType: "image/png",
        fileName: "screenshot.png",
      },
    ]);
    expect(recordedUris).toEqual([]);
  });

  it("uses explicit native MIME metadata before the URI extension", async () => {
    const { exportAsPng, recordedUris } = fakeExportAsPng();

    const result = await normalizePickedImageAssetsWith(
      [
        {
          uri: "file:///photos/screenshot.jpg",
          mimeType: "image/png",
          fileName: "screenshot.png",
        },
      ],
      exportAsPng,
    );

    expect(result).toEqual([
      {
        source: { kind: "file_uri", uri: "file:///photos/screenshot.jpg" },
        mimeType: "image/png",
        fileName: "screenshot.png",
      },
    ]);
    expect(recordedUris).toEqual([]);
  });

  it("turns a native picked HEIC-like asset into a PNG attachment input", async () => {
    const { exportAsPng, recordedUris } = fakeExportAsPng();

    const result = await normalizePickedImageAssetsWith(
      [
        {
          uri: "file:///photos/IMG_0001.HEIC",
          mimeType: "image/png",
          fileName: "picked.png",
        },
      ],
      exportAsPng,
    );

    expect(result).toEqual([
      {
        source: { kind: "file_uri", uri: "file:///cache/ImageManipulator/safe-picked.png" },
        mimeType: "image/png",
        fileName: "picked.png",
      },
    ]);
    expect(recordedUris).toEqual(["file:///photos/IMG_0001.HEIC"]);
  });

  it("routes picked library videos as file attachments without running ImageManipulator", async () => {
    const { exportAsPng, recordedUris } = fakeExportAsPng();
    const videoBytes = new Uint8Array([0, 0, 0, 24, 102, 116, 121, 112]);
    const readUris: string[] = [];

    const result = await normalizePickedLibraryAssetsWith(
      [
        {
          uri: "file:///photos/IMG_0001.JPG",
          type: "image",
          mimeType: "image/jpeg",
          fileName: "photo.jpg",
        },
        {
          uri: "file:///photos/RPReplay_Final.MOV",
          type: "video",
          mimeType: "video/quicktime",
          fileName: "RPReplay_Final.MOV",
        },
        {
          uri: "file:///photos/clip.mp4",
          mimeType: null,
          fileName: null,
        },
      ],
      {
        exportAsPng,
        readVideoBytes: async (asset) => {
          readUris.push(asset.uri);
          return videoBytes;
        },
      },
    );

    expect(recordedUris).toEqual([]);
    expect(result.images).toEqual([
      {
        source: { kind: "file_uri", uri: "file:///photos/IMG_0001.JPG" },
        mimeType: "image/jpeg",
        fileName: "photo.jpg",
      },
    ]);
    expect(result.files).toHaveLength(2);
    expect(result.files[0]?.fileName).toBe("RPReplay_Final.MOV");
    expect(result.files[0]?.mimeType).toBe("video/quicktime");
    expect(result.files[1]?.fileName).toBe("clip.mp4");
    expect(result.files[1]?.mimeType).toBe("video/mp4");
    expect(await result.files[0]?.readBytes()).toEqual(videoBytes);
    expect(readUris).toEqual(["file:///photos/RPReplay_Final.MOV"]);
  });
});
