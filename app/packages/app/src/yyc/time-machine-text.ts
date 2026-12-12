import type { FrozenState } from "@/stores/session-store";

export type ThawStepIndex = 0 | 1 | 2;

/** Whether the server reports the frozen sandbox is actively thawing (not idle-frozen). */
export function isTimeMachineThawing(frozen: FrozenState | null | undefined): boolean {
  return Boolean(frozen?.phase && frozen.phase !== "frozen");
}

/**
 * Maps a server thaw phase (`waking` / `host` / `restoring` / `ready`) to the 3-step rail index:
 * 0 = Host, 1 = Restore, 2 = Ready.
 */
export function thawStepIndex(phase: string | null | undefined): ThawStepIndex {
  switch (phase) {
    case "restoring":
    case "creating":
      return 1;
    case "ready":
    case "supervisor":
      return 2;
    default:
      return 0;
  }
}

/** Formats elapsed seconds since `since` as `m:ss` (e.g. `0:08`, `1:24`). */
export function formatElapsedSeconds(since: Date, now: Date = new Date()): string {
  const secs = Math.max(0, Math.floor((now.getTime() - since.getTime()) / 1000));
  const mins = Math.floor(secs / 60);
  const rem = secs % 60;
  return `${mins}:${rem < 10 ? "0" : ""}${rem}`;
}

/**
 * Decides whether to show the inline Time Machine card above the composer (Option A).
 *
 * Shown for explicit Time Machine waits (active turn, timed wait `until`, condition `detail`),
 * AND whenever a frozen sandbox is actively thawing (`phase` is non-frozen).
 * Quiet idle auto-freeze stays quiet: sidebar snowflake + composer placeholder only.
 */
export function shouldShowTimeMachineCard(
  frozen: FrozenState | null | undefined,
  isRunning: boolean,
): boolean {
  if (!frozen) return false;
  return isRunning || isTimeMachineThawing(frozen) || frozen.until !== null || Boolean(frozen.detail);
}

/**
 * Formats remaining wait duration until `until` relative to `now` (e.g. `~14m`, `~2h 10m`, `<1m`).
 * Returns `null` once `until` has passed.
 */
export function formatRemainingDuration(
  until: Date,
  language: string,
  now: Date = new Date(),
): string | null {
  const diffMs = until.getTime() - now.getTime();
  if (diffMs <= 0) return null;
  const totalMinutes = Math.ceil(diffMs / 60_000);
  const zh = language.toLowerCase().startsWith("zh");
  if (diffMs < 60_000) {
    return zh ? "少於 1 分鐘" : "<1m";
  }
  const hours = Math.floor(totalMinutes / 60);
  const minutes = totalMinutes % 60;
  if (hours === 0) {
    return zh ? `約 ${minutes} 分鐘` : `~${minutes}m`;
  }
  if (minutes === 0) {
    return zh ? `約 ${hours} 小時` : `~${hours}h`;
  }
  return zh ? `約 ${hours} 小時 ${minutes} 分鐘` : `~${hours}h ${minutes}m`;
}

/**
 * Formats the scheduled thaw time as HH:MM today, or weekday + HH:MM on another day.
 */
export function formatThawClock(at: Date, language: string, now: Date = new Date()): string {
  const sameDay = at.toDateString() === now.toDateString();
  return new Intl.DateTimeFormat(language, {
    ...(sameDay ? {} : { weekday: "short" as const }),
    hour: "2-digit",
    minute: "2-digit",
  }).format(at);
}
