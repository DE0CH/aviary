// The model route's request body rewrite (docs/CHAT.md, "egress"): zero data retention forced into `provider` and the
// thinking level applied, as the body streams through. A Claude Code request carries the whole conversation (images as
// base64 included) and reaches tens of MB, so egress never holds it: one strict scanner validates the JSON byte by
// byte across chunks and passes every top-level member on as it arrives, except the few small ones the rewrite
// decides on (`model`, `provider`, `thinking`, `reasoning`, `output_config`), which are held and written last, before the closing
// brace. A request costs a few KB of memory whatever its size.
import type { Modality, ModelPlan } from "../common/config.ts";

/** Non-text modalities that may be stripped when the target model does not support them. */
const MEDIA_MODALITIES: readonly Modality[] = ["image", "video", "audio", "file"];

function deniedFor(plan: ModelPlan | undefined, model: unknown): Set<Modality> {
  if (typeof model !== "string") return new Set();
  const allowed = entryOf(plan, model)?.modalities;
  if (!allowed?.length) return new Set();
  const allowSet = new Set<string>(allowed);
  const out = new Set<Modality>();
  for (const m of MEDIA_MODALITIES) if (!allowSet.has(m)) out.add(m);
  return out;
}

function modalityOfPartType(t: string): Modality | null {
  switch (t) {
    case "image_url":
    case "image":
      return "image";
    case "video_url":
    case "video":
      return "video";
    case "input_audio":
    case "audio":
      return "audio";
    case "file":
    case "document":
      return "file";
    default:
      return null;
  }
}

function modalityOfPartKey(k: string): Modality | null {
  switch (k) {
    case "image_url":
      return "image";
    case "video_url":
      return "video";
    case "input_audio":
      return "audio";
    case "file":
      return "file";
    default:
      return null;
  }
}

function omittedPartBuffer(mod: Modality): Buffer {
  return Buffer.from(
    JSON.stringify({
      type: "text",
      text: `[${mod} omitted — model does not support ${mod} input]`,
    }),
  );
}

/** OpenRouter provider options every model request carries (docs: guides/features/zdr "Per-Request ZDR Enforcement",
 * guides/routing/provider-selection): only Zero Data Retention endpoints, none that collect data. Set over whatever the
 * caller sent, so `zdr: false` or `data_collection: "deny"` in a request can't loosen it. */
export const FORCED_PROVIDER = { zdr: true, data_collection: "deny" } as const;

/** The API a model request speaks: Anthropic's Messages (Claude Code) or OpenAI chat completions (Qwen Code). They
 * name the thinking level differently, and OpenRouter reads each API's own members only. */
export type ModelApi = "messages" | "chat";

/** The body is not exactly one valid JSON object (RFC 8259, UTF-8), or its held members are too large. */
export class InvalidBody extends Error {}

/** The top-level members held back and written last (every occurrence is dropped where it stood; the last wins, as
 * JSON.parse resolves duplicates). */
const HELD = new Set(["model", "provider", "thinking", "reasoning", "reasoning_effort", "output_config", "stream", "extra_body"]);
/** Bytes of held members at most: they are a model id and small option objects. */
export const HELD_MAX = 1024 * 1024;
/** Keys longer than this (in bytes, escapes included) are never decoded: none of the keys looked at comes close. */
const KEY_DECODE_MAX = 256;


// scanner states
const START = 0, OBJ_FIRST = 1, KEY = 2, COLON = 3, VALUE = 4, ARR_FIRST = 5, AFTER = 6, STR = 7, ESC = 8, HEX = 9, UTF8 = 10;
const N_MINUS = 11, N_ZERO = 12, N_INT = 13, N_DOT = 14, N_FRAC = 15, N_E = 16, N_ESIGN = 17, N_EXP = 18, LIT = 19, END = 20;
// what the bytes being scanned are kept for
const CAP_NONE = 0, CAP_KEY = 1, CAP_PASS = 2, CAP_HOLD = 3, CAP_SUB = 4, CAP_PART_PREFIX = 5, CAP_PART_SKIP = 6;
// what a CAP_SUB string inside `messages[*].content[*]` is being inspected/rewritten for (Vertex AI / modality stripping)
const SUB_NONE = 0, SUB_MSG_KEY = 1, SUB_PART_KEY = 2, SUB_PART_TYPE = 3, SUB_INNER_KEY = 4, SUB_AUDIO_FMT = 5;
/** Max length (encoded JSON bytes) of a nested multimodal key or enum value we inspect inside `messages`. */
const SUB_MAX = 64;
/** Max prefix bytes buffered for a single content part object before seeing its `type`. */
const PART_PREFIX_MAX = 2048;

/** Vertex AI OpenAI-compatible `input_audio.format` accepts `mp3`, `wav`, or a full MIME type (other short extensions return 400). */
const VERTEX_AUDIO_MIME: Readonly<Record<string, string>> = {
  m4a: "audio/mp4",
  ogg: "audio/ogg",
  flac: "audio/flac",
  aac: "audio/aac",
  webm: "audio/webm",
};
const IMAGE_URL_JSON = Buffer.from('"image_url"');
const URL_JSON = Buffer.from('"url"');

const isWs = (c: number) => c === 0x20 || c === 0x09 || c === 0x0a || c === 0x0d;
const isDigit = (c: number) => c >= 0x30 && c <= 0x39;
const isHex = (c: number) => isDigit(c) || (c >= 0x41 && c <= 0x46) || (c >= 0x61 && c <= 0x66);
const OPEN = Buffer.from("{");
const COMMA = Buffer.from(",");

/** A model request body rewritten as it streams: push() takes the next bytes and gives back the bytes to send on
 * (views of the chunk, never copies of it), end() the closing bytes. The result is the body with FORCED_PROVIDER merged
 * into `provider`, the model's pinned providers from `plan` set as OpenRouter's `order` + `only` with no fallback (over
 * the caller's), and its thinking level applied in the words of the request's API (`api`). For Vertex AI chat completions,
 * multimodal parts inside `messages[*].content[*]` are also adapted in-place (`video_url` / `file` -> `image_url`,
 * `file.file_data` -> `url`, non-mp3/wav `input_audio.format` -> MIME type) without buffering base64 payloads. Both throw
 * InvalidBody when the body is not exactly one valid JSON
 * object: strings are checked (escapes, no raw control characters, well-formed UTF-8 only: no overlong forms,
 * surrogates or code points past U+10FFFF), so no reader can disagree with this one about where a member ends. Nesting
 * depth costs one array entry per level, no stack. */
export class ModelBodyRewriter {
  readonly #plan: ModelPlan | undefined;
  readonly #chat: boolean;
  #st = START;
  readonly #stack: number[] = []; // 0x7d (in an object) or 0x5d (in an array); [0] is the body's own object
  #strIsKey = false;
  #hexLeft = 0;
  #u8need = 0;
  #u8lo = 0x80;
  #u8hi = 0xbf;
  #lit = "";
  #litPos = 0;

  #cap = CAP_NONE;
  #keyParts: Buffer[] = [];
  #keyLen = 0;
  #holdKey: string | null = null; // the held member whose value is next or being read
  #holdParts: Buffer[] = [];
  #heldBytes = 0;
  readonly #held = new Map<string, Buffer>();
  #any = false; // a member has been passed on (the next one needs a comma)
  #toolsNext = false; // the value starting next is `tools`
  #toolsCheck = false; // the next byte after its `[` tells whether it has entries
  #hasTools = false;
  #model: unknown = undefined;
  #modelSeen = false;
  #forceVertex = false;
  #vertex = false;
  #forceDenied: Set<Modality> | null = null;
  #denied: Set<Modality> = new Set();
  #messagesBeforeModel = false;
  #messagesNext = false;
  #inMessages = false;
  #contentNext = false;
  #inContent = false;
  #partKey: string | null = null;
  #subKind: "file" | "input_audio" | null = null;
  #subKey: string | null = null;
  #subMode = SUB_NONE;
  #subParts: Buffer[] = [];
  #subLen = 0;
  #bufferingPart = false;
  #partBuf: Buffer[] = [];
  #partBufLen = 0;

  constructor(plan?: ModelPlan, api: ModelApi = "messages") {
    this.#plan = plan;
    this.#chat = api === "chat";
  }

  /** The body's "model" as JSON.parse would give it, from the last complete `model` member so far (undefined: none). */
  get model(): unknown {
    return this.#model;
  }

  /** Whether a complete `model` member has been read. */
  get modelSeen(): boolean {
    return this.#modelSeen;
  }

  /** Whether `messages` appeared before a Vertex AI `model` field, so buffered prefix chunks must be replayed with Vertex multimodal rewriting enabled. */
  get needsVertexReplay(): boolean {
    return this.#chat && this.#vertex && this.#messagesBeforeModel;
  }

  /** Whether `messages` appeared before a `model` field that requires streaming message rewrites (Vertex AI adaptation or modality stripping). */
  get needsReplay(): boolean {
    return this.#messagesBeforeModel && ((this.#chat && this.#vertex) || this.#denied.size > 0);
  }

  /** Resets scanner state so a buffered or spooled raw prefix can be replayed with `forceVertex` and optional `forceModel` known from byte 0. */
  reset(forceVertex: boolean, forceModel?: string): void {
    this.#st = START;
    this.#stack.length = 0;
    this.#strIsKey = false;
    this.#hexLeft = 0;
    this.#u8need = 0;
    this.#u8lo = 0x80;
    this.#u8hi = 0xbf;
    this.#lit = "";
    this.#litPos = 0;
    this.#cap = CAP_NONE;
    this.#keyParts = [];
    this.#keyLen = 0;
    this.#holdKey = null;
    this.#holdParts = [];
    this.#heldBytes = 0;
    this.#held.clear();
    this.#any = false;
    this.#toolsNext = false;
    this.#toolsCheck = false;
    this.#hasTools = false;
    this.#model = undefined;
    this.#modelSeen = false;
    this.#forceVertex = forceVertex;
    this.#vertex = forceVertex;
    this.#forceDenied = forceModel !== undefined ? deniedFor(this.#plan, forceModel) : null;
    this.#denied = this.#forceDenied ? new Set(this.#forceDenied) : new Set();
    this.#messagesBeforeModel = false;
    this.#messagesNext = false;
    this.#inMessages = false;
    this.#contentNext = false;
    this.#inContent = false;
    this.#partKey = null;
    this.#subKind = null;
    this.#subKey = null;
    this.#subMode = SUB_NONE;
    this.#subParts = [];
    this.#subLen = 0;
    this.#bufferingPart = false;
    this.#partBuf = [];
    this.#partBufLen = 0;
  }

  /** Resets scanner state with Vertex multimodal rewriting forced on from byte 0, and replays the buffered raw prefix chunks. */
  replayAsVertex(chunks: readonly Buffer[]): Buffer[] {
    this.reset(true, typeof this.#model === "string" ? this.#model : undefined);
    const out: Buffer[] = [];
    for (const c of chunks) out.push(...this.push(c));
    return out;
  }

  /** Resets scanner state with the discovered model's Vertex / modality rules forced from byte 0, and replays the buffered raw prefix chunks. */
  replay(chunks: readonly Buffer[]): Buffer[] {
    this.reset(this.#vertex, typeof this.#model === "string" ? this.#model : undefined);
    const out: Buffer[] = [];
    for (const c of chunks) out.push(...this.push(c));
    return out;
  }

  push(b: Buffer): Buffer[] {
    const out: Buffer[] = [];
    const n = b.length;
    const stack = this.#stack;
    let st = this.#st;
    let i = 0;
    let from = 0; // where the bytes kept for #cap start in this chunk

    const emit = (part: Buffer) => {
      if (!this.#bufferingPart) {
        out.push(part);
        return;
      }
      this.#partBufLen += part.length;
      if (this.#partBufLen > PART_PREFIX_MAX) {
        out.push(...this.#partBuf, part);
        this.#partBuf = [];
        this.#partBufLen = 0;
        this.#bufferingPart = false;
      } else {
        this.#partBuf.push(Buffer.from(part));
      }
    };
    const flushPartBuf = () => {
      if (!this.#bufferingPart) return;
      out.push(...this.#partBuf);
      this.#partBuf = [];
      this.#partBufLen = 0;
      this.#bufferingPart = false;
    };
    const dropPartAsOmitted = (mod: Modality, end: number) => {
      this.#partBuf = [];
      this.#partBufLen = 0;
      this.#bufferingPart = false;
      out.push(omittedPartBuffer(mod));
      this.#cap = CAP_PART_SKIP;
      from = end;
    };

    // the kept bytes b[from, end): a key is collected, a passed member goes out, a held value is copied
    const take = (end: number) => {
      if (end <= from) return;
      const part = b.subarray(from, end);
      if (this.#cap === CAP_PASS) emit(part);
      else if (this.#cap === CAP_HOLD) {
        this.#heldBytes += part.length;
        if (this.#heldBytes > HELD_MAX) throw new InvalidBody("held members too large");
        this.#holdParts.push(Buffer.from(part));
      } else if (this.#cap === CAP_KEY) {
        this.#keyLen += part.length;
        if (this.#keyLen > KEY_DECODE_MAX) {
          // a key too long to be one of ours: pass it on from here
          this.#passKey(out);
          out.push(part);
          this.#cap = CAP_PASS;
        } else this.#keyParts.push(Buffer.from(part));
      } else if (this.#cap === CAP_SUB) {
        this.#subLen += part.length;
        if (this.#subLen > SUB_MAX) {
          if (this.#subMode === SUB_MSG_KEY) this.#contentNext = false;
          else if (this.#subMode === SUB_PART_KEY) this.#partKey = null;
          else if (this.#subMode === SUB_INNER_KEY) this.#subKey = null;
          this.#subMode = SUB_NONE;
          for (const sp of this.#subParts) emit(sp);
          emit(part);
          this.#subParts = [];
          this.#cap = CAP_PASS;
        } else this.#subParts.push(Buffer.from(part));
      }
      from = end;
    };
    const startSub = (at: number, mode: number) => {
      take(at);
      this.#cap = CAP_SUB;
      this.#subMode = mode;
      this.#subParts = [];
      this.#subLen = 0;
      from = at;
    };
    const endSub = (end: number) => {
      take(end);
      if (this.#cap !== CAP_SUB) return; // overflowed > SUB_MAX, already flushed
      const raw = Buffer.concat(this.#subParts);
      this.#subParts = [];
      const mode = this.#subMode;
      this.#subMode = SUB_NONE;
      this.#cap = CAP_PASS;
      from = end;
      const s = JSON.parse(raw.toString("utf8")) as string;
      const vertexChat = this.#chat && this.#vertex;
      if (mode === SUB_MSG_KEY) {
        this.#contentNext = s === "content";
        emit(raw);
      } else if (mode === SUB_PART_KEY) {
        this.#partKey = s;
        if (this.#bufferingPart) {
          const mod = modalityOfPartKey(s);
          if (mod && this.#denied.has(mod)) {
            dropPartAsOmitted(mod, end);
            return;
          }
        }
        emit(vertexChat && (s === "video_url" || s === "file") ? IMAGE_URL_JSON : raw);
      } else if (mode === SUB_PART_TYPE) {
        if (this.#bufferingPart) {
          const mod = modalityOfPartType(s);
          if (mod && this.#denied.has(mod)) {
            dropPartAsOmitted(mod, end);
            return;
          }
          flushPartBuf();
        }
        out.push(vertexChat && (s === "video_url" || s === "file") ? IMAGE_URL_JSON : raw);
      } else if (mode === SUB_INNER_KEY) {
        this.#subKey = s;
        emit(vertexChat && this.#subKind === "file" && s === "file_data" ? URL_JSON : raw);
      } else if (mode === SUB_AUDIO_FMT) {
        const mime = vertexChat ? VERTEX_AUDIO_MIME[s.toLowerCase()] : undefined;
        emit(mime ? Buffer.from(JSON.stringify(mime)) : raw);
      } else {
        emit(raw);
      }
    };
    const popStack = () => {
      const depth = stack.length;
      stack.pop();
      if (depth === 2) this.#inMessages = false;
      if (depth <= 4) this.#inContent = false;
      if (depth <= 5) this.#partKey = null;
      if (depth <= 6) {
        this.#subKind = null;
        this.#subKey = null;
      }
      return depth;
    };
    const finishClosedObject = (closedDepth: number, afterEnd: number) => {
      if (closedDepth !== 5) return;
      if (this.#cap === CAP_PART_SKIP) {
        from = afterEnd;
        this.#cap = CAP_PASS;
      } else if (this.#bufferingPart) {
        take(afterEnd);
        flushPartBuf();
      }
    };
    // a top-level key ended at `end`: decide what happens to its member
    const endKey = (end: number) => {
      take(end);
      if (this.#cap === CAP_PASS) return; // too long, already going out
      const key = JSON.parse(Buffer.concat(this.#keyParts).toString("utf8")) as string;
      if (HELD.has(key)) {
        this.#holdKey = key;
        this.#keyParts = [];
        this.#cap = CAP_NONE;
      } else {
        this.#toolsNext = key === "tools";
        this.#messagesNext = key === "messages";
        if (this.#messagesNext && !this.#modelSeen && !this.#forceVertex && !this.#forceDenied) {
          this.#messagesBeforeModel = true;
        }
        this.#passKey(out);
        this.#cap = CAP_PASS;
        from = end;
      }
    };
    // a value ended at `end`; when it is a top-level member's, the member is complete
    const valueDone = (end: number) => {
      if (stack.length === 5) this.#partKey = null;
      else if (stack.length === 6) this.#subKey = null;
      if (stack.length !== 1) return;
      take(end);
      if (this.#cap === CAP_HOLD) {
        const key = this.#holdKey!;
        const raw = Buffer.concat(this.#holdParts);
        this.#held.set(key, raw);
        if (key === "model") {
          this.#model = JSON.parse(raw.toString("utf8"));
          this.#modelSeen = true;
          if (!this.#forceVertex) {
            this.#vertex = typeof this.#model === "string" && entryOf(this.#plan, this.#model)?.upstream === "vertex";
          }
          if (!this.#forceDenied) {
            this.#denied = deniedFor(this.#plan, this.#model);
          }
        }
        this.#holdKey = null;
        this.#holdParts = [];
      }
      this.#cap = CAP_NONE;
    };

    while (i < n) {
      const c = b[i]!;
      switch (st) {
        case STR: {
          // the bulk of a body: plain characters of a string
          let k = i;
          while (k < n) {
            const d = b[k]!;
            if (d === 0x22 || d === 0x5c || d < 0x20 || d >= 0x80) break;
            k++;
          }
          if (k === n) {
            i = n;
            break;
          }
          const d = b[k]!;
          i = k + 1;
          if (d === 0x22) {
            if (this.#strIsKey) {
              if (stack.length === 1) endKey(i);
              else if (this.#cap === CAP_SUB) endSub(i);
              st = COLON;
            } else {
              if (this.#cap === CAP_SUB) endSub(i);
              valueDone(i);
              st = AFTER;
            }
          } else if (d === 0x5c) st = ESC;
          else if (d < 0x20) throw new InvalidBody();
          else {
            if (d >= 0xc2 && d <= 0xdf) [this.#u8need, this.#u8lo, this.#u8hi] = [1, 0x80, 0xbf];
            else if (d >= 0xe0 && d <= 0xef) [this.#u8need, this.#u8lo, this.#u8hi] = [2, d === 0xe0 ? 0xa0 : 0x80, d === 0xed ? 0x9f : 0xbf];
            else if (d >= 0xf0 && d <= 0xf4) [this.#u8need, this.#u8lo, this.#u8hi] = [3, d === 0xf0 ? 0x90 : 0x80, d === 0xf4 ? 0x8f : 0xbf];
            else throw new InvalidBody();
            st = UTF8;
          }
          break;
        }
        case UTF8:
          if (c < this.#u8lo || c > this.#u8hi) throw new InvalidBody();
          this.#u8lo = 0x80;
          this.#u8hi = 0xbf;
          if (--this.#u8need === 0) st = STR;
          i++;
          break;
        case ESC:
          if (c === 0x75) {
            this.#hexLeft = 4;
            st = HEX;
          } else if (c === 0x22 || c === 0x5c || c === 0x2f || c === 0x62 || c === 0x66 || c === 0x6e || c === 0x72 || c === 0x74) st = STR;
          else throw new InvalidBody();
          i++;
          break;
        case HEX:
          if (!isHex(c)) throw new InvalidBody();
          if (--this.#hexLeft === 0) st = STR;
          i++;
          break;
        case START:
          if (isWs(c)) i++;
          else if (c === 0x7b) {
            out.push(OPEN);
            stack.push(0x7d);
            st = OBJ_FIRST;
            i++;
          } else throw new InvalidBody();
          break;
        case OBJ_FIRST:
        case KEY:
          if (isWs(c)) i++;
          else if (c === 0x22) {
            this.#strIsKey = true;
            if (stack.length === 1) {
              this.#cap = CAP_KEY;
              this.#keyParts = [];
              this.#keyLen = 0;
              from = i;
            } else if (this.#cap === CAP_PASS && ((this.#chat && this.#vertex) || this.#denied.size > 0) && this.#inMessages) {
              if (stack.length === 3) startSub(i, SUB_MSG_KEY);
              else if (stack.length === 5 && this.#inContent) startSub(i, SUB_PART_KEY);
              else if (stack.length === 6 && this.#chat && this.#vertex && this.#subKind !== null) startSub(i, SUB_INNER_KEY);
            }
            st = STR;
            i++;
          } else if (c === 0x7d && st === OBJ_FIRST) {
            const closedDepth = popStack();
            i++;
            finishClosedObject(closedDepth, i);
            if (stack.length) {
              valueDone(i);
              st = AFTER;
            } else st = END;
          } else throw new InvalidBody();
          break;
        case COLON:
          if (isWs(c)) i++;
          else if (c === 0x3a) {
            st = VALUE;
            i++;
          } else throw new InvalidBody();
          break;
        case VALUE:
        case ARR_FIRST:
          if (isWs(c)) {
            i++;
            break;
          }
          if (st === ARR_FIRST) {
            if (this.#toolsCheck && stack.length === 2) {
              this.#hasTools = c !== 0x5d;
              this.#toolsCheck = false;
            }
            if (c === 0x5d) {
              popStack();
              i++;
              valueDone(i);
              st = AFTER;
              break;
            }
          }
          if (stack.length === 1) {
            // a top-level member's value starts here
            if (this.#holdKey !== null) {
              // an earlier occurrence of the member is replaced
              const old = this.#held.get(this.#holdKey);
              if (old) this.#heldBytes -= old.length;
              this.#held.delete(this.#holdKey);
              this.#cap = CAP_HOLD;
              this.#holdParts = [];
              from = i;
            }
            if (this.#toolsNext) {
              this.#toolsNext = false;
              this.#hasTools = false;
              this.#toolsCheck = c === 0x5b;
            }
            if (this.#messagesNext) {
              this.#messagesNext = false;
              this.#inMessages = c === 0x5b;
            }
          } else if (((this.#chat && this.#vertex) || this.#denied.size > 0) && this.#inMessages) {
            if (stack.length === 3 && this.#contentNext) {
              this.#contentNext = false;
              this.#inContent = c === 0x5b;
            } else if (stack.length === 4 && this.#inContent && c === 0x7b && this.#denied.size > 0 && this.#cap === CAP_PASS) {
              take(i);
              this.#bufferingPart = true;
              this.#partBuf = [];
              this.#partBufLen = 0;
              from = i;
            } else if (stack.length === 5 && this.#inContent) {
              if (c === 0x22 && this.#partKey === "type" && this.#cap === CAP_PASS) {
                startSub(i, SUB_PART_TYPE);
              } else if (c === 0x7b && this.#chat && this.#vertex) {
                this.#subKind = this.#partKey === "file" ? "file" : this.#partKey === "input_audio" ? "input_audio" : null;
              }
            } else if (stack.length === 6 && this.#chat && this.#vertex && this.#subKind === "input_audio" && this.#subKey === "format" && c === 0x22 && this.#cap === CAP_PASS) {
              startSub(i, SUB_AUDIO_FMT);
            }
          }
          if (c === 0x7b) {
            stack.push(0x7d);
            st = OBJ_FIRST;
          } else if (c === 0x5b) {
            stack.push(0x5d);
            st = ARR_FIRST;
          } else if (c === 0x22) {
            this.#strIsKey = false;
            st = STR;
          } else if (c === 0x2d) st = N_MINUS;
          else if (c === 0x30) st = N_ZERO;
          else if (c >= 0x31 && c <= 0x39) st = N_INT;
          else if (c === 0x74 || c === 0x66 || c === 0x6e) {
            this.#lit = c === 0x74 ? "true" : c === 0x66 ? "false" : "null";
            this.#litPos = 1;
            st = LIT;
          } else throw new InvalidBody();
          i++;
          break;
        case AFTER: {
          if (isWs(c)) {
            i++;
            break;
          }
          const top = stack[stack.length - 1]!;
          if (c === 0x2c) {
            st = top === 0x7d ? KEY : VALUE;
            i++;
          } else if (c === top) {
            const closedDepth = popStack();
            i++;
            finishClosedObject(closedDepth, i);
            if (stack.length) valueDone(i);
            else st = END;
          } else throw new InvalidBody();
          break;
        }
        case LIT:
          if (c !== this.#lit.charCodeAt(this.#litPos)) throw new InvalidBody();
          i++;
          if (++this.#litPos === this.#lit.length) {
            valueDone(i);
            st = AFTER;
          }
          break;
        // numbers: one ends at the first byte that can't continue it, which AFTER then reads
        case N_MINUS:
          if (c === 0x30) st = N_ZERO;
          else if (c >= 0x31 && c <= 0x39) st = N_INT;
          else throw new InvalidBody();
          i++;
          break;
        case N_ZERO:
        case N_INT:
        case N_FRAC:
        case N_EXP:
          if (isDigit(c) && st !== N_ZERO) i++;
          else if (c === 0x2e && (st === N_ZERO || st === N_INT)) {
            st = N_DOT;
            i++;
          } else if ((c === 0x65 || c === 0x45) && st !== N_EXP) {
            st = N_E;
            i++;
          } else {
            valueDone(i);
            st = AFTER;
          }
          break;
        case N_DOT:
          if (!isDigit(c)) throw new InvalidBody();
          st = N_FRAC;
          i++;
          break;
        case N_E:
          if (c === 0x2b || c === 0x2d) st = N_ESIGN;
          else if (isDigit(c)) st = N_EXP;
          else throw new InvalidBody();
          i++;
          break;
        case N_ESIGN:
          if (!isDigit(c)) throw new InvalidBody();
          st = N_EXP;
          i++;
          break;
        case END:
          if (!isWs(c)) throw new InvalidBody();
          i++;
          break;
        default:
          throw new Error(`modelbody: state ${st}`);
      }
    }
    take(n);
    this.#st = st;
    return out;
  }

  /** The end of the body: the held members as rewritten, and the closing brace. */
  end(): Buffer {
    if (this.#st !== END) throw new InvalidBody();
    const raw = (k: string) => this.#held.get(k);
    const value = (k: string): unknown => (raw(k) ? JSON.parse(raw(k)!.toString("utf8")) : undefined);
    const model = this.#model;
    const entry = typeof model === "string" ? entryOf(this.#plan, model) : undefined;
    if (entry?.upstream === "vertex") {
      // Vertex AI OpenAI-compatible endpoint: rejects OpenRouter's `provider` and `reasoning` objects.
      // For streaming chat completions, emit `extra_body.google.thinking_config` with `include_thoughts: true` (and
      // omit `reasoning_effort`, which Vertex forbids alongside `thinking_config`) so SSE thought deltas flow during
      // long reasoning runs instead of leaving the socket silent. Non-streaming requests keep `reasoning_effort` so
      // plain JSON callers do not receive `<think>` blocks inside `message.content`.
      const wantRaw = askedChat(value("reasoning"), value("reasoning_effort"));
      const want = wantRaw === "xhigh" && entry.levels?.includes("max") ? "max" : wantRaw;
      const effort = typeof model === "string" ? planned(this.#plan, model, this.#hasTools, want) : undefined;
      const streaming = this.#chat && value("stream") === true;
      const parts: Buffer[] = [];
      const mr = raw("model");
      if (mr) parts.push(Buffer.from(`${this.#any ? "," : ""}"model":`), mr);
      const sr = raw("stream");
      if (sr) parts.push(Buffer.from(`${this.#any || parts.length ? "," : ""}"stream":`), sr);
      if (streaming) {
        const eb = value("extra_body");
        const ebObj = eb && typeof eb === "object" && !Array.isArray(eb) ? (eb as Record<string, unknown>) : {};
        const gObj = ebObj.google && typeof ebObj.google === "object" && !Array.isArray(ebObj.google) ? (ebObj.google as Record<string, unknown>) : {};
        const tcObj = gObj.thinking_config && typeof gObj.thinking_config === "object" && !Array.isArray(gObj.thinking_config) ? (gObj.thinking_config as Record<string, unknown>) : {};
        const thinkingLevel = effort && effort !== "none" ? (effort === "max" ? "xhigh" : effort) : undefined;
        const mergedExtra = {
          ...ebObj,
          google: {
            ...gObj,
            thinking_config: {
              ...tcObj,
              ...(thinkingLevel ? { thinking_level: thinkingLevel } : {}),
              include_thoughts: true,
            },
          },
        };
        parts.push(Buffer.from(`${this.#any || parts.length ? "," : ""}"extra_body":${JSON.stringify(mergedExtra)}`));
      } else {
        const er = raw("extra_body");
        if (er) parts.push(Buffer.from(`${this.#any || parts.length ? "," : ""}"extra_body":`), er);
        if (effort && effort !== "none") {
          parts.push(Buffer.from(`${this.#any || parts.length ? "," : ""}"reasoning_effort":${JSON.stringify(effort)}`));
        }
      }
      parts.push(Buffer.from("}"));
      return Buffer.concat(parts);
    }
    const p = value("provider");
    const pinned = entry?.providers;
    const provider = {
      ...(p && typeof p === "object" && !Array.isArray(p) ? p : {}),
      ...(pinned ? { order: pinned, only: pinned, allow_fallbacks: false } : {}),
      ...FORCED_PROVIDER,
    };
    const keep = new Set(["model", "thinking", "reasoning", "reasoning_effort", "output_config", "stream", "extra_body"]);
    const add: Record<string, unknown> = { provider };
    const effort = typeof model === "string" ? planned(this.#plan, model, this.#hasTools, this.#chat ? asked(value("reasoning")) : askedOfMessages(value("thinking"), value("output_config"))) : undefined;
    if (effort && this.#chat) {
      // Chat completions: the level is `reasoning.effort`, "none" included (measured on OpenRouter: it switches
      // thinking off there, and Anthropic's `thinking: {type: "disabled"}` is ignored), so `thinking` never passes.
      keep.delete("thinking");
      keep.delete("reasoning");
      add.reasoning = { effort };
    } else if (effort === "none") {
      // On OpenRouter's Messages API only Anthropic's `thinking: {type: "disabled"}` turns a reasoning model's thinking
      // off (`reasoning.effort: "none"` is ignored there).
      keep.delete("thinking");
      keep.delete("reasoning");
      add.thinking = { type: "disabled" };
    } else if (effort) {
      keep.delete("reasoning");
      add.reasoning = { effort };
      // a model that cannot switch thinking off was asked to: it thinks at its lowest level, so `disabled` must not pass
      if (isDisabled(value("thinking"))) keep.delete("thinking");
    }
    const parts: Buffer[] = [];
    for (const k of keep) {
      const r = raw(k);
      if (!r) continue;
      parts.push(Buffer.from(`${this.#any || parts.length ? "," : ""}${JSON.stringify(k)}:`), r);
    }
    parts.push(Buffer.from(`${this.#any || parts.length ? "," : ""}${JSON.stringify(add).slice(1, -1)}}`));
    return Buffer.concat(parts);
  }

  /** The collected key goes out, after a comma when a member went before it. */
  #passKey(out: Buffer[]): void {
    if (this.#any) out.push(COMMA);
    this.#any = true;
    out.push(...this.#keyParts);
    this.#keyParts = [];
  }
}

/** OpenRouter's levels in order, with the two of Claude Code's effort levels that lie between them. */
const ORDER = ["none", "low", "medium", "high", "xhigh", "max"];

const isDisabled = (thinking: unknown): boolean => !!thinking && typeof thinking === "object" && (thinking as { type?: unknown }).type === "disabled";

/** A level named in an object's `effort` (chat completions' `reasoning`, the Messages API's `output_config`). */
function asked(o: unknown): string | undefined {
  const effort = o && typeof o === "object" ? (o as { effort?: unknown }).effort : undefined;
  return typeof effort === "string" && ORDER.includes(effort) ? effort : undefined;
}

/** A chat completions caller's requested effort: either OpenRouter's `reasoning.effort` or OpenAI's `reasoning_effort`. */
function askedChat(reasoning: unknown, reasoningEffort: unknown): string | undefined {
  return asked(reasoning) ?? (typeof reasoningEffort === "string" && ORDER.includes(reasoningEffort) ? reasoningEffort : undefined);
}

/** The level a Messages request asks for: none when it has no `thinking` or a disabled one (Claude Code with thinking
 * switched off), else `output_config.effort` (Claude Code's effort level). Its `reasoning` never counts. */
function askedOfMessages(thinking: unknown, outputConfig: unknown): string | undefined {
  return thinking === undefined || thinking === null || isDisabled(thinking) ? "none" : asked(outputConfig);
}

/** The thinking level for a request: chat turns carry tools, titles and a harness's quick calls don't. A chat turn
 * on a model with `levels` takes the level its caller asks for (`want`: askedOfMessages for Claude Code, the
 * request's own `reasoning.effort` for Qwen Code), else the plan's; brought to the nearest level the model offers at
 * or below it (its lowest when there is none below). */
function planned(plan: ModelPlan | undefined, model: string, withTools: boolean, want: string | undefined): string | undefined {
  const entry = entryOf(plan, model);
  if (!withTools) return entry?.withoutTools;
  const levels = entry?.levels;
  if (!levels?.length) return entry?.withTools;
  want ??= entry?.withTools;
  if (!want) return levels.at(-1);
  const at = ORDER.indexOf(want);
  return levels.findLast((l) => ORDER.indexOf(l) <= at) ?? levels[0];
}

/** A model's plan entry, by its full id or, as clients may send it, without the provider prefix. */
function entryOf(plan: ModelPlan | undefined, model: string): ModelPlan[string] | undefined {
  if (!plan) return undefined;
  const bare = (m: string) => m.slice(m.lastIndexOf("/") + 1);
  return plan[model] ?? Object.entries(plan).find(([id]) => bare(id) === model)?.[1];
}
