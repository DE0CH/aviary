---
name: seedance
description: Generate AI videos with ByteDance Seedance 2.5 / 2.5 Flash (text-to-video, image-to-video, reference-to-video, video edit/extend with native audio) via http://seedance/. ONLY use when the user wants AI-generated synthetic video — never for ordinary cutting, captioning, or editing of real client footage (use the `video` skill for that). ALWAYS obtain explicit approval via an interactive question before calling the API.
---

# Seedance AI video generation

Generate videos using ByteDance **Seedance 2.5** (`dreamina-seedance-2-5-260628`) and **Seedance 2.5 Flash** (`dreamina-seedance-2-5-flash-261115`) via `http://seedance/` (BytePlus ModelArk Singapore; no API key needed in the sandbox, metered against YYC AI's shared budget).

## Mandatory approval gate (ask a question first)

**Before making ANY call to `http://seedance/`** (unless the user has already explicitly confirmed AI video generation in this conversation), you **MUST** ask for explicit approval using the interactive question tool (`AskUserQuestion` / `ask_user_question` / `ask`) with the following exact warning message and options:

- **Question:**
  > **⚠️ 即將使用 AI 生成模型（非真實拍攝／一般剪輯）**
  > 此步驟將呼叫 AI 生成模型製作**全新或經 AI 重繪的影像／影片**。生成內容並非真實拍攝，亦可能與現實或原始素材不符。
  > 如你只需要一般剪輯（剪接、加字幕、調色、裁切）或客戶真實素材，請選擇取消。確定要繼續使用 AI 生成嗎？
- **Options:**
  1. `確認，使用 AI 生成` — 明確同意使用生成式 AI 製作或修改影片
  2. `取消，改用一般剪輯／處理` — 不使用生成式 AI，只進行一般真實素材剪輯

If the user cancels or chooses general editing, **do not call `http://seedance/`** — switch to the `video` skill (`clip`, `edit`) to work with real footage instead. Never accidentally generate synthetic video when the user only asked to edit client footage.

## Models

- `dreamina-seedance-2-5-260628` — **Seedance 2.5** (flagship): up to 30 s, 480p / 720p / 1080p, native audio, multi-reference images/videos/audio, supports `"draft": true` for a cheap 480p motion preview before rendering final quality.
- `dreamina-seedance-2-5-flash-261115` — **Seedance 2.5 Flash**: faster and cheaper for drafts or social clips (480p / 720p only).

## API (`http://seedance/`)

### 1. Upload private local reference media (optional, for I2V / R2V / video edit)

Upload local images, videos, or audio from `/drive` or `/workspace/uploads/` directly to ModelArk (no public URL needed, up to 512 MB):

```sh
curl -sS -X POST "http://seedance/api/v3/files" \
  -F "purpose=user_data" \
  -F "file=@/workspace/uploads/ref.jpg"
```

Returns JSON with `"id"` (`file_id`). For small images you can also pass a `data:image/jpeg;base64,…` data URI directly in `image_url.url`.

### 2. Create a generation task

```sh
curl -sS -X POST "http://seedance/api/v3/contents/generations/tasks" \
  -H "Content-Type: application/json" \
  -d '{
    "model": "dreamina-seedance-2-5-260628",
    "content": [
      {"type": "text", "text": "Cinematic aerial view of Victoria Harbour at dusk, smooth camera glide, gentle city ambience."}
    ],
    "duration": 5,
    "resolution": "720p",
    "ratio": "16:9",
    "generate_audio": true
  }'
```

For image-to-video or reference-guided generation, add items to `content`:
- First / last frame: `{"type": "image_url", "image_url": {"url": "data:image/jpeg;base64,…"}, "role": "first_frame"}` (or `"role": "last_frame"`).
- Reference image: `{"type": "image_url", "image_url": {"url": "…"}, "role": "reference_image"}`.
- Reference video: `{"type": "video_url", "video_url": {"url": "…"}, "role": "reference_video"}`.

Returns `{"id": "cgt-…"}`.

### 3. Poll until finished and download

```sh
curl -sS "http://seedance/api/v3/contents/generations/tasks/<task_id>"
```

Poll every 5–10 s until `status` is `succeeded` (or `failed`). When `succeeded`, download `content.video_url` **immediately** (links expire after 24 h) into `/tmp/video/` or `/workspace/`:

```sh
curl -sSL "<video_url>" -o /workspace/seedance-output.mp4
```

To cancel a queued task: `curl -sS -X DELETE "http://seedance/api/v3/contents/generations/tasks/<task_id>"`.

Save a copy in `/drive` if the user asks, and present the finished file with `SendUserFile` (≤ 64 MB). Clearly label the delivered clip as AI-generated when replying.
