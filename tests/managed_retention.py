"""Settings v1 integration through Files, real Authorization, PostgreSQL and the object store."""
import json
import time
from uuid import uuid4
from files import QUOTA, alice, other, carol, api, ready, root, write, upload, sha, wait

server = "/settings/server"
org = "/settings/organization"
own = "/settings/personal"
effective = "/settings/effective"
diagnosis = "/settings/diagnosis/"
include = {"X-FP-Include-Inherited": "server"}
used = "org.fuzzypeanut.files.storage-used"
member_quota = "org.fuzzypeanut.files.member-quota"
external_folders = "org.fuzzypeanut.files.external-folders"
trash, count, age, quota = ["org.fuzzypeanut.files." + name for name in
                            ("trash-days", "keep-revisions", "revision-days", "default-quota")]

def get(path, **kwargs):
    return api("GET", path, settings_admin=True, **kwargs)

def put(path, change, **kwargs):
    return api("PUT", path, change, settings_admin=True, **kwargs)

def change(revision, values, **kwargs):
    return dict(requestId=str(uuid4()), revision=revision, values=values, **kwargs)

def check_team_share():
    items = api("GET", "/shared", who=carol)["items"]
    assert [(i["name"], i["access"]) for i in items] == [("Team", "viewer")]
    assert api("GET", "/shared", who=other)["items"] == []

def managed_existing():
    ready()
    folder = api("POST", "/folders", dict(parent="root", name="Team"), expected=201)
    api("POST", "/shares", dict(groupId="files-team", role="viewer"), params=dict(id=folder["id"]))
    check_team_share()
    api("PUT", "/admin/quota", dict(member=other, bytes=QUOTA//2), admin=True)
    assert api("GET", "/usage", who=other)["quota"] == QUOTA//2
    get(org, expected=403)
    print("PASS the existing Files administrator set a member quota before adopting organization settings")

def managed_ceilings():
    check_team_share()
    api("GET", "/admin/quotas", admin=True)
    for member in (alice, other, carol):
        get(org, expected=403, who=member)
        put(org, change(0, {trash: dict(min=7)}), expected=403, who=member)
    print("PASS the two ceilings alone grant no organization settings access, even to the storage administrator")

def managed_bound():
    check_team_share()
    # No settings grant on the platform organization. Only the existing
    # Files administration entitlement can authorize this change.
    for path in (server, diagnosis + other):
        get(path, expected=403)
    for denied in (dict(who=other), dict(who=carol), dict(org="org-second")):
        get(org, expected=403, **denied)
        put(org, change(0, {trash: dict(min=7)}), expected=403, **denied)
    api("GET", org, expected=403)
    api("GET", org, admin=True, expected=403)
    assert get(org, headers=include) == dict(revision=0, values={}, inherited={})
    request = change(0, {trash: dict(min=7)})
    assert put(org, request) == dict(revision=1, values=request["values"])
    assert api("GET", effective, who=other)["values"][trash]["minSource"] == "organization"
    assert api("GET", "/usage", who=other)["quota"] == QUOTA//2
    assert api("GET", "/admin/quotas", admin=True)["defaultQuota"] == QUOTA
    api("GET", "/admin/external", admin=True)
    write("administration-applied.json", request)
    print("PASS existing storage administrators manage Files settings only in their organization and keep their existing quotas")

def managed_unbound():
    check_team_share()
    get(org, headers=include, expected=403)
    put(org, json.loads((root / "administration-applied.json").read_text()), expected=403)
    for path in ("/admin/quotas", "/admin/external"):
        api("GET", path, admin=True, expected=403)
    assert api("GET", effective)["values"][trash]["min"] == 7
    assert api("GET", "/usage", who=other)["quota"] == QUOTA//2
    print("PASS withdrawal immediately refuses organization reads and replay, preserving usage, quotas and applied choices")

def managed_limits():
    ready()
    empty = dict(revision=0, values={})
    for path in (server, org):
        assert get(path) == empty
        for wrong in (dict(), dict(admin=True), dict(settings_admin=True, admin=True), dict(who=other, settings_admin=True)):
            api("GET", path, expected=403, **wrong)
            api("PUT", path, change(0, {trash: {"min": 10}}), expected=403, **wrong)
    for denied in (dict(who=carol), dict(org="org-second")):
        get(server, expected=403, **denied)
        assert get(org, **denied) == empty
    assert get(org, headers=include, who=carol) == dict(empty, inherited={})
    api("GET", org, headers=include, expected=403)
    get(org, headers=include, who=other, expected=403)
    get(server, headers=include, expected=400)
    for bad in ("personal", "server, server", "true", ""):
        get(org, headers={"X-FP-Include-Inherited": bad}, expected=400)
    put(org, change(0, {trash: dict(min=7)}), headers=include, expected=400)
    assert get(org) == empty
    print("PASS server and organization require separate administrative grants, issuer and organization scope")
    for bad in ({}, {age: False}, {count: {"min": 4}}, {age: {"min": None}}, {trash: {}},
                {quota: {"max": QUOTA+1}}, {quota: {"min": 1}}, {trash: {"min": 1, "extra": 10}},
                {age: {"max": 3651}}, {count: {"max": 1.5}}, {trash: {"min": 0}}, {"unknown": None}):
        put(server, change(0, bad), expected=400)
    assert put(server, change(0, {trash: dict(min=11, max=10)}), expected=409) == dict(code="LIMIT_CONFLICT", min=None, max=None)
    assert get(server) == empty
    for level in (server, org):
        for key, value in ((member_quota, 42), (external_folders, ["folder"])):
            for proposal in (value, None):
                put(level, change(0, {trash: dict(min=7), key: proposal}), expected=400)
                assert get(level) == empty
        for measurement in (None, {"max": 1}):
            put(level, change(0, {trash: dict(min=7), used: measurement}), expected=400)
            assert get(level) == empty
    initial = change(0, {trash: dict(min=7), quota: dict(max=QUOTA//2)})
    saved = dict(revision=1, values=initial["values"])
    assert put(server, initial) == saved
    assert put(server, initial) == saved
    assert put(server, dict(initial, values={trash: None}), expected=409) == dict(code="REQUEST_ID_REUSED")
    assert put(server, change(0, {trash: None}), expected=409) == dict(code="STALE_REVISION")
    assert put(org, change(0, {trash: dict(min=3)}), expected=409) == dict(code="LIMIT_CONFLICT", min=7, max=None)
    assert api("PUT", own, change(0, {trash: 4}), expected=409) == dict(code="LIMIT_CONFLICT", min=7, max=None)
    assert api("PUT", "/settings", dict(trashDays=4, keepRevisions=9), expected=409)["code"] == "LIMIT_CONFLICT"
    assert api("GET", own) == empty
    assert get(org) == empty
    assert api("GET", "/usage", org="org-second")["quota"] == QUOTA//2
    api("PUT", "/admin/quota", dict(member=other, bytes=QUOTA), admin=True, expected=400)
    local = change(0, {trash: dict(min=14), quota: dict(max=QUOTA//4)})
    assert put(org, local, who=carol) == dict(revision=1, values=local["values"])
    assert get(org, org="org-second") == empty and get(server) == saved
    observed, headers = get(org, headers=include, who=carol, binary=True)
    assert headers["Cache-Control"] == "no-store"
    assert json.loads(observed) == dict(revision=1, values=local["values"], inherited=saved["values"])
    assert get(org, org="org-second", headers=include) == dict(empty, inherited=saved["values"])
    assert get(org, who=carol) == dict(revision=1, values=local["values"])
    print("PASS an organization-only reader sees just public server bounds beside this organization's own values")
    assert api("GET", "/usage")["quota"] == QUOTA//4
    assert api("PUT", "/admin/quota", dict(member=other, bytes=QUOTA//2), admin=True)["quota"] == QUOTA//2
    assert api("GET", "/usage", who=other)["quota"] == QUOTA//2
    assert api("PUT", own, change(0, {trash: 7}), expected=409) == dict(code="LIMIT_CONFLICT", min=14, max=None)
    assert api("GET", effective)["values"][trash] == dict(min=14, minSource="organization", max=None, maxSource=None, value=30, valueSource=None)
    change_set = {count: dict(max=5)}
    prompt = put(server, change(1, change_set), expected=409)
    write("expired-review.json", change(1, change_set, confirmation=prompt["confirmation"]))
    write("server-replay.json", initial)
    print("PASS inherited limits are checked atomically, custom quotas stay within the server cap, and exact retries are idempotent")

def discarded(name, who):
    folder = api("POST", "/folders", dict(parent="root", name=name), who=who, expected=201)
    api("POST", "/nodes/trash", dict(ids=[folder["id"]]), who=who)
    return folder["id"]

def managed_read():
    assert api("GET", "/retention")["organization"][trash] == dict(min=14)
    assert api("GET", effective)["values"][trash]["min"] == 14

def managed_diagnosis():
    path = diagnosis + alice
    # A user of the workspace, storage administrator, or settings manager
    # alone cannot diagnose anyone. The separate grant suffices on its own.
    api("GET", path, auth=False, expected=401)
    api("GET", path, expected=403)
    api("GET", path, settings_admin=True, admin=True, expected=403)
    get(path, who=carol, expected=403)
    get(path, params=dict(member=other), expected=400)
    get(path, body=dict(organization="org-second"), expected=400)
    get(diagnosis + alice.upper(), expected=400)
    get(diagnosis + "invalid", expected=400)
    api("PUT", path, change(1, {trash: 18}), settings_admin=True, expected=405, binary=True)
    foreign = get(diagnosis + other, org="org-second", expected=403)
    unknown = get(diagnosis + str(uuid4()), org="org-second", expected=403)
    assert foreign.pop("requestId") != unknown.pop("requestId")
    assert foreign == unknown == {"code": "ACCESS_DENIED", "message": "Files access was denied."}
    print("PASS diagnosis requires its own grant, administrative issuer, current target membership and one canonical target")

    # The member has no access to this external folder. Neither its identity
    # nor its approved destination may appear in a diagnosis.
    folder = api("POST", "/admin/external", dict(name="Archive cabinet", destination="fixture-external",
                 quotaBytes=2048), admin=True, expected=201)
    # Read the complete body, including when a sensitive filename is present.
    raw, headers = get(path, who=other, binary=True)
    assert headers["Cache-Control"] == "no-store"
    for value in ("private ", "original", "second", "third", alice, other, carol,
                  "Archive cabinet", "fixture-external", folder["id"]):
        assert value.encode() not in raw, raw
    result = json.loads(raw)
    assert set(result) == {"values"}
    selected = result["values"]
    personal = api("GET", effective)
    assert set(personal["values"]) == {trash, count, age, quota, used}
    assert selected == {**personal["values"], member_quota: dict(private=True, set=False),
                        external_folders: dict(private=True, set=True)}
    assert selected[used] == dict(source="personal", value=len(b"originalsecondthird"))
    assert selected[used]["value"] == api("GET", "/usage")["used"]
    assert selected[quota]["valueSource"] == "organization" and selected[quota]["value"] == QUOTA//4
    assert selected[trash]["valueSource"] == "organization" and selected[trash]["value"] == 5
    assert selected[count]["valueSource"] == selected[age]["valueSource"] == "server"
    assert selected[count]["value"] == 1 and selected[age]["value"] == 10
    assert api("GET", own)["values"] == {trash: 45, count: 3, age: 90}
    override = get(diagnosis + other)
    # This member's explicit quota replaces the organization default.
    assert override["values"][quota] == dict(min=None, minSource=None, max=QUOTA//2, maxSource="server",
                                            value=QUOTA//2, valueSource="organization")
    assert override["values"][used]["value"] == 0
    assert override["values"][member_quota] == dict(private=True, set=True)
    assert override["values"][external_folders] == dict(private=True, set=True)
    second = get(path, org="org-second")
    assert second["values"][member_quota] == second["values"][external_folders] == dict(private=True, set=False)
    api("DELETE", "/admin/external", params=dict(id=folder["id"]), admin=True)
    print("PASS private quota and external folder markers withhold IDs, names, destinations and records from other organizations")
    assert second["values"][used]["value"] == 0
    assert second["values"][trash]["value"] == 10
    assert second["values"][age]["valueSource"] == "server"
    assert second["values"][quota]["valueSource"] == "server"
    print("PASS raw diagnostics match member usage, quota and retention, disclose no content and isolate two organizations")
    return [result, override, second]

def managed_impact():
    expired = json.loads((root / "expired-review.json").read_text())
    assert put(server, expired, expected=409) == dict(code="STALE_CONFIRMATION")
    assert get(server)["revision"] == 1
    print("PASS an expired confirmation is distinct from an outdated revision and changes nothing")
    choice = {trash: 45, count: 3, age: 90}
    api("PUT", own, change(0, choice))
    api("PUT", own, change(0, {trash: 20}), who=other)
    folder = api("POST", "/folders", dict(parent="root", name="private parent"), expected=201)["id"]
    api("POST", "/folders", dict(parent=folder, name="private child"), expected=201)
    api("POST", "/nodes/trash", dict(ids=[folder]))
    old_item = discarded("private other", other)
    versioned = upload("private name", b"original")["id"]
    for data in (b"second", b"third"):
        begun = api("POST", "/uploads", dict(parent="root", name="ignored", size=len(data), replace=versioned), expected=201)
        api("PUT", "/upload", raw=data, params=dict(id=begun["id"], offset=0, sha256=sha(data)))
        api("POST", "/upload/complete", params=dict(id=begun["id"]), expected=201)
    before = get(server)
    limits = {trash: dict(max=10), count: dict(max=1), age: dict(max=10)}
    proposed = change(1, limits)
    warning = put(server, proposed, expected=409)
    assert warning == dict(code="DELETION_CONFIRMATION_REQUIRED", confirmation=warning["confirmation"],
                           organizations=["org-first"], members=2, items=5, graceDays=7), warning
    assert put(server, proposed, expected=409) == warning
    assert get(server) == before
    same_id = dict(proposed, confirmation=warning["confirmation"])
    assert put(server, same_id, expected=409) == dict(code="REQUEST_ID_REUSED")
    confirm = change(1, limits, confirmation=warning["confirmation"])
    assert put(server, change(1, {count: dict(max=2)}, confirmation=warning["confirmation"]), expected=409)["code"] == "STALE_CONFIRMATION"
    put(server, confirm, who=carol, expected=403)
    api("POST", "/nodes/restore", dict(ids=[old_item]), who=other)
    discarded("same number different item", other)
    changed_items = put(server, confirm, expected=409)
    assert changed_items == dict(code="STALE_CONFIRMATION")
    assert get(server) == before
    fresh = put(server, change(1, limits), expected=409)
    assert fresh == {**warning, "confirmation": fresh["confirmation"]} and fresh != warning
    # A preview in an unrelated organization creates a placeholder row,
    # not a saved policy. Keep the server review valid.
    preview = put(org, change(0, {count: dict(max=1)}), org="org-second", expected=409)
    assert preview["code"] == "DELETION_CONFIRMATION_REQUIRED"
    assert get(org, org="org-second") == dict(revision=0, values={})
    accepted = change(1, limits, confirmation=fresh["confirmation"])
    confirmed = put(server, accepted)
    assert put(server, accepted) == confirmed
    assert confirmed == dict(revision=2, values={**before["values"], **limits})
    assert api("GET", own) == dict(revision=1, values=choice)
    assert api("GET", effective)["values"][trash] == dict(min=10, max=10, value=10, minSource="server", maxSource="server", valueSource="server")
    assert get(org)["values"][trash] == dict(min=14)
    assert api("GET", effective, org="org-second")["values"][trash]["maxSource"] == "server"
    print("PASS confirmation counts descendants and superseded versions, binds item identities, rejects stale consent and preserves saved choices")
    stricter = {trash: dict(max=5)}
    local = put(org, change(1, stricter), who=carol, expected=409)
    assert local == dict(code="DELETION_CONFIRMATION_REQUIRED", confirmation=local["confirmation"], members=2, items=3, graceDays=7)
    action = change(1, stricter, confirmation=local["confirmation"])
    wrong_actor = put(org, action, expected=409)
    assert wrong_actor == dict(code="STALE_CONFIRMATION")
    assert put(org, action, who=carol)["revision"] == 2
    assert api("GET", effective)["values"][trash]["value"] == 5
    assert api("GET", effective, org="org-second")["values"][trash]["value"] == 10
    discarded("control", carol)
    write("impact.json", dict(versioned=versioned, choice=choice, accepted=accepted, warnings=[warning, local]))
    write("policy-answers.json", dict(
        Snapshot=[before, confirmed, get(org)], Write=[proposed, accepted, action],
        OrganizationSnapshot=[get(org, who=carol, headers=include)],
        Effective=[api("GET", effective)], Diagnosis=managed_diagnosis(), RetentionSummary=[api("GET", "/retention")],
        ServerPolicyConflict=[warning, fresh, changed_items], OrganizationPolicyConflict=[local, wrong_actor]))
    print("PASS a second policy needs its own actor-bound confirmation and the organization sees only its own counts")

def managed_protected():
    state = json.loads((root / "impact.json").read_text())
    wait(lambda: not api("GET", "/trash", who=carol)["items"], "unrelated expired trash")
    for member, days in ((alice, 45), (other, 20)):
        listing = api("GET", "/trash", who=member)
        assert len(listing["items"]) == 1 and listing["retentionDays"] == days, listing
    assert len(api("GET", "/revisions", params=dict(id=state["versioned"]))["items"]) == 3
    first = api("GET", "/retention")
    assert first["server"][trash] == dict(max=10) and first["organization"][trash] == dict(max=5)
    assert first["quotaSource"] == "organization" and first["quota"] == QUOTA//4
    assert api("GET", "/retention", org="org-second")["noticeUntil"] is None
    assert api("GET", "/retention", who=carol)["noticeUntil"] is None
    assert api("GET", "/retention", who=other)["noticeUntil"] == first["noticeUntil"]
    for attempt in range(2):
        api("PUT", "/retention/notice", dict(until=first["noticeUntil"]))
        second = api("GET", "/retention")
        assert second["noticeUntil"] and second["noticeUntil"] != first["noticeUntil"]
    assert api("GET", "/retention", who=other)["noticeUntil"] == first["noticeUntil"]
    print("PASS dismissal applies to one member, tenant and deadline even when a newer notice is waiting")
    print("PASS overlapping organization and server changes leave protected trash and file versions intact while unrelated expiry proceeds")

def managed_expired():
    state = json.loads((root / "impact.json").read_text())
    wait(lambda: all(not api("GET", "/trash", who=member)["items"] for member in (alice, other)), "trash after grace")
    def versions():
        return api("GET", "/revisions", params=dict(id=state["versioned"]))["items"]
    wait(lambda: len(versions()) == 1, "version pruning after grace")
    assert versions()[0]["number"] == 3 and versions()[0]["current"]
    assert api("GET", "/content", params=dict(id=state["versioned"]), binary=True)[0] == b"third"
    assert api("GET", own)["values"] == state["choice"]
    print("PASS cleanup enforces the new limits after the grace period and preserves the newest content and original choices")

def managed_choices():
    # Relax both scopes. The original choices must become effective again.
    assert put(org, change(2, {trash: None}))["revision"] == 3
    assert put(server, change(2, {trash: None, count: None, age: None}))["revision"] == 3
    api("PUT", own, change(0, {trash: 3}), who=carol)
    for member, value in ((alice, 45), (other, 20), (carol, 3)):
        assert api("GET", effective, who=member)["values"][trash]["value"] == value
    bounds = {trash: dict(min=10, max=30)}
    prompt = put(server, change(3, bounds), expected=409)
    assert (prompt["code"], prompt["members"], prompt["items"]) == ("DELETION_CONFIRMATION_REQUIRED", 1, 0), prompt
    assert put(server, change(3, bounds, confirmation=prompt["confirmation"]))["revision"] == 4
    for member, name in ((alice, "above"), (other, "inside"), (carol, "below")):
        discarded(name, member)

def managed_range():
    wait(lambda: not api("GET", "/trash")["items"], "upper retention bound")
    for member, value, days in ((alice, 45, 30), (other, 20, 20), (carol, 3, 10)):
        response = api("GET", "/trash", who=member)
        assert response["retentionDays"] == days and len(response["items"]) == int(member != alice), response
        assert api("GET", own, who=member)["values"][trash] == value
        assert api("GET", effective, who=member)["values"][trash]["value"] == days

    original, headers = api("GET", "/settings", binary=True)
    assert json.loads(original) == dict(trashDays=45, keepRevisions=3, revisionDays=90)
    form = dict(trashDays=45, keepRevisions=4, revisionDays=90)
    tag = {"If-Match": headers["ETag"]}
    assert api("PUT", "/settings", form, headers=tag) == form
    assert api("PUT", "/settings", form, headers=tag, expected=412)["code"] == "STALE_REVISION"
    assert api("PUT", "/settings", dict(form, trashDays=46), expected=409)["code"] == "LIMIT_CONFLICT"
    assert api("GET", "/settings") == form
    assert api("PUT", "/settings", json.loads(original)) == json.loads(original)
    assert api("GET", effective)["values"][trash]["value"] == 30
    print("PASS the old form preserves clamped choices on other edits and refuses stale or out-of-range changes")

def managed_range_expired():
    wait(lambda: all(not api("GET", "/trash", who=member)["items"] for member in (other, carol)), "lower and personal deadlines")
    print("PASS cleanup clamps above and below the inherited range, keeps an in-range deadline, and preserves each choice")

    # The server cap also constrains explicit member overrides, even when
    # already over quota. Existing bytes must remain readable.
    limit = {quota: dict(max=1)}
    prompt = put(server, change(4, limit), expected=409)
    assert prompt == dict(code="LIMIT_CONFIRMATION_REQUIRED", confirmation=prompt["confirmation"], organizations=["org-first"])
    assert put(server, change(4, limit, confirmation=prompt["confirmation"]))["revision"] == 5
    assert get(org)["values"][quota] == dict(max=QUOTA//4)
    assert api("GET", "/usage", who=other)["quota"] == 1
    capped = get(diagnosis + other)["values"]
    assert (capped[quota]["value"], capped[quota]["valueSource"]) == (1, "server")
    assert capped[member_quota] == dict(private=True, set=True)
    assert capped[external_folders] == dict(private=True, set=False)
    assert (capped[trash]["value"], capped[trash]["valueSource"]) == (20, "personal")
    usage = api("GET", "/usage")
    assert usage["quota"] == 1 and usage["used"] > 1
    assert api("POST", "/uploads", dict(parent="root", name="over", size=1), expected=507)["code"] == "QUOTA_EXCEEDED"
    state = json.loads((root / "impact.json").read_text())
    assert api("GET", "/content", params=dict(id=state["versioned"]), binary=True)[0] == b"third"
    assert put(server, change(5, {quota: None}))["revision"] == 6
    assert api("GET", "/usage")["quota"] == QUOTA//4
    assert api("GET", "/usage", who=other)["quota"] == QUOTA//2
    print("PASS a confirmed quota cap takes effect without data loss and relaxing it restores both defaults and overrides")

def managed_pending():
    # Each read has passed its initial authorization and is waiting in
    # PostgreSQL when the fixture withdraws both settings permissions.
    from concurrent.futures import ThreadPoolExecutor
    with ThreadPoolExecutor(3) as pool:
        pending = [pool.submit(get, path, expected=403, headers=headers)
                   for path, headers in ((server, {}), (org, {}), (org, include))]
        for result in pending:
            result.result()
    print("PASS withdrawing access during a read withholds server, ordinary organization and inherited snapshots")

def managed_tightenings():
    # Two reductions at the same level followed by a partial relaxation.
    # An unrelated change by an affected member must not force a new review.
    ready()
    for path in (server, org):
        for bounds in (dict(min=10), dict(min=10, max=15)):
            put(path, change(0, {count: bounds}), expected=400)
        assert get(path) == dict(revision=0, values={})
    print("PASS both administrative levels refuse a minimum version count even alongside a cap")
    before = api("PUT", own, change(0, {trash: 30, count: 3}))
    values = {trash: dict(max=20)}
    stale = put(org, change(0, values), expected=409)
    updated = api("PUT", own, change(before["revision"], {trash: 29}))
    assert put(org, change(0, values, confirmation=stale["confirmation"]), expected=409) == dict(code="STALE_CONFIRMATION")
    before = api("PUT", own, change(updated["revision"], {trash: 30}))
    for rev, days in ((0, 20), (1, 10)):
        values = {trash: dict(max=days)}
        prompt = put(org, change(rev, values), expected=409)
        assert prompt["code"] == "DELETION_CONFIRMATION_REQUIRED" and prompt["items"] == 0, prompt
        if rev == 0:
            changed = api("PUT", own, change(before["revision"], {count: 4}))
        accepted = change(rev, values, confirmation=prompt["confirmation"])
        assert put(org, accepted)["revision"] == rev+1
    assert api("PUT", own, change(changed["revision"], {count: before["values"][count]}))["values"] == before["values"]
    assert put(org, change(2, {trash: dict(max=15)}))["revision"] == 3
    assert api("GET", effective)["values"][trash]["value"] == 15
    for label in ("grace-first", "grace-second", "grace-control"):
        discarded(label, alice)
    print("PASS a change to the version count does not invalidate an unrelated trash review")

def managed_overlap():
    def names():
        return {item["name"] for item in api("GET", "/trash")["items"]}
    wait(lambda: "grace-control" not in names(), "unprotected control")
    assert names() == {"grace-first", "grace-second"}, names()
    assert api("GET", "/trash")["retentionDays"] == 30

def managed_partial_expiry():
    wait(lambda: len(api("GET", "/trash")["items"]) == 1, "first grace deadline")
    listing = api("GET", "/trash")
    assert listing["items"][0]["name"] == "grace-second" and listing["retentionDays"] == 20, listing
    discarded("race-next", alice)
    discarded("race-control", alice)
    print("PASS two tightenings then a relaxation preserve each prior deadline independently")

def managed_concurrent():
    from concurrent.futures import ThreadPoolExecutor
    from threading import Barrier
    # The worker is blocked on its first candidate. Only the last of
    # these three IDs will be old enough after either successful write.
    candidates = sorted(item["id"] for item in api("GET", "/trash")["items"])
    assert len(candidates) == 3, candidates
    start = Barrier(2)
    def save(user, days):
        request = change(3, {trash: dict(max=days)})
        start.wait(timeout=30)
        return time.monotonic(), put(org, request, who=user, expected=(200, 409))

    with ThreadPoolExecutor(2) as pool:
        one, two = pool.submit(save, alice, 27), pool.submit(save, carol, 28)
        starts, answers = zip(one.result(), two.result())
    assert answers.count(dict(code="STALE_REVISION")) == 1, answers
    current = get(org)
    assert current in answers and current["revision"] == 4, answers
    assert current["values"][trash]["max"] == (27 if current == answers[0] else 28)
    print("PASS concurrent administrators at the same revision commit once and refuse the stale update")

    # S-10 concerns new work, not the interval between scheduled scans.
    # Include the winning request itself in the five-second budget.
    started = starts[answers.index(current)]
    limit = current["values"][trash]["max"]
    assert api("GET", effective)["values"][trash]["value"] == limit
    while True:
        listing = api("GET", "/trash")
        remaining = sorted(item["id"] for item in listing["items"])
        elapsed = time.monotonic() - started
        assert elapsed <= 5, (
            f"policy save, member reads and the already-running cleanup pass took {elapsed:.3f}s "
            "(5s maximum, excludes the 30s scheduling interval)", remaining, candidates
        )
        assert listing["retentionDays"] == limit, listing
        if remaining == candidates[:-1]:
            break
        assert remaining == candidates, listing
        time.sleep(0.05)
    print(f"PASS requests and the active cleanup worker use the winning policy within five seconds ({elapsed:.3f}s)")

def managed_revoked():
    state = json.loads((root / "impact.json").read_text())
    for path in (server, org):
        get(path, expected=403)
    get(org, headers=include, expected=403)
    put(server, state["accepted"], expected=403)
    get(diagnosis + alice, who=other, expected=403)
    get(diagnosis + other, expected=403)
    assert api("GET", own)["values"] == state["choice"]
    print("PASS withdrawal also denies replay of a confirmed administrative change without removing personal access")

def managed_ui():
    # Real administrative saves, then return to the original permissions and
    # empty library before beginning the workspace verification.
    item = discarded("browser setup", alice)
    # An existing non-rounded member quota must survive a temporary server cap.
    api("PUT", "/admin/quota", dict(member=carol, bytes=2 * QUOTA + 1), admin=True)
    values = {trash: dict(min=4, max=80), count: dict(max=20), age: dict(min=14), quota: dict(max=QUOTA)}
    prompt = put(server, change(0, values), expected=409)
    assert prompt["members"] == 1 and prompt["graceDays"] == 7
    assert put(server, change(0, values, confirmation=prompt["confirmation"]))["revision"] == 1
    assert put(org, change(0, {trash: dict(min=7), quota: dict(max=QUOTA//2)}))["revision"] == 1
    api("POST", "/nodes/delete", dict(ids=[item]))

def managed_upgrade():
    ready()
    # One kept version, so the old worker's count rule also meets the minimum.
    api("PUT", own, change(0, {trash: 7, age: 7, count: 1}))
    assert put(server, change(0, {trash: dict(min=60), age: dict(min=60)}))["revision"] == 1
    discarded("legacy trash", alice)
    node = upload("legacy versions", b"original")["id"]
    data = b"updated"
    begun = api("POST", "/uploads", dict(parent="root", name="ignored", size=len(data), replace=node), expected=201)
    api("PUT", "/upload", raw=data, params=dict(id=begun["id"], offset=0, sha256=sha(data)))
    api("POST", "/upload/complete", params=dict(id=begun["id"]), expected=201)
    assert api("GET", effective)["values"][trash]["value"] == 60
    assert api("GET", effective)["values"][age]["value"] == 60
    print("PASS an existing member with seven-day deadlines inherited both 60-day minima")

def revise(node, *contents, **who):
    for data in contents:
        begun = api("POST", "/uploads", dict(parent="root", name="ignored", size=len(data), replace=node), expected=201, **who)
        api("PUT", "/upload", raw=data, params=dict(id=begun["id"], offset=0, sha256=sha(data)), **who)
        api("POST", "/upload/complete", params=dict(id=begun["id"]), expected=201, **who)

def numbers(node, **who):
    return [item["number"] for item in api("GET", "/revisions", params=dict(id=node), **who)["items"]]

def managed_floor():
    # Administrators' minimum ages conflict with a member who keeps one version.
    ready()
    api("PUT", own, change(0, {trash: 7, count: 1}))
    api("PUT", own, change(0, {count: 1}), org="org-second")
    control = upload("no minimum", b"one", org="org-second")["id"]
    revise(control, b"two", b"three", org="org-second")
    wait(lambda: numbers(control, org="org-second") == [3], "the count without a minimum")
    print("PASS the version count prunes at once without a minimum age")
    assert put(server, change(0, {trash: dict(min=20), age: dict(min=30)}))["revision"] == 1
    assert put(org, change(0, {trash: dict(min=60), age: dict(min=60)}))["revision"] == 1
    floor = upload("floor", b"1")["id"]
    revise(floor, b"2", b"3", b"4", b"5")
    shared = upload("default count", b"one", who=other)["id"]
    revise(shared, b"two", b"three", who=other)
    # The kept versions count toward the quota, whatever the count allows.
    assert api("GET", "/usage")["used"] == 5
    discarded("held", alice)
    folder = api("POST", "/admin/external", dict(name="Archive", destination="fixture-external", quotaBytes=2048),
                 admin=True, expected=201)["id"]
    api("PUT", "/admin/external/access", dict(granteeId=other, role="editor"), params=dict(id=folder), admin=True)
    external = upload("external", b"first", parent=folder, who=other)["id"]
    revise(external, *(b"%d" % n for n in range(2, 27)), who=other)
    write("floor.json", dict(floor=floor, shared=shared, external=external))

def managed_floor_pruned():
    state = json.loads((root / "floor.json").read_text())
    wait(lambda: 1 not in numbers(state["floor"]), "a version beyond both the count and the minimum age")
    assert numbers(state["floor"]) == [5, 4, 3, 2]
    print("PASS under two minimums the stricter one decides, and a version beyond the count is deleted only once it is older")
    # The folder's oldest version is new. Neither minimum protects it.
    wait(lambda: numbers(state["external"], who=other) == list(range(26, 1, -1)), "the external folder's own version count")
    print("PASS an external folder keeps its newest 25 versions and no inherited minimum")

def managed_floor_impact():
    state = json.loads((root / "floor.json").read_text())
    # Alice already keeps one version. Only the other member loses versions,
    # and the one already past the minimum age is counted as well. The
    # external folder's 25 versions are never part of a warning.
    prompt = put(org, change(1, {count: dict(max=1)}), expected=409)
    assert (prompt["code"], prompt["members"], prompt["items"]) == ("DELETION_CONFIRMATION_REQUIRED", 1, 2), prompt
    # Without the organization's minimum the server's 30 days remain. All of
    # Alice's older versions go sooner. The other member's rules change too,
    # but no version exceeds that count.
    prompt = put(org, change(1, {age: None}), expected=409)
    assert (prompt["code"], prompt["members"], prompt["items"]) == ("DELETION_CONFIRMATION_REQUIRED", 2, 3), prompt
    assert put(org, change(1, {age: None}, confirmation=prompt["confirmation"]))["revision"] == 2
    assert numbers(state["floor"]) == [5, 4, 3, 2]
    print("PASS warnings count exactly the versions a count or a removed minimum age releases, without external folders")

def managed_floor_grace():
    state = json.loads((root / "floor.json").read_text())
    wait(lambda: 2 not in numbers(state["floor"]), "a version past the protected minimum")
    assert numbers(state["floor"]) == [5, 4, 3]
    print("PASS a removed minimum age still holds back the count during the grace period")

def managed_floor_released():
    state = json.loads((root / "floor.json").read_text())
    wait(lambda: 3 not in numbers(state["floor"]), "a version past the remaining server minimum")
    assert numbers(state["floor"]) == [5, 4]
    assert numbers(state["shared"], who=other) == [3, 2, 1]
    assert numbers(state["external"], who=other) == list(range(26, 1, -1))
    assert [item["name"] for item in api("GET", "/trash")["items"]] == ["held"]
    print("PASS after the grace period the server's shorter minimum still holds back the count")

phases = {fn.__name__: fn for fn in (managed_upgrade, managed_ui, managed_existing, managed_ceilings, managed_bound, managed_unbound,
                                          managed_limits, managed_read, managed_impact, managed_protected, managed_expired,
                                          managed_choices, managed_range, managed_range_expired, managed_pending, managed_revoked,
                                          managed_tightenings, managed_overlap, managed_partial_expiry, managed_concurrent,
                                          managed_floor, managed_floor_pruned, managed_floor_impact, managed_floor_grace,
                                          managed_floor_released)}
