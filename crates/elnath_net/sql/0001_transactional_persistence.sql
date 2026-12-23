-- PostgreSQL 18.7. One world per schema, one crate per repair.
-- This file has no transaction control. The migration runner must apply it
-- and record it in schema_migrations inside one transaction. Before that it
-- must put the existing world schema first in search_path. The statement below
-- then narrows search_path until that transaction ends, so the runner must
-- schema-qualify schema_migrations.
--
-- TransactionalStore::commit takes an approved Delivery from elnath_sim.
-- BEGIN ISOLATION LEVEL SERIALIZABLE. Look up (actor_id, operation_id)
-- first. Compare crate_id, action, claim, maker and tick (carrier = actor_id).
-- An exact match returns the stored Receipt, any difference is PayloadConflict.
-- Otherwise insert a ledger transaction and receipt, then claim consumed_crates.
-- On a duplicate crate roll back EVERYTHING and return CrateAlreadyConsumed.
-- Insert the open bridge and one Potter memory per distinct contributor. Lock
-- credit rows in actor order, add one per contributor and append matching legs
-- against repair_fund. COMMIT before publishing state or acknowledging delivery.
--
-- TransactionalStore::reverse takes original_tx_id. In one SERIALIZABLE
-- transaction run SELECT pg_advisory_xact_lock(original_tx_id) before the
-- reversal lookup. Return the existing reversal ID if any, or
-- insert a new group referencing it. Copy each leg with its sign inverted
-- and apply those actor deltas to actor_credits. Never change the receipt,
-- crate, bridge, witness records or previous postings. COMMIT before reply.
-- After serialization, concurrent uniqueness or uncertain commit outcomes,
-- restart with the idempotency lookup. Read snapshot() at one MVCC snapshot.
-- Grant the adapter SELECT/INSERT on history and SELECT, UPDATE (balance)
-- on actor_credits. Omit never-credited actors from the Rust snapshot.

-- SET search_path FROM CURRENT copies this value into each trigger function.
-- A writer in another schema cannot redirect the checks to other tables.
-- PostgreSQL searches pg_temp first unless the path names it, so name it last.
SELECT set_config('search_path', quote_ident(current_schema()) || ', pg_temp', true);

CREATE DOMAIN uint64 AS numeric
    CHECK (VALUE BETWEEN 0 AND 18446744073709551615 AND VALUE = trunc(VALUE));

CREATE TABLE ledger_transactions (
    tx_id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    reversal_of bigint UNIQUE REFERENCES ledger_transactions (tx_id),
    CHECK (reversal_of < tx_id)
);

CREATE TABLE operation_receipts (
    actor_id text NOT NULL CHECK (actor_id IN ('A', 'B')),
    operation_id uint64 NOT NULL,
    crate_id uint64 NOT NULL,
    action text NOT NULL CHECK (action IN ('Deliver', 'DeliverAt')),
    claim uint64 NOT NULL CHECK (claim > 0 AND (action = 'DeliverAt' OR claim = 1)),
    maker text CHECK (maker IN ('A', 'B')),
    tick uint64 NOT NULL,
    tx_id bigint NOT NULL UNIQUE REFERENCES ledger_transactions (tx_id),
    PRIMARY KEY (actor_id, operation_id),
    UNIQUE (crate_id),
    UNIQUE (crate_id, tx_id)
);

CREATE TABLE consumed_crates (
    crate_id uint64 NOT NULL,
    tx_id bigint NOT NULL UNIQUE,
    PRIMARY KEY (crate_id),
    UNIQUE (crate_id, tx_id),
    FOREIGN KEY (crate_id, tx_id) REFERENCES operation_receipts (crate_id, tx_id)
);

-- No row until the repair commits. The crate points at the opening receipt.
CREATE TABLE bridge_state (
    crate_id uint64 PRIMARY KEY,
    tx_id bigint NOT NULL UNIQUE,
    installed smallint NOT NULL CHECK (installed = 2),
    is_open boolean NOT NULL CHECK (is_open),
    FOREIGN KEY (crate_id, tx_id) REFERENCES consumed_crates (crate_id, tx_id)
);

CREATE TABLE actor_credits (
    actor_id text PRIMARY KEY CHECK (actor_id IN ('A', 'B')),
    balance uint64 NOT NULL
);

INSERT INTO actor_credits (actor_id, balance) VALUES ('A', 0), ('B', 0) ON CONFLICT DO NOTHING;

CREATE TABLE npc_memories (
    npc_id text NOT NULL CHECK (npc_id = 'Potter'),
    crate_id uint64 NOT NULL,
    tx_id bigint NOT NULL,
    actor_id text NOT NULL REFERENCES actor_credits (actor_id),
    FOREIGN KEY (crate_id, tx_id) REFERENCES consumed_crates (crate_id, tx_id),
    PRIMARY KEY (npc_id, crate_id, actor_id)
);

-- check_posting_group looks up each delivery's witnesses by these columns.
CREATE INDEX npc_memories_tx_actor ON npc_memories (tx_id, actor_id);

-- One asset (repair credit). Signed legs, one per account per transaction.
CREATE TABLE ledger_postings (
    tx_id bigint NOT NULL REFERENCES ledger_transactions (tx_id),
    account text NOT NULL CHECK (account IN ('repair_fund', 'A', 'B')),
    amount bigint NOT NULL CHECK (amount <> 0),
    reversal_of bigint REFERENCES ledger_transactions (tx_id),
    PRIMARY KEY (tx_id, account),
    UNIQUE (reversal_of, account)
);

-- check_balance sums one account without reading other accounts' history.
CREATE INDEX ledger_postings_account ON ledger_postings (account) INCLUDE (amount);

-- Reconcile only the account this row touched. The repair fund has no cached
-- balance. A missing actor row also fails.
CREATE FUNCTION check_balance() RETURNS trigger LANGUAGE plpgsql
    SET search_path FROM CURRENT AS $$
DECLARE
    touched text;
BEGIN
    -- Keep separate branches. NEW has only one of these two columns.
    IF TG_TABLE_NAME = 'ledger_postings' THEN
        touched := NEW.account;
    ELSE
        touched := NEW.actor_id;
    END IF;
    IF touched <> 'repair_fund'
       AND (SELECT balance FROM actor_credits WHERE actor_id = touched) IS DISTINCT FROM
           (SELECT coalesce(sum(amount), 0) FROM ledger_postings WHERE account = touched) THEN
        RAISE EXCEPTION 'Actor % credits disagree with posting history', touched;
    END IF;
    RETURN NULL;
END;
$$;

-- A row CHECK cannot see the other legs. Validate the complete group at
-- commit, including empty groups and attempted additions to previous groups.
CREATE FUNCTION check_posting_group() RETURNS trigger LANGUAGE plpgsql
    SET search_path FROM CURRENT AS $$
DECLARE
    original bigint;
    delivery operation_receipts%ROWTYPE;
BEGIN
    SELECT reversal_of INTO STRICT original FROM ledger_transactions WHERE tx_id = NEW.tx_id;
    IF (SELECT count(*) < 2 OR sum(amount) <> 0 OR
               bool_or(reversal_of IS DISTINCT FROM original)
        FROM ledger_postings WHERE tx_id = NEW.tx_id) THEN
        RAISE EXCEPTION 'Invalid or unbalanced posting group %', NEW.tx_id;
    END IF;
    SELECT * INTO STRICT delivery FROM operation_receipts
        WHERE tx_id = coalesce(original, NEW.tx_id);
    IF original IS NULL THEN
        IF NOT EXISTS (SELECT 1 FROM consumed_crates
                       WHERE tx_id = NEW.tx_id AND crate_id = delivery.crate_id)
           OR NOT EXISTS (SELECT 1 FROM bridge_state WHERE tx_id = NEW.tx_id) THEN
            RAISE EXCEPTION 'Missing crate or bridge for delivery %', NEW.tx_id;
        END IF;
        -- The two seeded actors are the complete flooded-road roster. Require
        -- exactly one witness per distinct contributor, even on later inserts.
        IF EXISTS (
            SELECT 1 FROM actor_credits AS c
            WHERE (c.actor_id = delivery.actor_id OR c.actor_id IS NOT DISTINCT FROM delivery.maker)
                <> EXISTS (SELECT 1 FROM npc_memories
                           WHERE tx_id = NEW.tx_id AND actor_id = c.actor_id)
        ) THEN
            RAISE EXCEPTION 'Witnesses disagree with delivery %', NEW.tx_id;
        END IF;
        IF EXISTS (
            SELECT 1 FROM ledger_postings
            WHERE tx_id = NEW.tx_id AND amount <> CASE
                WHEN account = 'repair_fund' THEN
                    CASE WHEN delivery.maker IS NULL OR delivery.maker = delivery.actor_id
                         THEN -1 ELSE -2 END
                WHEN account = delivery.actor_id OR account = delivery.maker THEN 1
                ELSE 0 END
        ) THEN
            RAISE EXCEPTION 'Postings disagree with delivery %', NEW.tx_id;
        END IF;
    ELSIF EXISTS (SELECT 1 FROM operation_receipts WHERE tx_id = NEW.tx_id)
       OR EXISTS (
            SELECT account, -amount FROM ledger_postings WHERE tx_id = original
            EXCEPT
            SELECT account, amount FROM ledger_postings WHERE tx_id = NEW.tx_id
       ) THEN
        RAISE EXCEPTION 'Invalid reversal of %', original;
    END IF;
    RETURN NULL;
END;
$$;

CREATE CONSTRAINT TRIGGER balanced_transaction AFTER INSERT ON ledger_transactions
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION check_posting_group();
CREATE CONSTRAINT TRIGGER balanced_postings AFTER INSERT ON ledger_postings
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION check_posting_group();
CREATE CONSTRAINT TRIGGER receipt_group AFTER INSERT ON operation_receipts
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION check_posting_group();
CREATE CONSTRAINT TRIGGER witness_group AFTER INSERT ON npc_memories
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION check_posting_group();
CREATE CONSTRAINT TRIGGER posting_balance AFTER INSERT ON ledger_postings
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION check_balance();
CREATE CONSTRAINT TRIGGER actor_balance AFTER INSERT OR UPDATE ON actor_credits
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION check_balance();

CREATE FUNCTION forbid_ledger_edits() RETURNS trigger LANGUAGE plpgsql
    SET search_path FROM CURRENT AS $$
BEGIN
    RAISE EXCEPTION 'Ledger history is append-only. Post a reversal instead.';
END;
$$;

CREATE TRIGGER immutable_history BEFORE UPDATE OR DELETE ON operation_receipts
    FOR EACH ROW EXECUTE FUNCTION forbid_ledger_edits();
CREATE TRIGGER preserve_history BEFORE TRUNCATE ON operation_receipts
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_ledger_edits();
CREATE TRIGGER immutable_history BEFORE UPDATE OR DELETE ON consumed_crates
    FOR EACH ROW EXECUTE FUNCTION forbid_ledger_edits();
CREATE TRIGGER preserve_history BEFORE TRUNCATE ON consumed_crates
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_ledger_edits();
CREATE TRIGGER immutable_history BEFORE UPDATE OR DELETE ON bridge_state
    FOR EACH ROW EXECUTE FUNCTION forbid_ledger_edits();
CREATE TRIGGER preserve_history BEFORE TRUNCATE ON bridge_state
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_ledger_edits();
CREATE TRIGGER immutable_history BEFORE UPDATE OR DELETE ON npc_memories
    FOR EACH ROW EXECUTE FUNCTION forbid_ledger_edits();
CREATE TRIGGER preserve_history BEFORE TRUNCATE ON npc_memories
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_ledger_edits();
CREATE TRIGGER immutable_history BEFORE UPDATE OR DELETE ON ledger_transactions
    FOR EACH ROW EXECUTE FUNCTION forbid_ledger_edits();
CREATE TRIGGER preserve_history BEFORE TRUNCATE ON ledger_transactions
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_ledger_edits();
CREATE TRIGGER immutable_history BEFORE UPDATE OR DELETE ON ledger_postings
    FOR EACH ROW EXECUTE FUNCTION forbid_ledger_edits();
CREATE TRIGGER preserve_history BEFORE TRUNCATE ON ledger_postings
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_ledger_edits();
-- Balances change with every posting, so UPDATE stays allowed. The deferred
-- actor_balance trigger checks each one. The two seeded rows must survive.
CREATE TRIGGER preserve_actor BEFORE DELETE ON actor_credits
    FOR EACH ROW EXECUTE FUNCTION forbid_ledger_edits();
CREATE TRIGGER preserve_history BEFORE TRUNCATE ON actor_credits
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_ledger_edits();
