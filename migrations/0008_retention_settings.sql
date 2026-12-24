-- Personal retention remains in the table read by the Files worker.
-- Existing rows were written as a complete form. Keep all values and distinguish
-- an explicit choice of 30 or 25 from a reset to the built-in default.
ALTER TABLE retention
    ADD COLUMN revision bigint NOT NULL DEFAULT 1 CHECK (revision BETWEEN 0 AND 9007199254740991),
    ADD COLUMN trash_selected boolean NOT NULL DEFAULT true,
    ADD COLUMN count_selected boolean NOT NULL DEFAULT true;

CREATE TABLE retention_request (
    organization text NOT NULL,
    actor uuid NOT NULL,
    request_id uuid NOT NULL,
    request jsonb NOT NULL,
    response jsonb NOT NULL,
    PRIMARY KEY (organization, actor, request_id)
);
