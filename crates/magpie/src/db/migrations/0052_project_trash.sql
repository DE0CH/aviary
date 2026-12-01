alter table outbox drop constraint outbox_kind_check;
alter table outbox add constraint outbox_kind_check check (kind in (
    'release_sandbox', 'delete_workspace', 'delete_project'
));

create index projects_person_deleted_idx on projects (person, deleted_at desc, id desc)
    where deleted_at is not null;
create index projects_purge_idx on projects (deleted_at)
    where deleted_at is not null;
