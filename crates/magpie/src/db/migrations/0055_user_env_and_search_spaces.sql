alter table projects
    add column isolated boolean not null default false,
    add column search_space_id uuid;

alter table conversations
    add column search_space_id uuid;

create index conversations_person_search_space_idx
    on conversations (person, search_space_id)
    where deleted_at is null;

create table user_env (
    person text primary key references persons(person),
    claude_md text not null default '',
    skills_json jsonb not null default '{}'::jsonb,
    revision bigint not null default 1,
    updated_at timestamptz not null default now()
);

create table user_env_revisions (
    person text not null references persons(person),
    revision bigint not null,
    claude_md text not null,
    skills_json jsonb not null,
    updated_at timestamptz not null default now(),
    primary key (person, revision)
);
