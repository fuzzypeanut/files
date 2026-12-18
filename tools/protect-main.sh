#!/usr/bin/env bash
# Protect main: pull requests only, the required checks below, enforced for administrators, no force
# pushes or deletion. Needs admin rights on the repository and the gh CLI. Not applied before the official
# beta (owner decision, 2026-12-17).
# Usage: bash tools/protect-main.sh [OWNER/REPOSITORY]   (default fuzzypeanut/files)
# The check names are this repository's job names; keep them in step when you rename or add jobs.
set -euo pipefail
repository=${1:-fuzzypeanut/files}
gh api -X PUT "repos/$repository/branches/main/protection" --input - <<'JSON'
{
  "required_status_checks": {
    "strict": true,
    "contexts": ["build (ubuntu-24.04)", "build (ubuntu-24.04-arm)", "licenses", "sign-off", "public-history",
                 "service (pinned, ubuntu-24.04)", "service (pinned, ubuntu-24.04-arm)",
                 "browser (pinned, ubuntu-24.04)", "browser (pinned, ubuntu-24.04-arm)"]
  },
  "enforce_admins": true,
  "required_pull_request_reviews": {"required_approving_review_count": 0},
  "restrictions": null,
  "allow_force_pushes": false,
  "allow_deletions": false
}
JSON
echo "Protected main on $repository."
