export type SidebarWorkspaceTrailingPresentation =
  | "visible"
  | "visible-with-kebab"
  | "hidden"
  | "absent";

export interface TrailingActionVisibilityInput {
  hasTrailing: boolean;
  hasMenu: boolean;
  isHovered: boolean;
  isTouchPlatform: boolean;
  showShortcut: boolean;
}

export interface TrailingActionVisibilityResult {
  trailingPresentation: SidebarWorkspaceTrailingPresentation;
  showKebab: boolean;
  showScrim: boolean;
  renderSlot: boolean;
  reserveSlotWidth: boolean;
}

/**
 * Pure layout visibility rule for a sidebar row's trailing slot.
 * Keeps trailing content (such as relative timestamps) visible beside the permanent kebab on touch
 * platforms (portrait mobile web and native apps) instead of hiding it.
 */
export function computeTrailingActionVisibility({
  hasTrailing,
  hasMenu,
  isHovered,
  isTouchPlatform,
  showShortcut,
}: TrailingActionVisibilityInput): TrailingActionVisibilityResult {
  const showKebab = Boolean(hasMenu && (isHovered || isTouchPlatform)) && !showShortcut;
  let trailingPresentation: SidebarWorkspaceTrailingPresentation = "absent";
  if (hasTrailing) {
    trailingPresentation = showShortcut
      ? "hidden"
      : showKebab && isTouchPlatform
        ? "visible-with-kebab"
        : "visible";
  }
  return {
    trailingPresentation,
    showKebab,
    showScrim: showKebab && isHovered,
    renderSlot: hasMenu || hasTrailing,
    reserveSlotWidth: hasTrailing || (hasMenu && isTouchPlatform),
  };
}
