-- The empty scope is reserved for the installation. An organization always
-- comes from a verified, nonempty delegation. No limits on upgrade.
CREATE TABLE retention_policy (
    scope text PRIMARY KEY,
    revision bigint NOT NULL DEFAULT 0 CHECK (revision BETWEEN 0 AND 9007199254740991),
    limits jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(limits) = 'object')
);
INSERT INTO retention_policy (scope) VALUES ('');

-- Retain the old rules during the grace period. A second, shorter limit
-- cannot cancel the protection from an earlier change.
CREATE TABLE retention_protection (
    scope text NOT NULL REFERENCES retention_policy,
    revision bigint NOT NULL,
    prior_limits jsonb NOT NULL,
    until_at timestamptz NOT NULL,
    PRIMARY KEY (scope, revision)
);
CREATE INDEX retention_protection_expiry ON retention_protection (until_at);

-- Deliberately contains neither paths nor file identifiers. The notice is
-- visible even to a member who next signs in after the grace period.
CREATE TABLE retention_notice (
    organization text NOT NULL,
    actor uuid NOT NULL,
    until_at timestamptz NOT NULL,
    PRIMARY KEY (organization, actor, until_at)
);

-- Actor and route are part of the key. A confirmation stores an opaque
-- fingerprint of the impact, never a list of affected files or members.
CREATE TABLE retention_policy_request (
    scope text NOT NULL REFERENCES retention_policy,
    actor uuid NOT NULL,
    request_id uuid NOT NULL,
    request jsonb NOT NULL,
    response jsonb NOT NULL,
    confirmation uuid UNIQUE,
    impact text CHECK (impact ~ '^[0-9a-f]{64}$'),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (scope, actor, request_id),
    CHECK ((confirmation IS NULL) = (impact IS NULL))
);
CREATE INDEX retention_policy_request_expiry ON retention_policy_request (created_at);
