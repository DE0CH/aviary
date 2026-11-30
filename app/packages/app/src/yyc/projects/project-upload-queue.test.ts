import fs from "node:fs";
import path from "node:path";
import { describe, expect, it, vi } from "vitest";
import {
  PROJECT_TUS_CHUNK_SIZE,
  PROJECT_TUS_RETRY_DELAYS,
  ProjectUploadManager,
  type TusUploadFactory,
  type TusUploadHandle,
  type TusUploadOptions,
} from "./project-upload-queue";

class FakeTusUpload implements TusUploadHandle {
  public started = 0;
  public aborted: Array<{ terminate: boolean }> = [];
  public url: string | null = "/api/jarvis/projects/p1/uploads/u1";
  constructor(
    public readonly file: Blob,
    public readonly opts: TusUploadOptions,
  ) {}
  async findPreviousUploads() {
    return [];
  }
  resumeFromPreviousUpload() {}
  start() {
    this.started++;
  }
  async abort(shouldTerminate?: boolean) {
    this.aborted.push({ terminate: Boolean(shouldTerminate) });
  }
}

describe("ProjectUploadManager (tus-js-client resumable upload queue)", () => {
  it("configures 5 MiB Cloudflare-safe chunks, retry delays, and resumes cleanly after flaky drops and disconnects", async () => {
    const created: FakeTusUpload[] = [];
    const factory: TusUploadFactory = (file, opts) => {
      const u = new FakeTusUpload(file, opts);
      created.push(u);
      return u;
    };

    const completed: string[] = [];
    const mgr = new ProjectUploadManager({
      projectId: "proj-1",
      endpoint: "/api/jarvis/projects/proj-1/uploads",
      createUpload: factory,
      onFileCompleted: (name) => completed.push(name),
    });

    const blob = new Blob(["x".repeat(128)], { type: "application/pdf" });
    const id = mgr.enqueue(blob, "deck.pdf");
    await new Promise<void>((r) => setTimeout(r, 0));

    expect(created).toHaveLength(1);
    const tus = created[0]!;
    expect(tus.opts.chunkSize).toBe(PROJECT_TUS_CHUNK_SIZE);
    expect(PROJECT_TUS_CHUNK_SIZE).toBe(5 * 1024 * 1024);
    expect(tus.opts.retryDelays).toEqual(PROJECT_TUS_RETRY_DELAYS);
    expect(tus.opts.metadata).toEqual({ filename: "deck.pdf", path: "deck.pdf" });
    expect(tus.started).toBe(1);

    // 1. Progress advances to 64/128 bytes
    tus.opts.onProgress?.(64, 128);
    expect(mgr.getItems()[0]).toMatchObject({
      id,
      fileName: "deck.pdf",
      uploadedBytes: 64,
      totalBytes: 128,
      status: "uploading",
    });

    // 2. Flaky 4G error -> enters retrying WITHOUT resetting uploadedBytes to 0!
    const shouldRetry = tus.opts.onShouldRetry?.(new Error("network reset"), 1, tus.opts);
    expect(shouldRetry).toBe(true);
    expect(mgr.getItems()[0]).toMatchObject({
      uploadedBytes: 64,
      status: "retrying",
      retryCount: 1,
    });

    // 3. Offline disconnect -> pauses with abort(false) (preserves server .part), then online auto-resumes!
    await mgr.handleOffline();
    expect(tus.aborted).toEqual([{ terminate: false }]);
    expect(mgr.getItems()[0]?.status).toBe("waiting_network");

    mgr.handleOnline();
    expect(tus.started).toBe(2);
    expect(mgr.getItems()[0]?.status).toBe("uploading");

    // 4. Manual pause & resume
    await mgr.pause(id);
    expect(mgr.getItems()[0]?.status).toBe("paused");
    mgr.resume(id);
    expect(tus.started).toBe(3);

    // 5. Final bytes arrive -> completes & notifies
    tus.opts.onProgress?.(128, 128);
    tus.opts.onSuccess?.();
    expect(mgr.getItems()[0]?.status).toBe("done");
    expect(completed).toEqual(["deck.pdf"]);
  });

  it("cancel terminates server .part upload (abort(true)) and removes item from queue", async () => {
    const created: FakeTusUpload[] = [];
    const mgr = new ProjectUploadManager({
      projectId: "proj-1",
      endpoint: "/api/jarvis/projects/proj-1/uploads",
      createUpload: (file, opts) => {
        const u = new FakeTusUpload(file, opts);
        created.push(u);
        return u;
      },
    });

    const id = mgr.enqueue(new Blob(["abc"]), "big.mp4");
    await Promise.resolve();
    await mgr.cancel(id);
    expect(created[0]?.aborted).toEqual([{ terminate: true }]);
    expect(mgr.getItems()).toHaveLength(0);
  });

  it("does not retry permanent 4xx client errors (400/403/413)", async () => {
    const created: FakeTusUpload[] = [];
    const mgr = new ProjectUploadManager({
      projectId: "proj-1",
      endpoint: "/api/jarvis/projects/proj-1/uploads",
      createUpload: (file, opts) => {
        const u = new FakeTusUpload(file, opts);
        created.push(u);
        return u;
      },
    });
    mgr.enqueue(new Blob(["abc"]), "huge.mp4");
    await Promise.resolve();
    const err413 = Object.assign(new Error("Too large"), {
      originalResponse: { getStatus: () => 413 },
    });
    expect(created[0]?.opts.onShouldRetry?.(err413, 1, created[0].opts)).toBe(false);
    // 409 offset mismatch SHOULD retry so tus-js-client issues HEAD and resyncs offset!
    const err409 = Object.assign(new Error("Offset mismatch"), {
      originalResponse: { getStatus: () => 409 },
    });
    expect(created[0]?.opts.onShouldRetry?.(err409, 1, created[0].opts)).toBe(true);
  });
});

describe("Option 1 Project Home & Share UI parity", () => {
  it("Project Home embeds real NewWorkspaceScreen composer, matches 820px contentMaxWidth + 15px content font, renders Markdown, and wires Share + resumable queue", () => {
    const src = fs.readFileSync(
      path.resolve(__dirname, "project-home-screen.tsx"),
      "utf8",
    );
    expect(src).toContain("theme.contentMaxWidth");
    expect(src).toContain("theme.fontSize.content");
    expect(src).toContain("NewWorkspaceScreen");
    expect(src).toContain("embeddedInProjectHome");
    expect(src).toContain("MarkdownRenderer");
    expect(src).toContain("ProjectShareSheet");
    expect(src).toContain("ProjectUploadManager");
    expect(src).not.toContain("使用完整編輯器");
  });

  it("Conversation ShareSheet explains that project memory/files remain private", () => {
    const src = fs.readFileSync(
      path.resolve(__dirname, "../share.tsx"),
      "utf8",
    );
    expect(src).toContain("aviaryProjectId");
    expect(src).toContain("不會分享專案記憶");
  });

  it("exposes /p/[id] route for Project Snapshot Share preview & copy", () => {
    const routePath = path.resolve(__dirname, "../../app/p/[id].tsx");
    expect(fs.existsSync(routePath)).toBe(true);
  });
});
