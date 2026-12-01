---
name: project-memory
description: Shared memory, instructions, files, and past-chat recall inside a YYC AI project (/project). Use whenever `/project` exists: saving or updating project memory (`MEMORY.md`), reading or saving shared project files, or searching earlier conversations in the same project.
---

# Project Memory & Shared Context (`/project`)

When `/project` exists, this conversation belongs to a personal project. Everything in `/project` is shared across every conversation inside this project (while `/workspace` is only for this single conversation and `/drive` is company-wide).

## Auto-loaded files

Both files are loaded into your context automatically at conversation start:

- **`/project/AGENTS.md`** — Standing instructions for the project (tone, rules, client background). Follow them in every turn. Edit `AGENTS.md` only when the user explicitly asks to change the project's standing instructions.
- **`/project/MEMORY.md`** — Living project memory across conversations (confirmed dates, venues, decisions, preferences, key contacts, pointers to files in `/project/`).

## Updating `/project/MEMORY.md`

Update `/project/MEMORY.md` automatically (without asking permission) whenever:
1. The user asks you to remember, note down, or forget something for this project.
2. A durable project fact, decision, deadline, venue, preference, or reusable deliverable in `/project/` is established or changed.
3. A shared project resource is created or changed — for example, a Telegram notification channel (`telegram` skill: record its handle, title, invite link, and purpose so sibling conversations and schedules in this project can reuse it).

Rules for `MEMORY.md`:
- Keep it concise, scannable bullet points in the user's language (usually Traditional Chinese, zh-HK).
- Update or replace outdated bullets in place instead of appending contradictions.
- Never store temporary scratch notes or one-off calculation steps in `MEMORY.md`.
- Write directly to `/project/MEMORY.md` (atomic write, UTF-8).

## Shared project files (`/project`)

- Read uploaded reference files directly from `/project/<filename>`.
- When you create a final deliverable the user will reuse across future chats in this project, save a copy in `/project/` (and still present it with `SendUserFile` / `send-file`).

## Searching past conversations in this project

When the user refers to something discussed in an earlier chat of this project that is not in `MEMORY.md`, call magpie's project recall endpoints directly through the proxy (no token needed):

1. **List other conversations in this project:**
   ```bash
   curl -sS http://magpie/v1/sandbox/project/conversations
   ```
2. **Search messages across other conversations in this project:**
   ```bash
   curl -sS -X POST http://magpie/v1/sandbox/project/search \
     -H 'content-type: application/json' \
     -d '{"q":"場地 會展","limit":10}'
   ```
   (Keyword search works directly; you may also pass `"embedding":{"model":"qwen/qwen3-embedding-8b","vector":[...]}` obtained from `POST http://model/v1/embeddings` for semantic search.)
3. **Read messages of a specific past conversation in this project:**
   ```bash
   curl -sS 'http://magpie/v1/sandbox/project/conversations/<conversation-id>/messages?after=0&limit=50'
   ```
