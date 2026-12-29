#!/usr/bin/env bash
# Disposable Files verification: the real Authorization service, PostgreSQL over TLS and an isolated
# self-hosted S3-compatible server (versitygw, test-only) over TLS with a POSIX backend. Synthetic data only.
# Run it through tests/compat.sh, which fetches the platform pinned in compat/suite.json (FP_PLATFORM_DIR:
# Authorization, the PostgreSQL deployment, the design system and the Shell's browser fixture) and builds the images.
set -euo pipefail
cd "$(dirname "$0")/.."
platform=$(cd "${FP_PLATFORM_DIR:?Set FP_PLATFORM_DIR to a platform checkout, or run bash tests/compat.sh}" && pwd)
root=$(mktemp -d "${TMPDIR:-/tmp}/fp-files-test.XXXXXXXX")
project="fp-files-$(basename "$root" | cut -d . -f 2 | tr '[:upper:]' '[:lower:]')"
export FP_SECRETS_DIR="$root"
postgres=postgres@sha256:64c8b0d31e4ab6ea665e8426ea406a94bf52de3c05b3a4a8bf713704eefa9328
python=python@sha256:168d3a5d10f2152f8e8d77b6843ac82c22a846cfefeef7afdf9aa630404e82a7
storage_image=versity/versitygw@sha256:8319a530d08d537426e2f855bae5280709795dc73a3f0c347973ef915d6343c5
authorization=${FP_TEST_AUTHORIZATION_IMAGE:?Set FP_TEST_AUTHORIZATION_IMAGE, or run bash tests/compat.sh}
files=${FP_TEST_FILES_IMAGE:?Set FP_TEST_FILES_IMAGE, or run bash tests/compat.sh}
tests="$PWD/tests"
network="${project}_postgres"
# Object data lives on a disposable Docker volume (disk-backed; a tmpfs would count against the server's memory).
volume="${project}-storage"
compose() { docker compose -p "$project" -f "$platform/components/deploy/compose.yaml" -f "$platform/components/deploy/tests/compose.test.yaml" "$@"; }
as_owner() { compose exec -T postgres sh -ec 'PGPASSWORD="$(cat /fixture/second-migration)" psql -X -Atq -U fp_files_m -d fp_files -v ON_ERROR_STOP=1'; }
as_admin() { compose exec -T postgres sh -ec 'PGPASSWORD="$(cat /run/fp/admin-password)" psql -X -Atq -U postgres -d fp_files -v ON_ERROR_STOP=1'; }
as_runtime() { compose exec -T postgres sh -ec 'PGPASSWORD="$(cat /fixture/second-runtime)" psql -X -Atq -U fp_files_r -d "${1:-fp_files}" -v ON_ERROR_STOP=1' sh "$@"; }
cleanup() {
    docker rm -f "$project-files" "$project-files-second" "$project-remove" "$project-authorization" "$project-storage" "$project-host" "$project-identity" >/dev/null 2>&1 || true
    compose down --volumes >/dev/null 2>&1 || true
    docker volume rm "$volume" >/dev/null 2>&1 || true
    docker run --rm --network none -v "$root:/fixture" --entrypoint sh "$postgres" -ec 'find /fixture -mindepth 1 -delete'
    rmdir "$root"
}
trap cleanup EXIT
docker run --rm --network none -v "$root:/fixtures" -v "$platform/components/deploy/tests:/tests:ro" \
    --entrypoint sh "$postgres" /tests/make-fixtures.sh
# The storage server certificate, signed by the disposable fixture CA, and its POSIX data directory.
docker run --rm --network none -v "$root:/fixtures" --entrypoint sh "$postgres" -ec '
    umask 077; mkdir -p /fixtures/storage-tls
    openssl req -new -newkey rsa:2048 -nodes -subj "/CN=storage" -keyout /fixtures/storage-tls/tls.key -out /fixtures/storage-tls/tls.csr 2>/dev/null
    printf "subjectAltName=DNS:storage\nextendedKeyUsage=serverAuth\nbasicConstraints=critical,CA:FALSE\n" > /fixtures/storage-tls/ext
    openssl x509 -req -in /fixtures/storage-tls/tls.csr -CA /fixtures/ca/cert -CAkey /fixtures/ca/key -CAcreateserial -days 2 \
        -extfile /fixtures/storage-tls/ext -out /fixtures/storage-tls/tls.crt 2>/dev/null
    openssl rand -hex 20 > /fixtures/storage-tls/access; openssl rand -hex 32 > /fixtures/storage-tls/secret
    mkdir -p /fixtures/identity-tls
    openssl req -new -newkey rsa:2048 -nodes -subj "/CN=identity" -keyout /fixtures/identity-tls/tls.key -out /fixtures/identity-tls/tls.csr 2>/dev/null
    printf "subjectAltName=DNS:identity\nextendedKeyUsage=serverAuth\nbasicConstraints=critical,CA:FALSE\n" > /fixtures/identity-tls/ext
    openssl x509 -req -in /fixtures/identity-tls/tls.csr -CA /fixtures/ca/cert -CAkey /fixtures/ca/key -CAcreateserial -days 2 \
        -extfile /fixtures/identity-tls/ext -out /fixtures/identity-tls/tls.crt 2>/dev/null
    chown -R 999:999 /fixtures/storage-tls /fixtures/identity-tls'
docker volume create "$volume" >/dev/null
docker run --rm --network none -v "$volume:/data" --entrypoint sh "$postgres" -ec \
    'mkdir -p /data/fuzzypeanut-files /data/fuzzypeanut-external && chown -R 999:999 /data && chmod 0700 /data'
fixture() {
    docker run --rm --network "$network" --user 999:999 -v "$root/client:/fixture" -v "$volume:/storage" \
        -v "$tests:/tests:ro" -e FP_PROJECT="$project" "$python" python -B /tests/files.py "$@"
}
compose up -d --wait postgres
docker run --rm --network none --user 999:999 -v "$root/storage-tls:/s:ro" -v "$root/client:/fixture" "$python" python -c '
import json
credential={"accessKeyId":open("/s/access").read().strip(),"secretAccessKey":open("/s/secret").read().strip()}
open("/fixture/files-storage-credential","w").write(json.dumps(credential))
# TEST FIXTURE ONLY (PRD 0048 increment 2): the "external" destination is a second bucket of the same test server, and
# "denied" names a host that Files'"'"' network does not admit.
open("/fixture/files-external-storage-credential","w").write(json.dumps({"fixture-external":credential,"denied":credential}))'
fixture prepare
compose exec -T postgres sh -ec 'export PGUSER=postgres PGPASSWORD="$(cat /run/fp/admin-password)"
    sh /etc/fp/provision-db.sh authorization /fixture/first-migration /fixture/first-runtime >/dev/null
    sh /etc/fp/provision-db.sh files /fixture/second-migration /fixture/second-runtime application >/dev/null'
run_authority() {
    docker run --rm --network "$network" --user 999:999 -v "$root/client:/fixture:ro" \
        -e FP_DATABASE_URL_FILE=/fixture/authorization-migration "$authorization" "$@"
}
run_authority migrate
run_authority workload-key admit files-test fixture-issuer /fixture/issuer.pub
# The Files workload signs its recipient-directory proofs with its readiness key.
run_authority workload-key admit files-test "fp.workload.$(printf "%064d" 0)" /fixture/readiness.pub
for org in org-first org-second; do run_authority install-policy files-test "$org" 0 "/fixture/policy-$org"; done
# TEST FIXTURE ONLY: Identity's private sharing-names projection for Authorization's recipient broker.
docker run -d --name "$project-identity" --network "$network" --network-alias identity --user 999:999 --read-only \
    -v "$root/identity-tls:/tls:ro" -v "$root/client/identity-names.json:/names.json:ro" -v "$tests/identity_stub.py:/identity_stub.py:ro" \
    "$python" python -B /identity_stub.py /names.json >/dev/null
docker run -d --name "$project-authorization" --network "$network" --network-alias fp-client \
    --user 999:999 -v "$root/client:/run/fp:ro" -v "$root/client:/fixture:ro" -e FP_DATABASE_URL_FILE=/run/fp/authorization-runtime \
    -e FP_WORKLOAD_TRUST_FILE=/run/fp/trust -e FP_INSTALLATION_CEILING_FILE=/run/fp/ceiling \
    -e FP_DELEGATION_ISSUER=fixture-issuer -e FP_SETTINGS_GATEWAY_ISSUER=admin-gateway -e FP_SETTINGS_ADMIN_ORGANIZATION=org-first \
    -e FP_GROUP_CHECK_POLICY_FILE=/fixture/group-admission.json \
    -e FP_SHARING_DIRECTORY_ADMISSION_FILE=/run/fp/sharing-admission.json -e FP_SHARING_IDENTITY_ORIGIN=https://identity:8443 \
    -e FP_SHARING_IDENTITY_CA_FILE=/run/fp/ca.crt -e FP_SHARING_IDENTITY_KEY_FILE=/run/fp/sharing-identity.key \
    -e FP_SHARING_CURSOR_KEY_FILE=/run/fp/sharing-cursor.key "$authorization" >/dev/null
docker run -d --name "$project-storage" --network "$network" --network-alias storage --user 999:999 \
    --read-only --cap-drop ALL --security-opt no-new-privileges --memory 256m --cpus 1 \
    -v "$volume:/data" -v "$root/storage-tls:/tls:ro" \
    --entrypoint sh "$storage_image" -ec 'export ROOT_ACCESS_KEY="$(cat /tls/access)" ROOT_SECRET_KEY="$(cat /tls/secret)"
        exec versitygw --port :7070 --cert /tls/tls.crt --key /tls/tls.key --quiet posix /data' >/dev/null
# Run the real forward migration on the previous schema with data before the clean install.
if [ "${FP_TEST_SUITE:-api}" = api ]; then
    {
        echo 'BEGIN;'
        cat migrations/000[1-7]_*.sql
        cat <<'SQL'
INSERT INTO retention VALUES
    ('one','153cf640-daf7-40d1-a7ce-419a42baf990',31,7,64),
    ('two','153cf640-daf7-40d1-a7ce-419a42baf990',30,25,NULL);
INSERT INTO quota(organization,owner,bytes) VALUES ('one','153cf640-daf7-40d1-a7ce-419a42baf990',1234567);
CREATE TEMP TABLE prior_choices AS TABLE retention;
CREATE TEMP TABLE prior_quotas AS TABLE quota;
SQL
        cat migrations/0008_retention_settings.sql
        cat <<'SQL'
INSERT INTO retention_request VALUES ('one','153cf640-daf7-40d1-a7ce-419a42baf990',
    'bc63fc22-7b6d-4b8a-bc75-5045fce93eaf','{}','{"revision":1}');
SQL
        cat migrations/0009_retention_receipts.sql
        cat migrations/0010_retention_policy.sql
        cat <<'SQL'
DO $$
BEGIN
    IF (SELECT count(*) FROM retention) <> 2 OR EXISTS (
        SELECT FROM retention WHERE revision<>1 OR NOT trash_selected OR NOT count_selected
    ) OR EXISTS (
        TABLE prior_choices EXCEPT SELECT organization,actor,trash_days,keep_revisions,revision_days FROM retention
    ) OR EXISTS (TABLE prior_quotas EXCEPT TABLE quota) OR EXISTS (TABLE quota EXCEPT TABLE prior_quotas)
      OR (SELECT count(*) FROM retention_policy) <> 1
      OR NOT EXISTS (SELECT FROM retention_policy WHERE scope='' AND revision=0 AND limits='{}')
      OR EXISTS (SELECT FROM retention_protection) OR EXISTS (SELECT FROM retention_notice)
      OR (SELECT count(*) FROM retention_request WHERE response='{"revision":1}' AND created_at=now()) <> 1 THEN
        RAISE EXCEPTION 'retention upgrade changed choices, quotas or history';
    END IF;
END $$;
ROLLBACK;
SQL
    } | as_owner >/dev/null
    echo 'PASS upgrading a populated database preserves personal choices (including defaults), quotas and tenant isolation'
fi
docker run --rm --network "$network" -v "$root/client:/fixture:ro" -e FP_DATABASE_URL_FILE=/fixture/files-migration "$files" migrate
# start_files [SUFFIX]: another instance on the same database and storage, which gets no requests.
start_files() {
    docker run -d --name "$project-files${1:-}" --network "$network" --network-alias "client${1:-}" \
        --read-only --cap-drop ALL --security-opt no-new-privileges --memory 256m --memory-swap 256m --cpus 1 \
        -v "$root/client:/run/fp/workload:ro" \
        -v "$root/client/files-storage-credential:/run/fp/application/secrets/files-storage-credential:ro" \
        -v "$root/client/files-object-storage.json:/run/fp/application/egress/files-object-storage.json:ro" \
        -v "$root/client/files-external-storage-credential:/run/fp/application/secrets/files-external-storage-credential:ro" \
        -v "$root/client/files-external-storage.json:/run/fp/application/egress/files-external-storage.json:ro" "$files" >/dev/null
}
start_files
on_failure() { docker logs --tail 60 "$project-files" 2>&1 || true; docker logs --tail 20 "$project-storage" 2>&1 || true; docker logs --tail 30 "$project-authorization" 2>&1 || true; docker logs --tail 20 "$project-identity" 2>&1 || true; }
run_phase() { fixture "$@" || { on_failure; exit 1; }; }

check_contract() {
    docker run --rm --network bridge -v "$PWD:/files:ro" -v "$platform/contracts:/contracts:ro" \
        -v "$root/client/$1:/answers.json:ro" "$python" sh -ec '
        pip install -q --disable-pip-version-check --no-cache-dir --require-hashes -r /files/tests/manifest-requirements.lock >/dev/null
        python -B /files/tests/settings_contract.py'
}

# Restored backups whose database and storage are from different moments of a consolidation.
if [ "${FP_TEST_SUITE:-api}" = restored ]; then
    run_phase mismatched
    as_owner <<'SQL'
UPDATE blob SET layout='chunks' FROM node WHERE node.blob=blob.id AND node.name LIKE 'early-%';
UPDATE blob SET consolidate_after=clock_timestamp()+interval '1 hour';
SQL
    run_phase rescued
    as_owner <<'SQL'
UPDATE blob SET consolidate_after=NULL;
SQL
    for _ in {1..60}; do
        waiting=$(echo "SELECT count(*) FROM blob WHERE layout='chunks' OR stale_chunks;" | as_owner)
        if [[ $waiting == 0 ]]; then break; fi
        sleep 1
    done
    [[ $waiting == 0 ]] || { on_failure; echo "FAIL $waiting blobs were not consolidated" >&2; exit 1; }
    run_phase healed
    exit 0
fi

# WebDAV listings of folders that change while they are read.
if [ "${FP_TEST_SUITE:-api}" = listing ]; then
    as_owner >/dev/null <<'SQL'
WITH folder AS (INSERT INTO node (organization,owner,id,kind,name,name_key)
    SELECT 'org-first','bffffa2f-48e8-4113-9d7c-d0c24c34b64e',gen_random_uuid(),'folder',name,name FROM unnest('{few,many}'::text[]) name RETURNING id, name),
item AS (SELECT folder.id, 'item ' || lpad(i::text,5,'0') AS name FROM folder, generate_series(1,1500) i WHERE folder.name='few'
    UNION ALL SELECT folder.id, repeat(U&'\+01F600',60) || lpad(i::text,5,'0') FROM folder, generate_series(1,12000) i WHERE folder.name='many')
INSERT INTO node (organization,owner,id,parent,kind,name,name_key)
    SELECT 'org-first','bffffa2f-48e8-4113-9d7c-d0c24c34b64e',gen_random_uuid(),id,'folder',name,name FROM item;
SQL
    run_phase listing
    exit 0
fi

# Folders within folders: the limit, and deeper ones from before there was one.
if [ "${FP_TEST_SUITE:-api}" = depth ]; then
    run_phase depth_seed
    as_owner >/dev/null <<'SQL'
DO $$
DECLARE
    above uuid;
    here uuid;
BEGIN
    FOR level IN 1..300 LOOP
        here := gen_random_uuid();
        INSERT INTO node (organization,owner,id,parent,kind,name,name_key)
            VALUES ('org-first','bffffa2f-48e8-4113-9d7c-d0c24c34b64e',here,above,'folder','old','old');
        above := here;
    END LOOP;
    UPDATE node SET parent=above WHERE organization='org-first' AND name='bottom.txt';
END $$;
SQL
    run_phase depth
    exit 0
fi

# maintenance/purge.sql: one organization's data, all of it, and a receipt only when its content is gone too.
if [ "${FP_TEST_SUITE:-api}" = purge ]; then
    run_phase purge_seed
    # The tables that these phases left empty.
    for organization in org-first org-second; do
        echo "INSERT INTO node_group_grant (node,organization,group_id,role)
                SELECT id,organization,'team','viewer' FROM node WHERE organization='$organization' AND kind='folder';
            INSERT INTO node_grant (node,actor,role) SELECT id,gen_random_uuid(),'viewer'
                FROM node WHERE organization='$organization' AND kind='folder';
            INSERT INTO quota VALUES ('$organization',gen_random_uuid(),1);
            INSERT INTO retention (organization,actor) VALUES ('$organization',gen_random_uuid());
            INSERT INTO retention_notice VALUES ('$organization',gen_random_uuid(),clock_timestamp()+interval '1 day');
            INSERT INTO retention_request VALUES ('$organization',gen_random_uuid(),gen_random_uuid(),'{}','{}');
            INSERT INTO external_folder VALUES (gen_random_uuid(),'$organization','fixture-external',1,gen_random_uuid());
            INSERT INTO retention_policy (scope) VALUES ('$organization') ON CONFLICT DO NOTHING;
            INSERT INTO retention_protection VALUES ('$organization',1,'{}',clock_timestamp()+interval '1 day');
            INSERT INTO retention_policy_request (scope,actor,request_id,request,response)
                VALUES ('$organization',gen_random_uuid(),gen_random_uuid(),'{}','{}');"
    done | as_owner >/dev/null
    as_owner <maintenance/purge.sql >/dev/null
    plan() { printf '%043d' "$1"; }
    for entry in 1:org-first 2:org-second 3:; do
        echo "INSERT INTO fp_retained.files_scope (organization,scope_id) VALUES ('${entry#*:}','scope');
              INSERT INTO fp_retained.files_purge_grant (plan_hash,organization,scope_id) VALUES ('$(plan "${entry%%:*}")','${entry#*:}','scope');"
    done | as_owner >/dev/null
    purge() { echo "SELECT fp_retained.purge('$(plan "$1")','$2','org.fuzzypeanut.files','scope');" | as_owner; }
    # Rows of each organization in every table that has a column for it.
    rows() {
        as_owner <<SQL
SELECT string_agg(format('SELECT %L, count(*) FROM %I WHERE %I=%L', table_name, table_name, column_name, '$1'), ' UNION ALL ' ORDER BY table_name)
    FROM information_schema.columns JOIN information_schema.tables USING (table_schema, table_name)
    WHERE table_schema='public' AND table_type='BASE TABLE' AND column_name IN ('organization','scope') \gexec
SQL
    }
    refused() { # EXPECTED_MESSAGE COMMAND...
        local expected=$1 answer; shift
        if answer=$("$@" 2>&1); then echo "FAIL the purge ran: $answer"; exit 1; fi
        [[ "$answer" == *"$expected"* ]] || { echo "FAIL wrong refusal: $answer"; exit 1; }
    }
    # The test itself reads files of org-second in between, which its audit records.
    other_rows() { rows org-second | grep -v '^files_audit|'; }
    before=$(rows org-first) second=$(other_rows)
    if grep -E '\|0$' <<<"$before"; then echo "FAIL these tables have no row to purge"; exit 1; fi
    echo "CREATE TABLE later (organization text);" | as_owner >/dev/null
    refused 'purge list is missing table later' purge 1 org-first
    echo "DROP TABLE later;" | as_owner >/dev/null
    refused 'purge organization must not be empty' purge 3 ''
    refused 'purge scope or owner authorization denied' purge 1 org-second
    [ "$(rows org-first)" = "$before" ] || { echo "FAIL a refused purge deleted rows"; exit 1; }
    echo 'PASS a table that the purge does not know, an empty organization and another organization stop it before any deletion'
    # After the last organization's uninstallation no service runs.
    docker stop "$project-files" >/dev/null
    echo "INSERT INTO blob (id,organization,owner,size,chunk_size,chunks,state,purpose,created_at) VALUES ('$(printf 'a%.0s' {1..32})',
            'org-first',gen_random_uuid(),0,1,0,'uploading','archive',clock_timestamp()-interval '2 days');
        INSERT INTO chunk VALUES ('$(printf 'a%.0s' {1..32})',0,18,sha256('part of an archive'));
        -- As the service marks it after a day.
        UPDATE blob SET state='deleting' WHERE organization='org-first' AND state='uploading' AND purpose='archive';" | as_owner >/dev/null
    remove_content() {
        docker run --rm --name "$project-remove" --network "$network" --read-only --cap-drop ALL --security-opt no-new-privileges \
            -v "$root/client:/fixture:ro" -e FP_DATABASE_URL_FILE=/fixture/files-runtime \
            -v "$root/client/files-storage-credential:/run/fp/application/secrets/files-storage-credential:ro" \
            -v "$root/client/files-object-storage.json:/run/fp/application/egress/files-object-storage.json:ro" \
            "$files" remove-content "$1"
    }
    # Only that archive: a purge has not marked anything yet. All of its chunks must go (purge_done).
    [ "$(remove_content org-first)" = '{"left":0,"organization":"org-first","removed":1}' ] || { echo "FAIL content was removed without a purge"; exit 1; }
    answer=$(purge 1 org-first)
    [[ "$answer" == fp.retained-purge.v1/waiting/5 ]] || { echo "FAIL answer while content is in storage: $answer"; exit 1; }
    if rows org-first | grep -v '^blob|' | grep -vE '\|0$'; then echo "FAIL rows of the purged organization remain"; exit 1; fi
    # An interruption after content was removed and before its record was.
    echo "BEGIN; SELECT FROM blob WHERE organization='org-first' FOR UPDATE; SELECT pg_sleep(30); COMMIT;" | as_owner >/dev/null &
    lock=$!
    sleep 3
    remove_content org-first >/dev/null 2>&1 &
    interrupted=$!
    for _ in $(seq 40); do
        waiting=$(echo "SELECT count(*) FROM pg_stat_activity WHERE usename='fp_files_r' AND wait_event_type='Lock' AND query LIKE 'DELETE FROM blob%';" | as_admin)
        [ "$waiting" = 1 ] && break
        sleep 0.5
    done
    [ "$waiting" = 1 ] || { echo "FAIL remove-content did not reach a record"; exit 1; }
    docker kill "$project-remove" >/dev/null
    if wait "$interrupted"; then echo "FAIL remove-content was not interrupted"; exit 1; fi
    wait "$lock"
    [[ "$(purge 1 org-first)" == fp.retained-purge.v1/waiting/[45] ]] || { echo "FAIL answer after an interruption"; exit 1; }
    # Content on a destination that is not approved stays, and with it the answer.
    echo "INSERT INTO blob (id,organization,owner,size,chunk_size,chunks,state,store)
        VALUES (gen_random_uuid(),'org-first',gen_random_uuid(),0,1,0,'deleting','withdrawn');" | as_owner >/dev/null
    if answer=$(remove_content org-first 2>&1); then echo "FAIL content on a withdrawn destination was passed over"; exit 1; fi
    [[ "$answer" == *'{"left":1,"organization":"org-first","removed":'[45]'}'* && "$answer" == *'not approved: withdrawn'* ]] || { echo "FAIL answer of remove-content: $answer"; exit 1; }
    [ "$(purge 1 org-first)" = fp.retained-purge.v1/waiting/1 ] || { echo "FAIL the purge does not wait for content on a withdrawn destination"; exit 1; }
    echo "DELETE FROM blob WHERE store='withdrawn';" | as_owner >/dev/null
    [ "$(remove_content org-first)" = '{"left":0,"organization":"org-first","removed":0}' ] || { echo "FAIL remove-content after everything is gone"; exit 1; }
    answer=$(purge 1 org-first)
    [ "$answer" = "fp.retained-purge.v1/deleted/$(plan 1)" ] || { echo "FAIL final answer: $answer"; exit 1; }
    [ "$(purge 1 org-first)" = "$answer" ] || { echo "FAIL a lost receipt cannot be recovered"; exit 1; }
    if rows org-first | grep -vE '\|0$'; then echo "FAIL rows of the purged organization remain"; exit 1; fi
    [ "$(other_rows)" = "$second" ] || { echo "FAIL another organization changed"; diff <(echo "$second") <(other_rows); exit 1; }
    [ "$(echo "SELECT count(*) > 5 FROM files_audit WHERE organization='org-second';" | as_owner)" = t ] || { echo "FAIL another organization lost audit records"; exit 1; }
    [ "$(echo "SELECT count(*) FROM retention_policy WHERE scope='';" | as_owner)" = 1 ] || { echo "FAIL the installation's limits were deleted"; exit 1; }
    docker start "$project-files" >/dev/null
    run_phase purge_done
    [[ "$(purge 2 org-second)" == fp.retained-purge.v1/waiting/5 ]] || { echo "FAIL the second purge"; exit 1; }
    run_phase purge_running
    if echo "SELECT fp_retained.purge('','','','');" | as_runtime >/dev/null 2>&1; then echo "FAIL the runtime role may purge"; exit 1; fi
    echo 'PASS one organization is purged from every table, the receipt waits for its content, and nothing else changed'
    exit 0
fi

# Every connection of the pool (src/main.rs: 16) must still be there: requests that wait for this lock use them all.
pool_complete() {
    as_admin >/dev/null <<'SQL' &
DO $$
DECLARE waiting int; most int := 0; first timestamptz; begun timestamptz := clock_timestamp();
BEGIN
    LOCK TABLE node IN ACCESS EXCLUSIVE MODE;
    LOOP
        PERFORM pg_sleep(0.1);
        PERFORM pg_stat_clear_snapshot();
        SELECT count(*) INTO waiting FROM pg_stat_activity WHERE usename='fp_files_r' AND wait_event_type='Lock';
        most := greatest(most, waiting);
        EXIT WHEN most = 16;
        IF waiting > 0 AND first IS NULL THEN first := clock_timestamp(); END IF;
        -- The container with the requests can start slowly. Once they are there, count before Files ends them (lock_timeout).
        EXIT WHEN clock_timestamp() > coalesce(first + interval '8 seconds', begun + interval '2 minutes');
    END LOOP;
    IF first IS NULL AND most = 0 THEN RAISE EXCEPTION 'no request arrived, so the connections were not counted'; END IF;
    IF most <> 16 THEN RAISE EXCEPTION 'only % of 16 connections are in use', most; END IF;
END $$;
SQL
    local lock=$!
    run_phase pool
    wait "$lock"
}

# Clients that go away while their statements wait, until PostgreSQL ends the statements (src/main.rs: lock_timeout).
if [ "${FP_TEST_SUITE:-api}" = connections ]; then
    run_phase pool_ready
    echo "BEGIN; LOCK TABLE node IN ACCESS EXCLUSIVE MODE; SELECT pg_sleep(60); COMMIT;" | as_admin >/dev/null &
    lock=$!
    run_phase given_up
    wait "$lock"
    pool_complete || { echo "FAIL connections are missing from the pool after requests that were given up" >&2; exit 1; }
    echo 'PASS all connections work at the same time again after requests that were given up'
    exit 0
fi

# Many hostile requests at once, within the memory that the package declares (package.py: memoryMiB).
if [ "${FP_TEST_SUITE:-api}" = hostile ]; then
    limit=$(sed -n 's/.*"memoryMiB": \([0-9]*\).*/\1/p' package.py)
    [[ "$(docker inspect "$project-files" --format '{{.HostConfig.Memory}} {{.HostConfig.MemorySwap}}')" == "$((limit * 1048576)) $((limit * 1048576))" ]] \
        || { echo "FAIL the test container does not have the declared limit of $limit MiB" >&2; exit 1; }
    run_phase slow_line
    run_phase standing_still
    for wave in names chunks held xml listings archives readers; do
        run_phase "hostile_$wave"
        pool_complete || { echo "FAIL connections are missing from the pool after hostile_$wave" >&2; exit 1; }
        [[ "$(docker inspect "$project-files" --format '{{.State.Running}} {{.State.OOMKilled}} {{.RestartCount}}')" == "true false 0" ]] \
            || { on_failure; echo "FAIL Files did not survive hostile_$wave" >&2; exit 1; }
        docker stats --no-stream --format "MEASURE Files holds {{.MemUsage}} after hostile_$wave" "$project-files"
    done
    exit 0
fi

# Two instances on one database and storage, as while a Pod is replaced.
if [ "${FP_TEST_SUITE:-api}" = overlap ]; then
    start_files -second
    run_phase unclaimed
    # Both instances ask storage for a missing object at once, because the first loses its claim while storage is slow.
    claimant() { echo "SELECT pid FROM pg_locks WHERE locktype='advisory' AND granted AND database=(SELECT oid FROM pg_database WHERE datname='fp_files') LIMIT 1;" | as_admin; }
    for number in {0..7}; do
        docker pause "$project-storage" >/dev/null
        echo "UPDATE blob SET stale_chunks=true, consolidate_after=NULL FROM node WHERE node.blob=blob.id AND node.name='unclaimed-$number';" | as_owner
        first='' second=''
        for _ in {1..100}; do first=$(claimant); if [[ -n $first ]]; then break; fi; sleep 0.1; done
        if [[ -n $first ]]; then
            echo "SELECT pg_terminate_backend($first);" | as_admin >/dev/null
            for _ in {1..100}; do second=$(claimant); if [[ -n $second && $second != "$first" ]]; then break; fi; second=''; sleep 0.1; done
        fi
        docker unpause "$project-storage" >/dev/null
        [[ -n $second ]] || { on_failure; echo "FAIL the second instance did not take over the claim of unclaimed-$number" >&2; exit 1; }
        sleep 1
    done
    run_phase kept
    run_phase overlap
    docker logs "$project-files-second" 2>&1 | grep -v 'already being consolidated' | tail -5
    exit 0
fi

if [ "${FP_TEST_SUITE:-api}" = administration ]; then
    run_phase managed_existing
    run_authority install-policy files-test org-first 1 /fixture/administration-ceilings
    run_phase managed_ceilings
    run_authority install-policy files-test org-first 2 /fixture/administration-bound
    run_phase managed_bound
    run_authority install-policy files-test org-first 3 /fixture/administration-withdrawn
    run_phase managed_unbound
    exit 0
fi

if [ "${FP_TEST_SUITE:-api}" = mixed ]; then
    run_authority install-policy files-test org-first 1 /fixture/managed-org-first
    run_phase managed_upgrade
    docker rm -f "$project-files" >/dev/null
    files=${FP_TEST_PREVIOUS_IMAGE:?Build the previous Files release first}
    counts() {
        as_owner <<'SQL'
SELECT (SELECT count(*) FROM node WHERE trash_root=id),
       (SELECT count(*) FROM revision WHERE number=1),
       (SELECT count(*) FROM blob WHERE state='ready' AND purpose='content');
SQL
    }
    previous_sweep() {
        local expected=$1
        start_files
        for _ in {1..60}; do
            if [[ $expected == '0|0|1' ]]; then
                if [[ $(counts) == "$expected" ]]; then break; fi
            elif docker logs "$project-files" 2>&1 | grep -q 'files reconciliation: FILES_UNAVAILABLE'; then
                break
            fi
            sleep 0.5
        done
        if [[ $expected != '0|0|1' ]]; then
            docker logs "$project-files" 2>&1 | grep -q 'files reconciliation: FILES_UNAVAILABLE'
        fi
        docker rm -f "$project-files" >/dev/null
        echo "Legacy sweep retained trash, prior revisions and ready blobs $(counts)"
        [[ $(counts) == "$expected" ]]
    }
    # Verify the two deletion paths separately. A rejected trash purge
    # interrupts the old worker before it begins version pruning.
    echo "UPDATE node SET trashed_at=now()-interval '8 days' WHERE trash_root=id;" | as_owner
    previous_sweep '1|1|2'
    as_owner <<'SQL'
UPDATE node SET trashed_at=now() WHERE trash_root=id;
UPDATE revision SET created_at=now()-interval '8 days' WHERE number=1;
SQL
    previous_sweep '1|1|2'
    echo 'PASS rolling back to dev.10 cannot purge protected trash or prune protected versions'
    as_owner <<'SQL'
INSERT INTO retention_protection SELECT scope,revision,limits,now()+interval '168 hours' FROM retention_policy WHERE scope='';
UPDATE retention_policy SET revision=revision+1, limits='{}' WHERE scope='';
SQL
    previous_sweep '1|1|2'
    echo "UPDATE node SET trashed_at=now()-interval '8 days' WHERE trash_root=id;" | as_owner
    previous_sweep '1|1|2'
    # Positive control on the very same database and old image.
    echo "UPDATE retention_protection SET until_at=now()-interval '1 minute';" | as_owner
    previous_sweep '0|0|1'
    echo 'PASS the old worker respects the grace interval and deletes expired data once protection ends'
    exit 0
fi

if [ "${FP_TEST_SUITE:-api}" = policy-races ]; then
    run_authority install-policy files-test org-first 1 /fixture/managed-org-first
    run_phase managed_tightenings
    as_owner <<'SQL'
UPDATE node SET trashed_at=clock_timestamp() - CASE name
    WHEN 'grace-first'  THEN interval '25 days'
    WHEN 'grace-second' THEN interval '18 days'
    WHEN 'grace-control' THEN interval '40 days'
    END WHERE trash_root=id;
SQL
    run_phase managed_overlap
    echo "UPDATE retention_protection SET until_at=now()-interval '1 minute' WHERE scope='org-first' AND revision=0;" | as_owner
    run_phase managed_partial_expiry

    # Hold the candidate until a real cleanup scan has selected it. The
    # administrators race to extend the deadline before cleanup resumes.
    as_owner >/dev/null <<'SQL' &
SET application_name='files-race-root';
UPDATE node SET trashed_at=clock_timestamp()-interval '18 days' WHERE trash_root=id;
BEGIN;
-- A single batch of three candidates in the worker's UUID order. The
-- last becomes overdue even under the new rules and proves the worker
-- reached the end of the batch after rechecking both earlier deadlines.
SELECT id FROM node WHERE trash_root=id ORDER BY id FOR UPDATE;
UPDATE node SET trashed_at=clock_timestamp()-interval '40 days'
    WHERE id=(SELECT id FROM node WHERE trash_root=id ORDER BY id DESC LIMIT 1);
DO $$
DECLARE deadline timestamptz := clock_timestamp() + interval '120 seconds';
BEGIN
    WHILE (SELECT revision FROM retention_policy WHERE scope='org-first') = 3 LOOP
        IF clock_timestamp() > deadline THEN RAISE EXCEPTION 'no administrator update'; END IF;
        PERFORM pg_sleep(0.1);
    END LOOP;
END $$;
COMMIT;
SQL
    holding=$!
    as_owner <<'SQL'
DO $$
DECLARE deadline timestamptz := clock_timestamp() + interval '90 seconds';
BEGIN
    WHILE NOT EXISTS (SELECT FROM pg_stat_activity holder, pg_stat_activity worker
                      WHERE holder.application_name='files-race-root'
                        AND holder.pid=ANY(pg_blocking_pids(worker.pid))) LOOP
        IF clock_timestamp() > deadline THEN RAISE EXCEPTION 'no waiting cleanup'; END IF;
        PERFORM pg_sleep(0.1);
        PERFORM pg_stat_clear_snapshot();
    END LOOP;
END $$;
UPDATE retention_protection SET until_at=now()-interval '1 minute';
SQL
    run_phase managed_concurrent
    wait "$holding"
    exit 0
fi

if [ "${FP_TEST_SUITE:-api}" = policy-floor ]; then
    for org in org-first org-second; do run_authority install-policy files-test "$org" 1 "/fixture/managed-$org"; done
    run_phase managed_floor
    # Trash past the member's 7 days but inside the 60-day minimum is not a
    # candidate. Lock it: a worker that still selected it would wait here and
    # never reach version pruning.
    echo "UPDATE node SET trashed_at=clock_timestamp()-interval '10 days' WHERE trash_root=id AND name='held';" | as_owner
    as_owner >/dev/null 2>&1 <<'SQL' &
SET application_name='files-held-trash';
BEGIN;
SELECT id FROM node WHERE trash_root=id AND name='held' FOR UPDATE;
SELECT pg_sleep(600);
SQL
    holding=$!
    held() {
        echo "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE application_name='files-held-trash' AND wait_event='PgSleep');" | as_owner
    }
    for _ in {1..100}; do
        if [[ $(held) == t ]]; then break; fi
        sleep 0.1
    done
    [[ $(held) == t ]]
    as_owner <<'SQL'
UPDATE revision r SET created_at=clock_timestamp() - CASE number WHEN 1 THEN interval '61 days' ELSE interval '59 days' END
    FROM node n WHERE n.id=r.node AND n.name='floor' AND r.number<3;
UPDATE revision r SET created_at=clock_timestamp()-interval '70 days'
    FROM node n WHERE n.id=r.node AND n.name='default count' AND r.number=1;
SQL
    run_phase managed_floor_pruned
    [[ $(held) == t ]]
    echo "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name='files-held-trash';" | as_owner >/dev/null
    wait "$holding" || true
    echo 'PASS cleanup neither locks nor waits for trash that a current minimum still protects'
    run_phase managed_floor_impact
    # Around the protected 60 days (2 and 3), then the server's 30 (3 and 4).
    as_owner <<'SQL'
UPDATE revision r SET created_at=clock_timestamp() - CASE number WHEN 2 THEN interval '61 days' WHEN 3 THEN interval '31 days' ELSE interval '29 days' END
    FROM node n WHERE n.id=r.node AND n.name='floor' AND r.number IN (2,3,4);
SQL
    run_phase managed_floor_grace
    echo "UPDATE retention_protection SET until_at=now()-interval '1 minute';" | as_owner
    run_phase managed_floor_released
    exit 0
fi

quota() { docker run --rm --network "$network" -v "$root/client:/fixture:ro" -e FP_DATABASE_URL_FILE=/fixture/files-migration "$files" quota "$@"; }
if [ "${FP_TEST_SUITE:-api}" = policy ]; then
    for org in org-first org-second; do run_authority install-policy files-test "$org" 1 "/fixture/managed-$org"; done
    run_phase managed_limits
    # The organization default is 512 MiB. An override can exceed that
    # default up to and including the server maximum of 1 GiB.
    member=aaecdc75-c467-425f-96a9-b1134984daea
    quota set org-first "$member" 1073741824 >/dev/null
    before=$(quota show org-first)
    if quota set org-first "$member" 1073741825 >"$root/refusal" 2>&1; then
        echo 'FAIL operator wrote an override above the server maximum'
        exit 1
    fi
    grep -q 'quota exceeds the server maximum of 1073741824 bytes' "$root/refusal"
    [[ $(quota show org-first) == "$before" ]]
    quota set org-first "$member" default >/dev/null
    echo 'PASS the operator command honors the server cap and preserves the prior quota on refusal'
    echo "UPDATE retention_policy_request SET created_at=now()-interval '16 minutes' WHERE confirmation IS NOT NULL;" | as_owner
    # Hold the same lock as pruning, then prove both member reads finish
    # before it is released. Observe the holder to avoid timing assumptions.
    as_owner >/dev/null <<'SQL' &
SET application_name = 'files-prune-lock';
BEGIN;
SELECT scope FROM retention_policy WHERE scope='' FOR UPDATE;
SELECT pg_sleep(15);
ROLLBACK;
SQL
    holding=$!
    locked() {
        echo "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE application_name='files-prune-lock' AND wait_event='PgSleep');" | as_owner
    }
    for _ in {1..60}; do
        if [[ $(locked) == t ]]; then break; fi
        sleep 0.1
    done
    [[ $(locked) == t ]]
    run_phase managed_read
    [[ $(locked) == t ]]
    echo 'PASS member retention and effective settings reads complete during exclusive cleanup'
    wait "$holding"
    run_phase managed_impact
    check_contract policy-answers.json
    # Drive the real worker across both sides of the grace deadline. The
    # control proves the worker ran even when the protected content survives.
    as_owner <<'SQL'
DO $$
BEGIN
    IF (SELECT count(*) FROM retention_notice WHERE until_at BETWEEN now()+interval '167 hours 59 minutes' AND now()+interval '168 hours') <> 4 THEN
        RAISE EXCEPTION 'notices missing or shortened';
    END IF;
END $$;
UPDATE node SET trashed_at=clock_timestamp()-interval '12 days' WHERE trash_root IS NOT NULL;
UPDATE node SET trashed_at=clock_timestamp()-interval '40 days' WHERE name='control';
UPDATE revision SET created_at=clock_timestamp()-interval '12 days';
SQL
    run_phase managed_protected
    echo "UPDATE retention_protection SET until_at=now()-interval '1 minute';" | as_owner >/dev/null
    run_phase managed_expired
    run_phase managed_choices
    as_owner <<'SQL'
UPDATE retention_protection SET until_at=now()-interval '1 minute';
UPDATE node SET trashed_at=clock_timestamp() - CASE name
    WHEN 'above' THEN interval '31 days'
    WHEN 'inside' THEN interval '19 days'
    WHEN 'below' THEN interval '9 days'
    END WHERE trash_root=id AND name IN ('above','inside','below');
SQL
    run_phase managed_range
    echo "UPDATE node SET trashed_at=trashed_at-interval '2 days' WHERE trash_root=id;" | as_owner >/dev/null
    run_phase managed_range_expired
    # Block the snapshot query but leave Authorization and its policy live.
    # Release the lock only after the grants change, even on a slow runner.
    {
        echo 'BEGIN; LOCK TABLE retention_policy IN ACCESS EXCLUSIVE MODE;'
        for _ in {1..900}; do
            if [[ -e "$root/withdrawn" ]]; then break; fi
            sleep 0.1
        done
        echo 'ROLLBACK;'
    } | as_owner >/dev/null &
    holding=$!
    wait_for_reads() {
        for _ in {1..90}; do
            observed=$(echo "SELECT count(*) FROM pg_locks WHERE relation='retention_policy'::regclass
                AND mode='$1' AND granted=$2;" | as_owner)
            if (( observed >= $3 )); then return 0; fi
            sleep 0.2
        done
        echo "FAIL waiting for $3 $1 locks" >&2
        return 1
    }
    wait_for_reads AccessExclusiveLock true 1
    run_phase managed_pending &
    reading=$!
    wait_for_reads AccessShareLock false 3
    run_authority install-policy files-test org-first 2 /fixture/policy-org-first
    touch "$root/withdrawn"
    wait "$holding"
    wait "$reading"
    run_phase managed_revoked
    # Only the four allowed responses were disclosed, two to the operator
    # for a member with a quota override, one to a diagnosis-only actor and
    # one in the second organization. No setting payload is an audit column.
    as_owner <<'SQL'
DO $$
BEGIN
    IF (SELECT count(*) FROM files_audit WHERE action='settings.diagnose') <> 4
       OR NOT EXISTS (SELECT FROM files_audit WHERE organization='org-first' AND action='settings.diagnose'
           AND actor='46de3c9a-04d8-41ce-a54e-dde67e4dcbac' AND target='bffffa2f-48e8-4113-9d7c-d0c24c34b64e'
           AND outcome='success' AND at IS NOT NULL)
       OR (SELECT count(*) FROM files_audit WHERE organization='org-second' AND action='settings.diagnose') <> 1
    THEN RAISE EXCEPTION 'unexpected diagnostic audit records'; END IF;
END $$;
SQL
    echo 'PASS withdrawing diagnosis denies the next read and only authorized reports produced audit records'
    exit 0
fi

if [ "${FP_TEST_SUITE:-api}" = ui ]; then
    run_phase ui_seed
    run_authority install-policy files-test org-first 1 /fixture/managed-org-first
    run_phase managed_ui
    run_authority install-policy files-test org-first 2 /fixture/policy-org-first
    docker run -d --name "$project-host" --network "$network" --user 999:999 -v "$root/client:/fixture" -v "$tests:/tests:ro" \
        -v "${FP_TEST_DIST:?Set FP_TEST_DIST to the built module}:/dist:ro" -v "$platform/components/design-system/src:/design-system/src:ro" "$python" python -B /tests/ui/host.py >/dev/null
    evidence=${FP_FILES_SCREENSHOTS:-$root/evidence}
    mkdir -p "$evidence"
    docker run --rm --network "container:$project-host" --shm-size 512m --user "$(id -u):$(id -g)" -e HOME=/tmp \
        -v "$tests/ui/browser.mjs:/fixture-test/files.mjs:ro" -v "$evidence:/evidence" \
        --entrypoint node "${FP_TEST_BROWSER_IMAGE:?Set FP_TEST_BROWSER_IMAGE}" files.mjs \
        || { docker logs --tail 40 "$project-host"; on_failure; docker rm -f "$project-host" >/dev/null; exit 1; }
    docker rm -f "$project-host" >/dev/null
    run_phase ui_verify
    echo 'PASS Files browser verification'
    exit 0
fi

run_phase setup
run_phase personal_retention
check_contract settings-answers.json
[ "$(as_owner <<'SQL'
SELECT (SELECT count(*) FROM retention_request WHERE organization='org-first' AND actor='bffffa2f-48e8-4113-9d7c-d0c24c34b64e'),
       (SELECT count(*) FROM files_audit WHERE organization='org-first' AND actor='bffffa2f-48e8-4113-9d7c-d0c24c34b64e'
        AND action='settings.retention' AND outcome='success' AND target IS NULL);
SQL
)" = '4|5' ] || { echo 'FAIL retention replay, audit or rollback'; exit 1; }
echo 'PASS four settings v1 changes and one Files form save produced five content-free audit records'
echo "UPDATE retention_request SET created_at=now()-interval '8 days' WHERE organization='org-second';" | as_owner >/dev/null
run_phase transfer
# PRD 0047 R2: consolidation into complete objects.
run_phase consolidation
run_phase structure
run_phase isolation
run_phase quota
# Increment 2: sharing, scoped group membership, revisions, retention, operator quotas and folder archives.
run_phase sharing
run_phase groups
# PRD 0048 increment 2: external folders on operator-approved destinations (while carol is in the admitted group).
run_phase external
# Cross-application capabilities (prds/files-capabilities.md).
run_phase capabilities
run_authority install-policy files-test org-first 1 /fixture/policy-org-first-carol-out
run_phase groups_withdrawn
run_phase capabilities_withdrawn
run_phase revisions
run_phase retention
# The real worker must revalidate stale candidates after a concurrent restore
# or policy extension. Hold both roots until its scan has finished.
as_owner <tests/retention-race.sql >/dev/null
echo "UPDATE node SET trashed_at = trashed_at - interval '2 days' WHERE trashed_at IS NOT NULL;" | as_owner >/dev/null
run_phase retention_applied
run_phase expired_receipt
# Expiry of the control file above proves the worker made progress after the lock.
as_owner <<'SQL'
DO $$
BEGIN
    IF (SELECT count(*) FROM node WHERE organization='retention-race'
        AND ((name='restored' AND trash_root IS NULL AND trashed_at IS NULL)
          OR (name='extended' AND trash_root=id AND trashed_at IS NOT NULL))) <> 2 THEN
        RAISE EXCEPTION 'cleanup deleted a restored or newly protected folder';
    END IF;
END $$;
DELETE FROM node WHERE organization='retention-race';
DELETE FROM retention WHERE organization='retention-race';
SQL
echo "PASS stale cleanup candidates survive restore and retention extension"
used=$(fixture used_bytes | tail -1)
quota set org-first bffffa2f-48e8-4113-9d7c-d0c24c34b64e "$((used + 1000))" >/dev/null
quota show org-first | grep -q '"bytes":' || { echo "FAIL quota show"; exit 1; }
run_phase quota_override
quota set org-first bffffa2f-48e8-4113-9d7c-d0c24c34b64e default >/dev/null
run_phase quota_default
# PRD 0047 R1: browser quota administration on the separately permissioned administration route.
run_phase administration
# PRD 0048: WebDAV for connected devices, with quota refusal.
run_phase webdav
run_phase webdav_quota
run_phase archives
# Restart recovery: an interrupted upload resumes, and the startup sweep removes unreferenced objects.
run_phase interrupted
docker restart "$project-files" >/dev/null
run_phase resumed
# Expired uploads: age one in the metadata and let the reconciler remove its content and reservation.
run_phase expiring
# It also corrects a reservation that an interrupted copy left behind.
echo "UPDATE upload SET expires_at = clock_timestamp() - interval '1 minute';
      UPDATE usage SET reserved = reserved + 12345, reserved_at = clock_timestamp() - interval '1 hour';" | as_owner >/dev/null
run_phase expired
( while docker stats --no-stream --format '{{.Name}} {{.CPUPerc}} {{.MemUsage}}' "$project-files" "$project-storage" 2>/dev/null; do sleep 2; done ) > "$root/stats" &
sampler=$!
run_phase performance
kill "$sampler" 2>/dev/null || true
awk '{gsub("%","",$2); split($3,m,"MiB"); n[$1]++; cpu[$1]+=$2; if ($2>peak[$1]) peak[$1]=$2; if (m[1]+0>mem[$1]) mem[$1]=m[1]+0}
    END {for (k in n) { name=k; sub(/.*-/,"",name); printf "MEASURE {\"service\": \"%s\", \"cpu_avg_percent\": %.1f, \"cpu_peak_percent\": %.1f, \"memory_peak_mib\": %.1f, \"samples\": %d}\n", name, cpu[k]/n[k], peak[k], mem[k], n[k] } }' "$root/stats"
# Storage outage: requests fail clearly and recover.
docker pause "$project-storage" >/dev/null
run_phase outage
docker unpause "$project-storage" >/dev/null
run_phase recovered
# Permission withdrawal applies to the next request.
run_authority install-policy files-test org-first 2 /fixture/policy-org-first-revoked
run_phase withdrawn
run_phase personal_withdrawn
run_phase administration_withdrawn
run_phase webdav_withdrawn
[ "$(as_owner <<'SQL'
SELECT bool_and(subject IS NOT NULL) AND bool_and((role IS NOT NULL) = (action IN ('node.share','external.grant')))
       AND count(DISTINCT action) = 4 AND EXISTS (SELECT FROM files_audit WHERE action='file.read')
    FROM files_audit WHERE action IN ('node.share','node.unshare','external.grant','external.revoke');
SQL
)" = t ] || { echo "FAIL audit records do not say who received or lost access, or miss reads by the web application"; exit 1; }
if echo "DELETE FROM files_audit;" | as_runtime >/dev/null 2>&1; then echo "FAIL runtime role deleted audit records"; exit 1; fi
if echo "DELETE FROM _sqlx_migrations WHERE version=0;" | as_runtime >/dev/null 2>&1; then echo "FAIL runtime role may change the applied migrations"; exit 1; fi
if echo "SELECT 1;" | as_runtime fp_authorization >/dev/null 2>&1; then echo "FAIL runtime role reached another service database"; exit 1; fi
[ "$(as_owner <<'SQL'
SELECT count(*) FROM files_audit WHERE outcome !~ '^(success|[0-9]+)$' OR action !~ '^[a-z]+\.[a-z]+$';
SQL
)" = 0 ] || { echo "FAIL audit contains more than identifiers and outcomes"; exit 1; }
[ "$(as_owner <<'SQL'
SELECT count(*) FROM pg_tables WHERE schemaname='public' AND tablename IN ('blob','chunk','node') ;
SQL
)" = 3 ] || { echo "FAIL schema"; exit 1; }
[ "$(as_owner <<'SQL'
SELECT count(*) FROM information_schema.columns WHERE table_schema='public' AND data_type='bytea' AND column_name NOT IN ('checksum','sha256');
SQL
)" = 0 ] || { echo "FAIL file content columns in PostgreSQL"; exit 1; }
echo 'PASS independent PostgreSQL ownership with metadata only, append-only and content-free audit'
echo 'PASS Files verification'
