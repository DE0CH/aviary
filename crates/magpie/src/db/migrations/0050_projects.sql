create table projects (
    id uuid primary key,
    person text not null references persons(person),
    name text not null,
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now(),
    deleted_at timestamptz
);

create index projects_person_active_idx on projects (person, updated_at desc) where deleted_at is null;

alter table conversations add column project_id uuid references projects(id);

create index conversations_person_project_idx on conversations (person, project_id, activity_at desc)
    where deleted_at is null and project_id is not null;

alter table changes drop constraint changes_type_check;
alter table changes add constraint changes_type_check check (type in (
    'conversation_upserted', 'conversation_removed',
    'project_upserted', 'project_removed',
    'turn', 'sandbox', 'ask', 'ask_resolved', 'timeline_replaced'
));
