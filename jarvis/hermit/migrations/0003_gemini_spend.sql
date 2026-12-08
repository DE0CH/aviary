-- Monthly Gemini API spend ledger for hermit-jarvis's real-time USD budget gate.
create table if not exists gemini_spend (
    id bigserial primary key,
    month text not null,
    recorded_at timestamptz not null default now(),
    conversation_id uuid not null,
    sandbox_id uuid not null,
    model text not null,
    input_tokens bigint not null,
    cached_input_tokens bigint not null,
    output_tokens bigint not null,
    cost_usd double precision not null
);

create index if not exists gemini_spend_month_idx on gemini_spend (month);
