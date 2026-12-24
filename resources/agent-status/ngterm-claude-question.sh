#!/usr/bin/env bash
# Claude Code AskUserQuestion adapter installed by ngterm's Help ▸ Install Agent Status Hooks command.
# It hands the hook payload to `ngtermctl agent-question`, whose stdout is the hook's decision; no output
# leaves the question to Claude. ngterm-agent-status.sh says how the ngtermctl path is resolved.
set -u

[ -n "${NGTERM_SESSION_ID:-}" ] && [ -n "${NGTERM_PANE_ID:-}" ] || exit 0
# a question is held only for a paired phone, so without ngterm's phone marker the hook does no other work;
# ngtermctl parses the file again before it reads the payload
grep -Fqs 'ngterm-phone:' "${HOME:-}/.ssh/authorized_keys" || exit 0

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" 2>/dev/null && pwd)
. "$script_dir/agent-owner.sh"
spawned_by_agent && exit 0

cli=${NGTERMCTL:-ngtermctl}
command -v "$cli" >/dev/null 2>&1 || exit 0

socket=()
[ -n "${NGTERM_SOCKET:-}" ] && socket=(--socket "$NGTERM_SOCKET")
exec "$cli" agent-question "${socket[@]+"${socket[@]}"}" 2>/dev/null
