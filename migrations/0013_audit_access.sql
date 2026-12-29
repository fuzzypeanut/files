-- Who received or lost access to an item, and with which role: an account or group ID, never a name.
ALTER TABLE files_audit
    ADD COLUMN subject text CHECK (length(subject) BETWEEN 1 AND 128),
    ADD COLUMN role text CHECK (role IN ('viewer','editor'));
