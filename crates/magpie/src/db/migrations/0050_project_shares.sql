create table project_shares (
    id text primary key,
    project_id uuid not null references projects(id),
    person text not null references persons(person),
    name text not null,
    snapshot_project_id uuid not null,
    created_at timestamptz not null default now(),
    revoked_at timestamptz
);

create index project_shares_project_live_idx on project_shares (project_id, created_at desc)
    where revoked_at is null;
