#!/usr/bin/env bash
# withhold.sh against a stand-in installer with a made-up invitation, which must reach neither standard output nor
# standard error. Needs only bash and coreutils, grep and sed.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
export FP_HOME=$work/home
invitation=$FP_HOME/runtime/credentials/enrollment-invitation
mkdir -p "${invitation%/*}"
token=$(printf 'Test-only_%033d' 7)
[[ "$token" =~ ^.{43}$ ]]
# shellcheck source=/dev/null
source ./withhold.sh

store() { printf '%s' "$token" >"$invitation"; }
plain() { store; printf 'installed\n\n  %s\n\nIf it expires\n' "$token"; echo progress >&2; }
link() { store; printf 'Open\n\n  https://fp-admin.localhost:8444/#invitation=%s\n\nIf it expires\n' "$token"; }
decorated() { store; printf 'code: %s.\n"%s"\nx%sx\n\033[1m%s\033[0m\nIf it expires\n' "$token" "$token" "$token" "$token"; }
repeated() { store; printf '%s %s%s\n%s\nIf it expires\n' "$token" "$token" "$token" "$token"; printf '%s\n' "$token" >&2; }
wrapped() { store; printf 'code: %s\r\n    %s.\nIf it expires\n' "${token:0:20}" "${token:20}"; }
wrapped_failing() { wrapped; return 3; }
failing() { decorated; echo 'If it expires'; return 3; }
early() { printf 'code: %s.\nx%sx\nIf it expires\n' "$token" "$token"; printf '%s\n' "$token" >&2; return 3; }
silent() { printf 'code: %s.\nIf it expires\n' "$token"; }
# Hang with a child process, before and after there is an invitation; the second one also ignores the request to stop.
hanging() { decorated; echo $BASHPID >"$work/pid"; sleep 300; echo never; }
hanging_early() { printf 'code: %s.\nIf it expires\n' "$token"; echo $BASHPID >"$work/pid"; trap '' TERM; sleep 300; echo never; }
strange() { printf 'two\nlines %s' "$token" >"$invitation"; printf 'code: %s.\nIf it expires\n' "$token"; }

# expect STATUS PRINTED COMMAND: PRINTED says whether the cleaned output must be there.
expect() {
    local status=0
    rm -f "$invitation"
    run_withheld "$work/raw" "$3" >"$work/out" 2>"$work/err" || status=$?
    [[ $status == "$1" ]] || { echo "$3: status $status instead of $1" >&2; exit 1; }
    if cat "$work/out" "$work/err" | tr -d '[:space:]' | grep -caF -e "$token" >/dev/null; then echo "$3: the invitation was printed" >&2; exit 1; fi
    if [[ $2 == printed ]]; then grep -q 'If it expires' "$work/out"; grep -qF '[withheld]' "$work/out"
    else ! grep -q 'If it expires' "$work/out" "$work/err" || { echo "$3: the output was printed" >&2; exit 1; }; [[ -s "$work/err" ]]; fi
    tr -d '[:space:]' <"$work/raw" | grep -caF -e "$token" >/dev/null
    [[ $(stat -c %a "$work/raw") == 600 ]]
}
for command in plain link decorated repeated; do expect 0 printed "$command"; done
expect 3 printed failing
expect 3 printed early
expect 1 withheld wrapped
expect 3 withheld wrapped_failing
expect 1 withheld silent
expect 1 withheld strange
for command in hanging hanging_early; do
    FP_WITHHOLD_SECONDS=2 expect 124 printed "$command"
    ! grep -q never "$work/raw" || { echo "$command: the command went on" >&2; exit 1; }
    ! kill -0 -- "-$(<"$work/pid")" 2>/dev/null || { echo "$command: a process is still running" >&2; exit 1; }
    grep -q 'did not end within 2 seconds' "$work/err"
done
# As the drivers call it: errexit stops them at a failed installation.
if bash -c 'set -euo pipefail; source ./withhold.sh; run_withheld "$1" false; echo continued' _ "$work/raw" >"$work/out" 2>&1; then
    echo 'a failed installation went on' >&2; exit 1
fi
! grep -q continued "$work/out" || { echo 'a failed installation went on' >&2; exit 1; }
echo 'PASS an invitation is removed from the output before anything is printed, a failed command still fails and one that hangs is stopped'
