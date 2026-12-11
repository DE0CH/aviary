-- Tracks when a Time Machine / frozen sandbox thaw fell back to a fresh container boot from `/workspace` because
-- restoring frozen RAM failed (e.g. gVisor mount/spec mismatch across sandboxd upgrades), so callers can re-deliver
-- the wakeup prompt instead of leaving the session failed or idle.
alter table sandboxes add column if not exists thaw_fallback boolean not null default false;
