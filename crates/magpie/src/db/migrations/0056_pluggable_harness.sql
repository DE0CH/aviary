-- Relax hardcoded harness enum CHECK constraints so new HarnessAdapter plugins do not require DB migrations.
alter table conversations drop constraint if exists conversations_picked_harness_check;
alter table conversations add constraint conversations_picked_harness_check
  check (length(btrim(picked_harness)) > 0);

alter table conversations drop constraint if exists conversations_harness_check;
alter table conversations add constraint conversations_harness_check
  check (length(btrim(harness)) > 0);

alter table conversations drop constraint if exists conversations_admitted_harness_check;
alter table conversations add constraint conversations_admitted_harness_check
  check (length(btrim(admitted_harness)) > 0);

alter table shares drop constraint if exists shares_harness_check;
alter table shares add constraint shares_harness_check
  check (length(btrim(harness)) > 0);
