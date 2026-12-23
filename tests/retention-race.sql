-- Separate owners so the extension cannot mask a missing restore check.
INSERT INTO node (organization, owner, id, kind, name, name_key, trashed_at, trash_root)
SELECT 'retention-race', gen_random_uuid(), root, 'folder', label, label, clock_timestamp() - interval '31 days', root
FROM (VALUES (gen_random_uuid(), 'restored'), (gen_random_uuid(), 'extended')) AS roots(root, label);

BEGIN;
SELECT id FROM node WHERE organization='retention-race' FOR UPDATE;
DO $$
DECLARE
    deadline timestamptz := clock_timestamp() + interval '90 seconds';
BEGIN
    WHILE NOT EXISTS (SELECT FROM pg_stat_activity WHERE datname=current_database()
                      AND pg_backend_pid()=ANY(pg_blocking_pids(pid))) LOOP
        IF clock_timestamp() > deadline THEN RAISE EXCEPTION 'worker never reached the locked candidates'; END IF;
        PERFORM pg_sleep(0.1);
        PERFORM pg_stat_clear_snapshot();
    END LOOP;
END $$;
UPDATE node SET trash_root=NULL, trashed_at=NULL WHERE organization='retention-race' AND name='restored';
INSERT INTO retention (organization, actor, trash_days)
SELECT organization, owner, 60 FROM node WHERE organization='retention-race' AND name='extended';
COMMIT;
