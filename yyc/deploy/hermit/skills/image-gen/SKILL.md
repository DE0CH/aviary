---
name: image-gen
description: Generate or edit images with Google Nano Banana 3 (text-to-image, image-to-image, regional/object editing, multi-reference styling, transparent/layered visuals) via http://image/. ONLY use when the user wants AI-generated or AI-edited imagery — never for factual charts/diagrams (use matplotlib/HTML) or ordinary cropping/resizing. ALWAYS obtain explicit approval via an interactive question before calling the API.
---

# AI image generation & editing (Nano Banana 3)

Generate and edit images with **Google Nano Banana 3** (`gemini-nano-banana-3`, Vertex AI) via `http://image/` (no API key needed in the sandbox, ZDR on YYC's Vertex AI project, metered against YYC AI's shared budget: ~USD 0.034 at 1K, ~USD 0.050 at 2K, ~USD 0.113 at 4K).

## Mandatory approval gate (ask a question first)

**Before making ANY call to `http://image/`** (unless the user has already explicitly confirmed AI image generation/editing in this conversation), you **MUST** ask for explicit approval using the interactive question tool (`AskUserQuestion` / `ask_user_question` / `ask`) with the following exact warning message and options:

- **Question:**
  > **⚠️ 即將使用 AI 生成模型（非真實拍攝／一般剪輯）**
  > 此步驟將呼叫 AI 生成模型製作**全新或經 AI 重繪的影像／影片**。生成內容並非真實拍攝，亦可能與現實或原始素材不符。
  > 如你只需要一般剪輯（剪接、加字幕、調色、裁切）或客戶真實素材，請選擇取消。確定要繼續使用 AI 生成嗎？
- **Options:**
  1. `確認，使用 AI 生成` — 明確同意使用生成式 AI 製作或修改影像
  2. `取消，改用一般剪輯／處理` — 不使用生成式 AI，只進行一般真實素材修圖或處理

If the user cancels, **do not call `http://image/`** — use standard non-generative tools (Pillow, ImageMagick, matplotlib, HTML/WeasyPrint) instead.

## API (`http://image/`)

Endpoint: `POST http://image/models/gemini-nano-banana-3:generateContent`

### Text-to-image

```python
import base64, json, urllib.request

payload = {
    "contents": [{"role": "user", "parts": [{"text": "Clean minimalist editorial illustration of Hong Kong skyline in navy and gold."}]}],
    "generationConfig": {
        "responseModalities": ["TEXT", "IMAGE"],
        "imageConfig": {"aspectRatio": "16:9", "imageSize": "1K"},  # 1K, 2K, or 4K
    },
}
req = urllib.request.Request(
    "http://image/models/gemini-nano-banana-3:generateContent",
    data=json.dumps(payload).encode(),
    headers={"Content-Type": "application/json"},
)
with urllib.request.urlopen(req, timeout=180) as r:
    resp = json.loads(r.read())

for i, part in enumerate(resp["candidates"][0]["content"]["parts"]):
    if "inlineData" in part:
        ext = "png" if "png" in part["inlineData"]["mimeType"] else "jpg"
        out = f"/workspace/generated-{i}.{ext}"
        with open(out, "wb") as f:
            f.write(base64.b64decode(part["inlineData"]["data"]))
```

### Image-to-image / editing / multi-reference

Include one or more input images as `inlineData` parts alongside the editing instruction:

```python
with open("/workspace/uploads/source.jpg", "rb") as f:
    img_b64 = base64.b64encode(f.read()).decode()

payload = {
    "contents": [{
        "role": "user",
        "parts": [
            {"inlineData": {"mimeType": "image/jpeg", "data": img_b64}},
            {"text": "Replace the background with a bright modern conference room while keeping the subject unchanged."},
        ],
    }],
    "generationConfig": {
        "responseModalities": ["TEXT", "IMAGE"],
        "imageConfig": {"aspectRatio": "16:9", "imageSize": "2K"},
    },
}
```

Inspect every generated image before sending it (check text spelling, especially Traditional Chinese, and visual artifacts). Save a copy in `/drive` if asked, and present the result with `SendUserFile`. Clearly note in your reply that the image was AI-generated/edited.
