-- Generational atomic checkpoints (Priority 1E Tier 4): each committed row couples
-- RAM, scratch, workspace snapshot ref, and transcript cursor into one immutable tuple.
create table if not exists sandbox_checkpoints (
    sandbox_id uuid not null references sandboxes(id) on delete cascade,
    gen bigint not null,
    taken_at timestamptz not null default now(),
    bucket text not null,
    ram_object text not null,
    scratch_object text not null,
    workspace_snapshot_ref text not null default '',
    transcript_cursor bigint not null default 0,
    key_sealed text not null,
    primary key (sandbox_id, gen)
);

create index if not exists sandbox_checkpoints_latest_idx
    on sandbox_checkpoints (sandbox_id, gen desc);
