-- Add Google Antigravity CLI (`antigravity`) as a third harness beside Claude Code and Qwen Code.
alter table conversations drop constraint if exists conversations_picked_harness_check;
alter table conversations add constraint conversations_picked_harness_check
  check (picked_harness in ('claude', 'qwen', 'antigravity'));

alter table conversations drop constraint if exists conversations_harness_check;
alter table conversations add constraint conversations_harness_check
  check (harness in ('claude', 'qwen', 'antigravity'));

alter table conversations drop constraint if exists conversations_admitted_harness_check;
alter table conversations add constraint conversations_admitted_harness_check
  check (admitted_harness in ('claude', 'qwen', 'antigravity'));

alter table shares drop constraint if exists shares_harness_check;
alter table shares add constraint shares_harness_check
  check (harness in ('claude', 'qwen', 'antigravity'));
