import { describe, expect, it } from "vitest";
import { meOf } from "./me";

describe("meOf", () => {
  it("offers what every server has unless the server says no", () => {
    expect(meOf({ firstName: "Tai" })).toEqual({
      firstName: "Tai",
      sharing: true,
      newConversations: true,
      conversationDelete: true,
      midTurn: false,
      modelPick: false,
      personCards: false,
      projects: false,
      retiredModels: {},
    });
  });

  it("parses retiredModels into a lookup map and ignores malformed entries", () => {
    const me = meOf({
      retiredModels: [
        { id: "google/gemini-4-carbon", label: "Gemini 4 Carbon", message: "  Too expensive.  " },
        { id: "vendor/old", label: "Old Model" },
        { id: "vendor/blank", label: "Blank Message", message: "   " },
        { id: "", label: "Bad" },
        null,
      ],
    });
    expect(me.retiredModels).toEqual({
      "google/gemini-4-carbon": { id: "google/gemini-4-carbon", label: "Gemini 4 Carbon", message: "Too expensive." },
      "vendor/old": { id: "vendor/old", label: "Old Model" },
      "vendor/blank": { id: "vendor/blank", label: "Blank Message" },
    });
  });

  it("shows the question and wait cards only where the server says so", () => {
    expect(meOf({ personCards: true }).personCards).toBe(true);
    expect(meOf({ personCards: "yes" }).personCards).toBe(false);
    expect(meOf({ projects: true }).projects).toBe(true);
    expect(meOf({ projects: "yes" }).projects).toBe(false);
  });

  it("a deployment that starts and ends every conversation itself offers no new one and no delete", () => {
    const me = meOf({ newConversations: false, conversationDelete: false, midTurn: true });
    expect(me.newConversations).toBe(false);
    expect(me.conversationDelete).toBe(false);
    expect(me.midTurn).toBe(true);
  });

  it("reads an empty answer as the defaults", () => {
    expect(meOf(null).conversationDelete).toBe(true);
    expect(meOf(undefined).firstName).toBeNull();
  });
});
