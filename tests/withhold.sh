# Sourced; needs FP_HOME and pipefail. CI logs are public, and the installer ends with the administrator's one-time
# invitation: alone on a line, or in the sign-in link of an external identity provider. No output is printed before it is
# complete, cleaned and checked.
#
#   run_withheld RAW COMMAND... runs COMMAND with its whole output in the private file RAW, then prints it without the
#                               invitation. Returns COMMAND's status, or 1 if the output could not be cleaned or if a
#                               successful COMMAND left no invitation to look for. After FP_WITHHOLD_SECONDS (default
#                               3600) it stops COMMAND, prints what there is and returns 124: a CI job that reaches its
#                               own limit is ended at once and would leave no trace of a COMMAND that hangs.
#   withhold FILE               prints FILE without the invitation, or fails and prints nothing of it
withhold() {
    local file=$1 invitation=$FP_HOME/runtime/credentials/enrollment-invitation secret script shown=0
    local -a search
    if [[ -s "$invitation" ]]; then
        secret=$(<"$invitation")
        [[ "$secret" =~ ^[A-Za-z0-9_-]{43}$ ]] || { echo 'The invitation does not look like one; the output is withheld.' >&2; return 1; }
        script="s/$secret/[withheld]/g" search=(-F -f "$invitation")
    else
        # The command ended before there was an invitation. Withhold everything that could be one.
        script='s/[A-Za-z0-9_-]{43,}/[withheld]/g' search=(-E -e '[A-Za-z0-9_-]{43,}')
    fi
    rm -f -- "$file.cleaned"
    # The expression goes through a file descriptor: a command line shows in the process list.
    (umask 077; LC_ALL=C sed -E -f <(printf '%s\n' "$script" 's/(#invitation=)[A-Za-z0-9_-]+/\1[withheld]/g') -- "$file" >"$file.cleaned") || return 1
    LC_ALL=C grep -qa "${search[@]}" -- "$file.cleaned" || shown=$?
    if [[ $shown == 1 && -n "${secret:-}" ]]; then
        # The above works line by line. An invitation that is wrapped over lines is not replaced, so nothing is printed.
        shown=0
        LC_ALL=C tr -d '[:space:]' <"$file.cleaned" | LC_ALL=C grep -qa "${search[@]}" || shown=$?
    fi
    [[ $shown == 1 ]] || { echo 'The cleaned output shows the invitation, or could not be checked; it is withheld.' >&2; return 1; }
    cat -- "$file.cleaned"
}
run_withheld() {
    local raw=$1 status=0 limit=${FP_WITHHOLD_SECONDS:-3600} started=$SECONDS command
    shift
    echo 'The output follows when the command has ended.'
    rm -f -- "$raw"
    (umask 077; : >"$raw") || return 1
    # Job control gives COMMAND, which may be a function, a process group of its own, so that all of it can be stopped.
    set -m
    ("$@") >"$raw" 2>&1 &
    command=$!
    set +m
    while kill -0 "$command" 2>/dev/null && (( SECONDS - started < limit )); do sleep 0.2; done
    if kill -0 "$command" 2>/dev/null; then
        echo "The command did not end within $limit seconds; it is stopped." >&2
        kill -TERM -- "-$command" 2>/dev/null || true
        for _ in $(seq 1 50); do kill -0 -- "-$command" 2>/dev/null || break; sleep 0.2; done
        kill -KILL -- "-$command" 2>/dev/null || true
        wait "$command" 2>/dev/null || true
        status=124
    else
        wait "$command" || status=$?
    fi
    if [[ $status == 0 && ! -s "$FP_HOME/runtime/credentials/enrollment-invitation" ]]; then
        echo 'There is no invitation to look for in the output; it is withheld.' >&2
        return 1
    fi
    withhold "$raw" || [[ $status != 0 ]] || status=1
    return "$status"
}
