#!/usr/bin/env bash
# Claude Code status adapter installed by ngterm's Help ▸ Install Agent Status Hooks command.
# agent-owner.sh keeps a worker agent's hooks off the spawner's row. The argv reaches the shared
# wrapper unchanged except for the two payload rewrites at the end.
set -u

# A background job of Claude Code's daemon (CLAUDE_JOB_DIR is set: Claude Code moves a conversation there on
# /background or on a Left arrow at its empty prompt) has the daemon's NGTERM_*, which name the pane the daemon was
# started in: a session long gone, or another one's. `ngtermctl agent rerun` finds the pane that holds this
# conversation from the payload and runs this hook again as that pane; with none it runs nothing, silently.
if [ -n "${CLAUDE_JOB_DIR:-}" ] && [ -z "${NGTERM_AGENT_LOCATED:-}" ]; then
  command -v "${NGTERMCTL:-ngtermctl}" >/dev/null 2>&1 || exit 0
  rerun=(agent rerun claude)
  [ -n "${NGTERM_SOCKET:-}" ] && rerun+=(--socket "$NGTERM_SOCKET")
  exec "${NGTERMCTL:-ngtermctl}" "${rerun[@]}" -- "${BASH:-bash}" "$0" "$@"
fi

[ -n "${NGTERM_SESSION_ID:-}" ] || exit 0

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" 2>/dev/null && pwd)
status_wrapper=${NGTERM_STATUS_WRAPPER:-"$script_dir/ngterm-agent-status.sh"}

. "$script_dir/agent-owner.sh"
spawned_by_agent && exit 0

# Pipes $payload to `ngtermctl agent hook claude <event>`, the pane addressed as the status wrapper addresses it.
report_agent() {
  local args=(agent hook claude "$1" --target "$NGTERM_SESSION_ID")
  [ -n "${NGTERM_PANE:-}" ] && args+=(--pane "$NGTERM_PANE")
  [ -n "${NGTERM_PANE_ID:-}" ] && args+=(--pane-id "$NGTERM_PANE_ID")
  [ -n "${NGTERM_SOCKET:-}" ] && args+=(--socket "$NGTERM_SOCKET")
  printf '%s' "$payload" | "${NGTERMCTL:-ngtermctl}" "${args[@]}" >/dev/null 2>&1 || true
}

export NGTERM_STATUS_WALKED=1

# the completed->active rewrite drops the caller's flags: a carried --auto-reset would idle the row on the
# next visit while a background agent still runs. stdin is read only when it is not a terminal. Its first
# 4096 characters wait 2 s at most, so an inherited open pipe that sends nothing never hangs a hook; a full
# head or a chat record reads the rest to EOF, as its writer closes the pipe. bash 3.2's read returns 1 at
# EOF and on timeout alike, so the payload is tested, not the status.
payload=
if [ ! -t 0 ]; then
  IFS= read -r -d '' -n 4096 -t 2 payload || true
  record_re='"hook_event_name"[[:space:]]*:[[:space:]]*"(UserPromptSubmit|PermissionRequest)"'
  if [ "${CLAUDE_CODE_ENTRYPOINT:-}" = cli ] &&
    { [ "${1:-}" = active ] || [ "${1:-}" = blocked ]; } && [[ $payload =~ $record_re ]]; then
    event=${BASH_REMATCH[1]}
    rest=$(cat)
    payload=$payload$rest
    subagent_re='(^|[^\\])"agent_id"[[:space:]]*:[[:space:]]*"[^"]'
    if [ "$event" = PermissionRequest ] || ! [[ $payload =~ $subagent_re ]]; then
      report_agent "$event"
    fi
  elif [ "${#payload}" -eq 4096 ]; then
    # a full head is a payload whose writer closes the pipe, so cat ends, where read takes 2 s for 150 KB
    rest=$(cat)
    payload=$payload$rest
  fi
fi

# the platform picks the parser: a Linux /usr/bin/plutil may be GNUstep's, which has no `-extract raw`, so Linux
# reads the field with python3, else jq
field() { # key path value, array length for an array, empty when absent or unparseable
  if [[ $OSTYPE == darwin* ]]; then
    if v=$(printf '%s' "$payload" | /usr/bin/plutil -extract "$1" raw -o - - 2>/dev/null); then printf '%s' "$v"; fi
  elif command -v python3 >/dev/null 2>&1; then
    printf '%s' "$payload" | python3 -c 'import json, sys
value = json.load(sys.stdin)
for key in sys.argv[1].split("."):
    value = value[int(key)] if isinstance(value, list) else value[key]
if isinstance(value, list): print(len(value), end="")
elif isinstance(value, (str, int, float)) and not isinstance(value, bool): print(value, end="")' "$1" 2>/dev/null
  elif command -v jq >/dev/null 2>&1; then
    printf '%s' "$payload" | jq -r --arg p "$1" \
      'getpath($p | split(".") | map(tonumber? // .)) | if type == "array" then length else . // empty end' 2>/dev/null
  fi
}

running_agent() {
  n=$(field background_tasks)
  case "$n" in '' | *[!0-9]*) return 1 ;; esac
  i=0
  while [ "$i" -lt "$n" ]; do
    if [ "$(field "background_tasks.$i.status")" = running ]; then
      case "$(field "background_tasks.$i.type")" in
        subagent | workflow) return 0 ;;
        shell) [ "${NGTERM_CLAUDE_IGNORE_SHELLS:-}" = 1 ] || return 0 ;;
      esac
    fi
    i=$((i + 1))
  done
  return 1
}

if [ -n "$payload" ]; then
  if [ -n "$(field agent_id)" ]; then
    [ "${1:-}" = active ] && set -- "$@" --if-idle
  elif [ "${1:-}" = completed ] && [ "$(field hook_event_name)" = Stop ] && running_agent; then
    set -- active --blink
  fi
fi

exec "$status_wrapper" "$@"
