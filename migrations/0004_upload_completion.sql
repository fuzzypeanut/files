-- Keep the result with the retained file revision so a lost response can be recovered.
CREATE TABLE upload_completion (
    id uuid PRIMARY KEY,
    organization text NOT NULL,
    actor uuid NOT NULL,
    node uuid NOT NULL REFERENCES node(id) ON DELETE CASCADE,
    blob uuid NOT NULL REFERENCES blob(id) ON DELETE CASCADE,
    bytes bigint NOT NULL CHECK (bytes >= 0)
);
CREATE INDEX upload_completion_node ON upload_completion(node);
CREATE INDEX upload_completion_blob ON upload_completion(blob);
