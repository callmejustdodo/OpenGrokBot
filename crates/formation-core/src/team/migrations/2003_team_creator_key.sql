-- The team creator's iroh identity (TASK-047). Version 2003, in B's range
-- 2000-2999, applied after 2002. No transaction or PRAGMA statements, as in
-- 2000: the runner applies each version once, in its own transaction.
--
-- A team whose creator's Mac is reached over iroh keeps the creator's identity,
-- `iroh:` and the key in 64 lowercase hex digits, the text `peer::iroh::whois_for`
-- writes. Such a row has an empty `creator_host` and a placeholder
-- `creator_port` that nothing reads (the column's CHECK needs one). A tailnet
-- team, and every row from before this version, has NULL here and reaches the
-- creator at `creator_host` and `creator_port` as before.
--
-- Only a column is added: no table is rebuilt, and an existing team row keeps
-- every value it had.
ALTER TABLE team ADD COLUMN creator_key TEXT
    CHECK (creator_key IS NULL OR (length(creator_key) = 69 AND substr(creator_key, 1, 5) = 'iroh:'));
