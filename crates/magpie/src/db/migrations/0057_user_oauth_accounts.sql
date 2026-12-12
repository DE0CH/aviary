-- Per-user OAuth (BYOA) accounts: encrypted refresh/access tokens scoped strictly to (person, provider),
-- plus conversations.picked_auth_source ('org' | 'personal', default 'org').
create table user_oauth_accounts (
    person                 text        not null,
    provider               text        not null check (provider in ('google', 'claude')),
    email                  text        not null default '',
    plan                   text        not null default '',
    encrypted_token        bytea       not null,
    show_in_model_selector boolean     not null default true,
    connected_at           timestamptz not null default now(),
    updated_at             timestamptz not null default now(),
    primary key (person, provider)
);

alter table conversations
    add column picked_auth_source text not null default 'org'
    check (picked_auth_source in ('org', 'personal'));
