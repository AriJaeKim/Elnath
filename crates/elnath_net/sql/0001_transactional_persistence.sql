-- PostgreSQL 18.7. One world per schema, one crate per repair.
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
-- TransactionalStore::reverse takes an original tx_id. In one SERIALIZABLE
-- transaction lock that group, return its existing reversal ID if any, or
-- insert a new group referencing it. Copy each leg with its sign inverted
-- and apply those actor deltas to actor_credits. Never change the receipt,
-- crate, bridge, witness records or previous postings. COMMIT before reply.
-- After serialization, concurrent uniqueness or uncertain commit outcomes,
-- restart with the idempotency lookup. Read snapshot() at one MVCC snapshot.
-- Grant the adapter SELECT/INSERT on history and UPDATE only on actor_credits.

BEGIN;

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
    UNIQUE (crate_id, tx_id)
);

CREATE TABLE consumed_crates (
    crate_id uint64 NOT NULL,
    tx_id bigint NOT NULL UNIQUE,
    PRIMARY KEY (crate_id),
    FOREIGN KEY (crate_id, tx_id) REFERENCES operation_receipts (crate_id, tx_id)
);

-- No row until the repair commits. The crate points at the opening receipt.
CREATE TABLE bridge_state (
    crate_id uint64 PRIMARY KEY REFERENCES consumed_crates (crate_id),
    installed smallint NOT NULL CHECK (installed = 2),
    is_open boolean NOT NULL CHECK (is_open)
);

CREATE TABLE actor_credits (
    actor_id text PRIMARY KEY CHECK (actor_id IN ('A', 'B')),
    balance uint64 NOT NULL
);

CREATE TABLE npc_memories (
    npc_id text NOT NULL CHECK (npc_id = 'Potter'),
    crate_id uint64 NOT NULL REFERENCES consumed_crates (crate_id),
    actor_id text NOT NULL REFERENCES actor_credits (actor_id),
    PRIMARY KEY (npc_id, crate_id, actor_id)
);

-- One asset (repair credit). Signed legs, one per account per transaction.
CREATE TABLE ledger_postings (
    tx_id bigint NOT NULL REFERENCES ledger_transactions (tx_id),
    account text NOT NULL CHECK (account IN ('repair_fund', 'A', 'B')),
    amount bigint NOT NULL CHECK (amount <> 0),
    reversal_of bigint REFERENCES ledger_transactions (tx_id),
    PRIMARY KEY (tx_id, account),
    UNIQUE (reversal_of, account)
);

-- A row CHECK cannot see the other legs. Validate the complete group at
-- commit, including empty groups and attempted additions to previous groups.
CREATE FUNCTION check_posting_group() RETURNS trigger LANGUAGE plpgsql AS $$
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

CREATE FUNCTION forbid_ledger_edits() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'Ledger history is append-only. Post a reversal instead.';
END;
$$;

CREATE TRIGGER immutable_transactions BEFORE UPDATE OR DELETE ON ledger_transactions
    FOR EACH ROW EXECUTE FUNCTION forbid_ledger_edits();
CREATE TRIGGER immutable_postings BEFORE UPDATE OR DELETE ON ledger_postings
    FOR EACH ROW EXECUTE FUNCTION forbid_ledger_edits();

COMMIT;
