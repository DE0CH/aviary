import type { FrozenState } from "@/stores/session-store";

/**
 * Decides whether to show the inline Time Machine card above the composer (Option B).
 *
 * Shown for explicit Time Machine waits: an active turn that is frozen, a timed wait (`until`),
 * or a condition wait with a human-readable `detail` (e.g. GitHub CI).
 * Quiet idle auto-freeze (no running turn, no `until`, no `detail`) stays quiet: sidebar snowflake
 * plus a subtle composer placeholder only.
 */
export function shouldShowTimeMachineCard(
  frozen: FrozenState | null | undefined,
  isRunning: boolean,
): boolean {
  if (!frozen) return false;
  return isRunning || frozen.until !== null || Boolean(frozen.detail);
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
