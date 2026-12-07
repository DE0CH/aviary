import { describe, expect, it } from "vitest";
import { computeTrailingActionVisibility } from "./trailing-action-visibility";

describe("computeTrailingActionVisibility", () => {
  it("shows trailing timestamp beside the permanent kebab on touch platforms (portrait mobile web & native)", () => {
    const result = computeTrailingActionVisibility({
      hasTrailing: true,
      hasMenu: true,
      isHovered: false,
      isTouchPlatform: true,
      showShortcut: false,
    });
    expect(result).toEqual({
      trailingPresentation: "visible-with-kebab",
      showKebab: true,
      showScrim: false,
      renderSlot: true,
      reserveSlotWidth: true,
    });
  });

  it("shows plain trailing content on desktop when unhovered and overlays with scrim on hover", () => {
    expect(
      computeTrailingActionVisibility({
        hasTrailing: true,
        hasMenu: true,
        isHovered: false,
        isTouchPlatform: false,
        showShortcut: false,
      }),
    ).toEqual({
      trailingPresentation: "visible",
      showKebab: false,
      showScrim: false,
      renderSlot: true,
      reserveSlotWidth: true,
    });

    expect(
      computeTrailingActionVisibility({
        hasTrailing: true,
        hasMenu: true,
        isHovered: true,
        isTouchPlatform: false,
        showShortcut: false,
      }),
    ).toEqual({
      trailingPresentation: "visible",
      showKebab: true,
      showScrim: true,
      renderSlot: true,
      reserveSlotWidth: true,
    });
  });

  it("conceals trailing content while retaining width during shortcut hints", () => {
    const result = computeTrailingActionVisibility({
      hasTrailing: true,
      hasMenu: true,
      isHovered: false,
      isTouchPlatform: true,
      showShortcut: true,
    });
    expect(result.trailingPresentation).toBe("hidden");
    expect(result.showKebab).toBe(false);
    expect(result.reserveSlotWidth).toBe(true);
  });
});
