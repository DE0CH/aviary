import { describe, expect, it } from "vitest";
import type { StreamItem, ToolCallItem } from "@/types/stream";
import { collapseTurns, type CollapseTurnsInput } from "./model";

const at = new Date("2026-01-01T00:00:00.000Z");

function user(id: string): StreamItem {
  return { kind: "user_message", id, text: id, timestamp: at };
}

function reply(id: string): StreamItem {
  return { kind: "assistant_message", id, text: id, timestamp: at };
}

function thought(id: string): StreamItem {
  return { kind: "thought", id, text: id, timestamp: at, status: "ready" };
}

function shell(id: string): ToolCallItem {
  return {
    kind: "tool_call",
    id,
    timestamp: at,
    payload: {
      source: "agent",
      data: {
        provider: "claude",
        callId: id,
        name: "Bash",
        status: "completed",
        error: null,
        detail: { type: "shell", command: "ls" },
      },
    },
  };
}

function collapse(tail: StreamItem[], options: Partial<CollapseTurnsInput> = {}) {
  return collapseTurns({
    tail,
    isLatestTurnOpen: false,
    expandedHostIds: new Set(),
    getGroupedCalls: () => undefined,
    ...options,
  });
}

const ids = (items: StreamItem[]) => items.map((item) => item.id);

describe("collapseTurns", () => {
  it("keeps the AI's schedules call (its card) under the reply when the turn folds", () => {
    const armed: ToolCallItem = {
      ...shell("s1"),
      payload: {
        source: "agent",
        data: {
          provider: "claude",
          callId: "s1",
          name: "Bash",
          status: "completed",
          error: null,
          detail: {
            type: "shell",
            command: 'B=$JARVIS_ROUTE_SCHEDULES_URL/schedules\nS -X POST "$B" -d \'{"at": "2026-11-06T14:42:00+08:00"}\'',
            output: '{"id":"sch_1","kind":"once","prompt":"p","tz":"Asia/Hong_Kong","describe":"11月6日 14:42","next":null,"state":"done"}',
          },
        },
      },
    };
    const result = collapse([user("u1"), shell("c1"), armed, reply("final")]);
    expect(ids(result.tail)).toEqual(["u1", "final", "s1"]);
    expect(result.turnsByHostId.get("u1")?.summary.tools).toEqual(expect.objectContaining({ commandCount: 1 }));
  });

  it("keeps question and wait cards where they were asked or read, above the reply, when the turn folds", () => {
    const card = { kind: "question", id: "q-1", input: {}, marker: "(answer to q-1)", state: "answered", askedAt: "x" };
    const withMeta = (id: string, metadata: Record<string, unknown>): ToolCallItem => {
      const base = shell(id);
      const data = (base.payload as { data: object }).data;
      return { ...base, payload: { source: "agent", data: { ...data, metadata } } } as ToolCallItem;
    };
    const asked = withMeta("q-1", { personAsk: { ...card, readBy: "c2" } });
    const read = withMeta("c2", { personRead: [{ ...card, readBy: "c2" }] });
    const result = collapse([user("u1"), shell("c1"), asked, read, reply("final")]);
    expect(ids(result.tail)).toEqual(["u1", "q-1", "c2", "final"]);
    // neither card's call counts as a step of the folded turn
    expect(result.turnsByHostId.get("u1")?.summary.tools).toEqual(expect.objectContaining({ commandCount: 1 }));
  });

  it("keeps a call that sent files (its cards) under the reply when the turn folds", () => {
    const file = { path: "out/report.pdf", name: "report.pdf", size: 1024, mediaType: "application/pdf", isImage: false };
    // the tool that sends files, and a shell command that sent some: its files are on the call's metadata
    const sendTool: ToolCallItem = {
      ...shell("f1"),
      payload: {
        source: "agent",
        data: {
          provider: "claude",
          callId: "f1",
          name: "SendUserFile",
          status: "completed",
          error: null,
          detail: { type: "unknown", input: { files: ["out/report.pdf"] }, output: null },
          metadata: { sentFiles: [{ ...file, sent: "f1" }] },
        },
      },
    };
    const sendCommand: ToolCallItem = {
      ...shell("f2"),
      payload: {
        source: "agent",
        data: {
          provider: "claude",
          callId: "f2",
          name: "run_shell_command",
          status: "completed",
          error: null,
          detail: { type: "shell", command: "send-file out/report.pdf", output: "sent 1 file" },
          metadata: { sentFiles: [{ ...file, sent: "f2" }] },
        },
      },
    };
    for (const sent of [sendTool, sendCommand]) {
      const result = collapse([user("u1"), shell("c1"), sent, reply("final")]);
      expect(ids(result.tail)).toEqual(["u1", "final", sent.id]);
      expect(result.turnsByHostId.get("u1")?.summary.tools).toEqual(
        expect.objectContaining({ commandCount: 1, otherToolCount: 0 }),
      );
      // opened, the turn's steps live on the turn summary (rendered inside ExpandableBadge) and the cards stay under the reply
      const opened = collapse([user("u1"), shell("c1"), sent, reply("final")], { expandedHostIds: new Set(["u1"]) });
      expect(ids(opened.tail)).toEqual(["u1", "final", sent.id]);
      expect(ids([...(opened.turnsByHostId.get("u1")?.items ?? [])])).toEqual(["c1"]);
      expect([...opened.nestedItemIds]).toEqual(["c1"]);
    }
    // a command that sent nothing folds with the rest
    const plain = collapse([user("u1"), shell("c1"), shell("c2"), reply("final")]);
    expect(ids(plain.tail)).toEqual(["u1", "final"]);
  });

  it("folds a finished turn's work into its user message and keeps the reply", () => {
    const result = collapse([
      user("u1"),
      thought("t1"),
      reply("early"),
      shell("c1"),
      shell("c2"),
      reply("final"),
    ]);

    expect(ids(result.tail)).toEqual(["u1", "final"]);
    expect(result.turnsByHostId.get("u1")).toEqual({
      hostId: "u1",
      expanded: false,
      items: [thought("t1"), reply("early"), shell("c1"), shell("c2")],
      summary: {
        messageCount: 1,
        tools: expect.objectContaining({ commandCount: 2 }),
      },
    });
    expect(result.hostIdByFoldedMessageId.get("early")).toBe("u1");
  });

  it("exposes an expanded turn's folded steps on the turn summary without splicing tail", () => {
    const result = collapse([user("u1"), thought("t1"), shell("c1"), reply("final")], {
      expandedHostIds: new Set(["u1"]),
    });

    expect(ids(result.tail)).toEqual(["u1", "final"]);
    expect(ids([...(result.turnsByHostId.get("u1")?.items ?? [])])).toEqual(["t1", "c1"]);
    expect([...result.nestedItemIds]).toEqual(["t1", "c1"]);
    expect(result.turnsByHostId.get("u1")?.expanded).toBe(true);
  });

  it("leaves the latest turn alone while it is still producing output", () => {
    const tail = [user("u1"), shell("c1"), reply("r1"), user("u2"), shell("c2"), reply("r2")];

    const result = collapse(tail, { isLatestTurnOpen: true });

    expect(ids(result.tail)).toEqual(["u1", "r1", "u2", "c2", "r2"]);
    expect([...result.turnsByHostId.keys()]).toEqual(["u1"]);
  });

  it("keeps rows after the reply, and turns with no work before the reply, as they are", () => {
    const result = collapse([
      user("u1"),
      shell("c1"),
      reply("r1"),
      shell("after"),
      user("u2"),
      reply("r2"),
    ]);

    expect(ids(result.tail)).toEqual(["u1", "r1", "after", "u2", "r2"]);
    expect([...result.turnsByHostId.keys()]).toEqual(["u1"]);
  });

  it("does not fold a turn that only thought before its reply", () => {
    const tail = [user("u1"), thought("t1"), reply("r1")];

    const result = collapse(tail);

    expect(result.tail).toBe(tail);
    expect(result.turnsByHostId.size).toBe(0);
  });

  it("does not fold a turn without a reply", () => {
    const tail = [user("u1"), shell("c1")];

    const result = collapse(tail);

    expect(result.tail).toBe(tail);
    expect(result.turnsByHostId.size).toBe(0);
  });

  // Deyao, 2026-11-13: steps folded into "used N tools" only when the whole turn was loaded. A long turn's prompt is
  // pages above what a conversation opens on, so its steps showed one by one, and the view jumped when the prompt
  // finally loaded and the turn folded.
  it("folds a turn whose prompt is above the loaded history into its reply", () => {
    const tail = [shell("c0"), shell("c00"), reply("r0"), user("u1"), shell("c1"), reply("r1")];

    const result = collapse(tail);

    // the loaded part of the top turn is one line, carried by the reply's row, above it
    expect(ids(result.tail)).toEqual(["r0", "u1", "r1"]);
    expect(result.turnsByHostId.get("r0")).toMatchObject({ hostId: "r0", headless: true, expanded: false });
    const counted = Object.values(result.turnsByHostId.get("r0")?.summary.tools ?? {});
    expect(counted.reduce((sum, count) => sum + count, 0)).toBe(2);
    expect(result.turnsByHostId.get("u1")?.headless).toBeUndefined();
    // expanded: its steps live on the headless turn summary above the reply
    const open = collapse(tail, { expandedHostIds: new Set(["r0"]) });
    expect(ids(open.tail)).toEqual(["r0", "u1", "r1"]);
    expect(ids([...(open.turnsByHostId.get("r0")?.items ?? [])])).toEqual(["c0", "c00"]);
    expect(open.nestedItemIds.has("c0")).toBe(true);
  });

  it("leaves a top turn that is still producing output, or has nothing before its reply, as it is", () => {
    const running = [shell("c0"), reply("r0")];
    expect(collapse(running, { isLatestTurnOpen: true }).turnsByHostId.size).toBe(0);
    const onlyReply = [reply("r0"), user("u1")];
    expect(collapse(onlyReply).turnsByHostId.size).toBe(0);
  });

  it("counts every call a tool-call group row stands for", () => {
    const group = [shell("c1"), shell("c2"), shell("c3")];
    const result = collapse([user("u1"), group[0]!, reply("final")], {
      getGroupedCalls: (itemId) => (itemId === "c1" ? group : undefined),
    });

    expect(result.turnsByHostId.get("u1")?.summary).toMatchObject({
      tools: { commandCount: 3 },
    });
  });
});
