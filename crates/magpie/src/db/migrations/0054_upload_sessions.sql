-- Resumable chunked chat upload sessions (tus v1.0.0 -> S3 Multipart).
-- Multi-replica stateless: every chunk updates the persisted byte offset, incremental SHA-256 state,
-- completed S3 multipart part list, and any < 5 MiB pending tail.
create table upload_sessions (
  id                  uuid primary key,
  person              text not null references persons,
  name                text not null,
  mime                text not null,
  length              bigint not null,
  bytes_received      bigint not null default 0,
  s3_key              text not null,
  s3_upload_id        text,
  parts               jsonb not null default '[]'::jsonb,
  tail                bytea not null default ''::bytea,
  sha256_state        bytea not null,
  completed_upload_id uuid references uploads(id) on delete set null,
  created_at          timestamptz not null default now(),
  updated_at          timestamptz not null default now()
);
create index upload_sessions_updated on upload_sessions (updated_at);
