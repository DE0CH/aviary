import { describe, expect, it } from "vitest";
import { isValidSkillName } from "./personal-env-api";

describe("isValidSkillName", () => {
  it("accepts safe skill identifiers and rejects path traversal or empty names", () => {
    expect(isValidSkillName("deploy-guide")).toBe(true);
    expect(isValidSkillName("v2_notes")).toBe(true);
    expect(isValidSkillName("")).toBe(false);
    expect(isValidSkillName("-leading-dash")).toBe(false);
    expect(isValidSkillName("../escape")).toBe(false);
    expect(isValidSkillName("a/b")).toBe(false);
    expect(isValidSkillName("a".repeat(65))).toBe(false);
  });
});
