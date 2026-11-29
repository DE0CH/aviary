-- The supervisor process that opened an agent-started turn (AgentTurnRequest.by, or the heartbeat that named the
-- turn), null from an older supervisor: as commands.acked_by_* for a person's turn, only a process started after it
-- can have lost the turn (magpie 8.5 rule 2; a heartbeat built before the turn opened can land after it).
alter table turns add column opened_by_boot text, add column opened_by_restarts integer;
