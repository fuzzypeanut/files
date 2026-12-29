-- The service reads the list of applied migrations and never changes it. Its role got the rights on every table.
DO $$
DECLARE
    runtime name := coalesce((SELECT rolname FROM pg_roles WHERE rolname = current_database() || '_r'),
                             current_database() || '_runtime');
BEGIN
    EXECUTE format('REVOKE INSERT, UPDATE, DELETE ON _sqlx_migrations FROM %I', runtime);
END $$;
