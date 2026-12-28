"""Validate actual retention requests and responses against both signed and shared contracts."""
import json
from jsonschema import Draft202012Validator

shared = json.load(open("/contracts/settings/v1.openapi.json"))
files = json.load(open("/files/files.openapi.json"))
records = json.load(open("/answers.json"))
managed = "ServerPolicyConflict" in records
if managed:
    assert set(records) == {"Snapshot", "OrganizationSnapshot", "Effective", "Diagnosis", "Write", "ServerPolicyConflict", "OrganizationPolicyConflict", "RetentionSummary"}
else:
    assert set(records) == {"Snapshot", "Effective", "Write", "Conflict"}
    assert {error["code"] for error in records["Conflict"]} == {"REQUEST_ID_REUSED", "STALE_REVISION"}
routes = files["paths"]
personal = routes["/api/v1/plugins/org.fuzzypeanut.files/settings/personal"]
effective = routes["/api/v1/plugins/org.fuzzypeanut.files/settings/effective"]
def schema(obj):
    return obj["content"]["application/json"]["schema"]

operations = {
    "Snapshot": [schema(personal[verb]["responses"]["200"]) for verb in ("get", "put")],
    "Effective": [schema(effective["get"]["responses"]["200"])],
    "Write": [schema(personal["put"]["requestBody"])],
    "Conflict": [schema(personal["put"]["responses"]["409"])],
}
if managed:
    settings = [routes["/api/v1/plugins/org.fuzzypeanut.files/settings/" + level] for level in ("server", "organization")]
    operations["Snapshot"] = [schema(route[verb]["responses"]["200"]) for route in settings for verb in ("get", "put")]
    operations["OrganizationSnapshot"] = [schema(settings[1]["get"]["responses"]["200"])]
    operations["Write"] = [schema(route["put"]["requestBody"]) for route in settings]
    operations["ServerPolicyConflict"], operations["OrganizationPolicyConflict"] = [
        [schema(route["put"]["responses"]["409"])] for route in settings]
    report = routes["/api/v1/plugins/org.fuzzypeanut.files/settings/diagnosis/{member}"]
    assert set(report) == {"get"}
    operations["Diagnosis"] = [schema(report["get"]["responses"]["200"])]
    operations["RetentionSummary"] = [schema(routes["/api/v1/plugins/org.fuzzypeanut.files/retention"]["get"]["responses"]["200"])]
for name, examples in records.items():
    assert examples, name
    validators = []
    if name in ("ServerPolicyConflict", "OrganizationPolicyConflict", "Conflict"):
        level = {"ServerPolicyConflict": "server", "OrganizationPolicyConflict": "organization", "Conflict": "personal"}[name]
        conflict = shared["paths"]["/settings/" + level]["put"]["responses"]["409"]
        validators.append(Draft202012Validator({**shared, **schema(conflict)}))
    elif name != "RetentionSummary":
        # Personal routes have stricter schemas than the administrative ones.
        scoped = "Personal" + name if not managed and name in ("Snapshot", "Write") else name
        validators.append(Draft202012Validator({**shared, "$ref": "#/components/schemas/" + scoped}))
    validators.extend(Draft202012Validator({**files, **spec}) for spec in operations[name])
    for example in examples:
        for validator in validators:
            validator.validate(example)
if managed:
    report = Draft202012Validator({**files, **operations["Diagnosis"][0]})
    own = Draft202012Validator({**files, **operations["Effective"][0]})
    values = records["Diagnosis"][0]["values"]
    for key in ("org.fuzzypeanut.files.member-quota", "org.fuzzypeanut.files.external-folders"):
        assert not report.is_valid({"values": {k:v for k,v in values.items() if k != key}})
        for item in (["name"], 1000, {"private":True,"set":True,"id":"leak"}, {"private":False,"set":True}):
            assert not report.is_valid({"values": {**values, key:item}})
    assert not own.is_valid(records["Diagnosis"][0])
    assert not report.is_valid(records["Effective"][0])
    print("PASS the Files contract rejects extra record data and distinguishes member and diagnostic views")
    projected = records["OrganizationSnapshot"][0]
    assert projected["inherited"]
    for route in [settings[0]["get"], settings[0]["put"], settings[1]["put"]]:
        assert not Draft202012Validator({**files, **schema(route["responses"]["200"])}).is_valid(projected)
    read = Draft202012Validator({**files, **operations["OrganizationSnapshot"][0]})
    assert not read.is_valid(dict(projected, inherited={"revision": 5}))
    assert not read.is_valid(dict(projected, inherited={"org.fuzzypeanut.files.storage-used": {"max": 1}}))
    print("PASS only the organization GET admits the public inherited limits and rejects unrelated data")
    local = Draft202012Validator({**files, **operations["OrganizationPolicyConflict"][0]})
    assert not local.is_valid(dict(records["OrganizationPolicyConflict"][0], organizations=["another"]))
    assert not local.is_valid(dict(records["OrganizationPolicyConflict"][0], members=-1))
    print("PASS administrative settings snapshots, writes and applied limits conform to both APIs, and the Files API constrains deletion warnings")
else:
    print("PASS Files retention requests, snapshots, effective settings and both conflicts conform to settings v1 and the Files API")
