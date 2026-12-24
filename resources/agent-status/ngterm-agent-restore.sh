#!/usr/bin/env bash
# ngterm-agent-restore — keep a pane's restore pin on the Claude Code conversation or the Pi session it is in.
#
#   ngterm-agent-restore.sh claude start   # Claude Code SessionStart
#   ngterm-agent-restore.sh claude prompt  # Claude Code UserPromptSubmit
#   ngterm-agent-restore.sh claude end     # Claude Code SessionEnd
#   ngterm-agent-restore.sh pi start       # the Pi extension: a session started, resumed, forked or reloaded
#   ngterm-agent-restore.sh pi prompt      # the Pi extension: a turn started
#   ngterm-agent-restore.sh pi end         # the Pi extension: the session ended
#
# Installed by ngterm's Help ▸ Install Agent Status Hooks command. An ngterm extension beyond upstream, which
# ships this only as a cookbook recipe (claude-session-resume) and as the SessionStart-pin pattern in its skill.
#
# In rerun restore mode, and in Live mode after a reboot, a pane re-runs its captured foreground argv, or its
# `session restore` pin. A bare `claude`
# argv comes back as a NEW conversation, and `claude --resume X` stays on X after /clear or /resume switched the
# process elsewhere. These hooks pin the LIVE conversation instead, on every session start (resume, clear, compact,
# fork), so the next launch reattaches to the latest one:
#
#   claude --resume <session_id> <options> || claude <options>
#
# The options are those of a fixed list that this Claude Code was started with (the model, the permission mode and a
# few more), so that it comes back as the user started it. `ngtermctl agent options` reads them from the argv of the
# agent above this hook, which bash cannot read whole on macOS, and quotes them for the shell of the pane. It never
# prints a prompt or a value that can hold a secret. With an `ngtermctl` that does not know it, an argv that cannot be
# read or a pin that ngterm refuses, the pin has no options. The permission mode of a prompt's payload and the model of
# a /clear or a compaction replace those of the argv, as the user can change them in the agent. They belong to the
# process: a compaction keeps them, a /clear or a /resume hands them from the end of one conversation to the start of the
# next in a file of the pane, and any other start begins with those of its own argv. A conversation that ended in plan
# mode comes back in plan mode from a /resume, which no payload tells before its first prompt. Until then the pin has the
# default mode, or plan mode if Claude Code was in it.
#
# `claude --resume` opens a background session that still runs, but it refuses to with options. The pin of a job thus
# tries `claude attach <job>` between its two commands.
#
# On POSIX, a Claude launched through ngswap instead pins helper-generated resume and fresh commands that preserve
# its account and configuration. This branch needs python3 and ngswap's ngswap-session.py recipe, configurable via
# NGSWAP_SESSION_HELPER. Its private descriptors use stable session/pane slots and are replaced atomically on each
# pin, so compaction and /clear do not accumulate unused descriptors. A conversation with no prompt yet has a slot of
# its own (`new`), so that it does not replace the descriptor a kept pin names. Windows keeps the ordinary pin form.
#
# The fallback starts a fresh claude when the conversation cannot be resumed: Claude Code fires SessionStart before
# the first message, and a conversation that never got one is not resumable ("No conversation found"). Claude Code
# exits 0 when quit (/exit, Ctrl-C twice, Ctrl-D), so the fallback runs only on that failure, a crash or a signal. No
# exit status tells these apart (a stopped process on Windows exits 1 too), so the fallback must not cost the pane the
# conversation that crashed: a new claude (source `startup`) pins at once only in a pane without a pin, and takes the
# pin of another conversation at its own first prompt. A file in TMPDIR marks it as new until then. The file also holds
# the mode and the model that the pin was made with, so a prompt makes a call only when the mode changed.
#
# The pin is shell code typed into the pane's login shell (fish, bash, zsh or PowerShell 7 all take `a || b`),
# sticky and persisted, so the payload's `session_id` must be UUID-shaped, hex digits and dashes only. The ngswap
# helper shell-quotes its interpreter, script and descriptor paths. Invalid ids or failed preparation leave the
# existing pin alone.
#
# What pins, and what clears: only the interactive CLI pins. A `claude -p` run (also one spawned by a tool call of
# the pane's interactive claude, which inherits its environment) and an Agent SDK run have CLAUDE_CODE_ENTRYPOINT
# `sdk-cli`, `sdk-ts`, `sdk-py`, …: Claude Code rewrites an inherited `cli` to `sdk-cli` for a non-interactive run
# before any hook fires. A payload with an `agent_id` comes from inside a subagent. SessionEnd clears the pin only on
# a deliberate exit (reason `prompt_input_exit` or `logout`), and with `--ended`: the next start of the pane then gives
# its shell, where `--clear` goes back to the saved command or the command the pane was made with, which can start a new
# claude. A killed process (SIGHUP when ngterm quits) ends with
# `other`, and `clear` and `resume` are followed by a SessionStart that re-pins, so all three keep it.
#
# Pi: its extension writes a payload of the same shape and calls only from the interactive Pi of the pane. The pin is
#
#   pi --session '<session file>' <flags> || pi <flags>
#
# by the file, as Pi finds an id only among the sessions of the directory it starts in, and asks whether to fork
# another directory's. The payload is JSON, so a path it escapes (a quote, a backslash), or one with a quote that ends
# a string in one of the shells, is pinned by its UUID instead. Pi writes the file at the first message, and starts an
# empty session at a path not written yet. The flags are those of Pi's command line that limit its tools, resources and
# instructions (`--no-tools`), quoted by the extension: a session must not come back with more access than it had. With
# flags that cannot be quoted, or a pin that ngterm refuses, the pane has no pin. A Pi that another agent of the pane
# started (agent-owner.sh) does nothing here.
# The fallback also runs when a signal or a crash ended the resumed Pi. Thus a Pi that starts with a new session (source
# `startup`, also at its first prompt) follows the rule of a new claude above.
# Only the user's own quit (/quit, Ctrl-C twice, Ctrl-D: reason `quit`) clears the pin; the extension tells a Pi that a
# signal or a lost terminal ended as `killed`.
#
# ngterm's chat view: the pane's agent record follows the conversation the same way. Each start and each end (whatever
# its reason) pipes the payload to `ngtermctl agent hook claude SessionStart|SessionEnd`, under the same guards: the
# start sets the record, the end clears it when it names the record's conversation.
#
# As a hook it must never disturb the agent: no output (Claude Code adds a SessionStart hook's stdout to the
# conversation), always exit 0, and outside ngterm (NGTERM_SESSION_ID unset) it does nothing. Payload parsing uses
# bash's own regex and needs no jq or python; only the optional ngswap preparation uses python3.
#
# ngtermctl resolution: $NGTERMCTL, else the path the installer bakes in, else `ngtermctl` on PATH.

trap 'exit 0' EXIT
exec >/dev/null 2>&1

# A background job of Claude Code's daemon (CLAUDE_JOB_DIR is set: Claude Code moves a conversation there on
# /background or on a Left arrow at its empty prompt) has the daemon's NGTERM_*, which name the pane the daemon was
# started in: a session long gone, or another one's. `ngtermctl agent rerun` finds the pane that holds this
# conversation from the payload and runs this hook again as that pane; with none it runs nothing, silently. A prompt has
# nothing to do there: a job goes on with a conversation that is not new.
if [ -n "${CLAUDE_JOB_DIR:-}" ] && [ "${2:-}" = prompt ]; then exit 0; fi
if [ -n "${CLAUDE_JOB_DIR:-}" ] && [ -z "${NGTERM_AGENT_LOCATED:-}" ]; then
  command -v "${NGTERMCTL:-ngtermctl}" >/dev/null 2>&1 || exit 0
  rerun=(agent rerun claude)
  [ -n "${NGTERM_SOCKET:-}" ] && rerun+=(--socket "$NGTERM_SOCKET")
  exec "${NGTERMCTL:-ngtermctl}" "${rerun[@]}" -- "${BASH:-bash}" "$0" "$@"
fi

[ -n "${NGTERM_SESSION_ID:-}" ] || exit 0

agent=${1:-}
event=${2:-}

payload=
if [ ! -t 0 ]; then
  # bash reads a pipe byte by byte, 1 s for a prompt of 100 KB, so `cat` reads what a full head leaves
  if IFS= read -r -d '' -n 4096 -t 5 payload; then payload=$payload$(cat); fi
fi

# A top-level string field of the payload. The key must not follow a backslash: a key quoted inside a string value is
# escaped (\"session_id\"), so the match cannot come from a message or a path. Claude Code writes the ids first.
string_field() {
  local re="(^|[^\\])\"$1\"[[:space:]]*:[[:space:]]*\"([^\"\\]*)\""
  [[ $payload =~ $re ]] || return 1
  printf '%s' "${BASH_REMATCH[2]}"
}

session_id() {
  local id uuid_re='^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$'
  id=$(string_field session_id) || return 1
  [[ $id =~ $uuid_re ]] || return 1
  printf '%s' "$id"
}

restore() {
  local args=(session restore "$@" --target "$NGTERM_SESSION_ID")
  [ -n "${NGTERM_PANE_ID:-}" ] && args+=(--pane-id "$NGTERM_PANE_ID")
  [ -n "${NGTERM_SOCKET:-}" ] && args+=(--socket "$NGTERM_SOCKET")
  "${NGTERMCTL:-ngtermctl}" "${args[@]}" </dev/null
}

# The user ended the pane's agent. An ngterm from before `--ended` gets the clear it knows.
agent_ended() {
  restore --ended "$agent" || restore --clear
}

# Pipes the payload to `ngtermctl agent hook <agent> <event>`, the pane addressed as the status hooks address it.
agent_hook() {
  local args=(agent hook "$agent" "$1" --target "$NGTERM_SESSION_ID")
  [ -n "${NGTERM_PANE:-}" ] && args+=(--pane "$NGTERM_PANE")
  [ -n "${NGTERM_PANE_ID:-}" ] && args+=(--pane-id "$NGTERM_PANE_ID")
  [ -n "${NGTERM_SOCKET:-}" ] && args+=(--socket "$NGTERM_SOCKET")
  printf '%s' "$payload" | "${NGTERMCTL:-ngtermctl}" "${args[@]}" || true
}

# What the pin of conversation $1 was made with: `new` until its first prompt, the permission mode and the model.
state_file() {
  printf '%s/ngterm-claude-pin-%s-%s' "${TMPDIR:-/tmp}" "${UID:-0}" "$1"
}

# Another user can put a file or a link under that name in a shared directory.
read_state() {
  new= mode= model=
  [ -f "$1" ] && [ ! -L "$1" ] && [ -O "$1" ] || return 1
  { read -r new; read -r mode; read -r model; } <"$1"
  return 0
}

write_state() {
  rm -f -- "$1"
  (set -C; umask 077; printf '%s\n' "$new" "$mode" "$model" >"$1") || true
}

# What a /clear or a /resume hands to the next conversation of the same process.
handover_file() {
  state_file "${NGTERM_PANE_ID:-$NGTERM_SESSION_ID-${NGTERM_PANE:-left}}"
}

agent_options() {
  "${NGTERMCTL:-ngtermctl}" agent options claude ${mode:+--permission-mode "$mode"} ${model:+--model "$model"} "$@" \
    2>/dev/null </dev/null
}

# Pins conversation $1. $2 names the ngswap slot of its descriptor, and the rest is a condition for `session restore`.
pin_claude() {
  local id=$1 name=$2 job=${CLAUDE_JOB_DIR##*[/\\]}
  [[ $job =~ ^[0-9A-Za-z_][0-9A-Za-z_-]{0,15}$ ]] || job=
  shift 2
  if [ "${NGSWAP_RUN_PROVIDER:-}" = claude ] || {
    [ -z "${NGSWAP_RUN_PROVIDER:-}" ] && [ -n "${NGSWAP_DEFAULT_ROOT:-}" ]
  }; then
    # A bare restore pin loses the account just as a bare companion launch
    # does. Prepare both paths in this hook's still-correct environment.
    local launcher resume_command fresh_command slot word
    local options=() fresh=() attach_command=
    while IFS= read -r -d '' word; do options+=("$word"); done < <(agent_options --null)
    [ "${#options[@]}" -gt 0 ] && fresh=(-- "${options[@]}")
    launcher="${NGSWAP_SESSION_HELPER:-${XDG_CONFIG_HOME:-$HOME/.config}/ngterm/ngswap-profile/ngswap-session.py}"
    slot="$NGTERM_SESSION_ID:${NGTERM_PANE_ID:-${NGTERM_PANE:-left}}"
    resume_command=$(python3 "$launcher" prepare --provider claude --slot "$slot:$name" -- --resume "$id" \
      "${options[@]+"${options[@]}"}") || return 0
    fresh_command=$(python3 "$launcher" prepare --provider claude --slot "$slot:fresh" \
      "${fresh[@]+"${fresh[@]}"}") || return 0
    if [ -n "$job" ] && [ "${#options[@]}" -gt 0 ]; then
      attach_command=$(python3 "$launcher" prepare --provider claude --slot "$slot:attach" -- attach "$job")
    fi
    restore "$resume_command ||${attach_command:+ $attach_command ||} $fresh_command" "$@"
  else
    local options
    options=$(agent_options)
    if [ -n "$options" ]; then
      restore "claude --resume $id $options ||${job:+ claude attach $job ||} claude $options" "$@" && return 0
    fi
    restore "claude --resume $id || claude" "$@"
  fi
}

claude_hook() {
  [ "${CLAUDE_CODE_ENTRYPOINT:-}" = cli ] || return 0
  [ -n "$(string_field agent_id)" ] && return 0
  local id reason file source now new mode model
  case "$event" in
    start)
      agent_hook SessionStart
      id=$(session_id) || return 0
      file=$(state_file "$id")
      source=$(string_field source)
      case "$source" in
        compact) read_state "$file" ;;
        startup) ;;
        resume)
          # the conversation can be in plan mode now
          read_state "$(handover_file)" && [ "$mode" != plan ] && mode=default
          ;;
        *) read_state "$(handover_file)" ;;
      esac
      rm -f -- "$(handover_file)"
      now=$(string_field permission_mode) && mode=$now
      case "$source" in clear | compact) now=$(string_field model) && model=$now ;; esac
      new=
      [ "$source" = startup ] && new=new
      write_state "$file"
      if [ -n "$new" ]; then
        pin_claude "$id" new --if-pin "$id"
      else
        pin_claude "$id" resume
      fi
      ;;
    prompt)
      id=$(session_id) || return 0
      file=$(state_file "$id")
      read_state "$file" || return 0
      now=$(string_field permission_mode) || now=$mode
      [ -n "$new" ] || [ "$now" != "$mode" ] || return 0
      new= mode=$now
      write_state "$file"
      pin_claude "$id" resume
      ;;
    end)
      agent_hook SessionEnd
      file=$(state_file "$(session_id)")
      reason=$(string_field reason)
      rm -f -- "$(handover_file)"
      case "$reason" in clear | resume) read_state "$file" && write_state "$(handover_file)" ;; esac
      rm -f -- "$file"
      case "$reason" in prompt_input_exit | logout) agent_ended ;; esac
      ;;
  esac
}

# Whether single quotes hold `$1` in each shell that can read the pin. PowerShell ends a string also at U+2018 to
# U+201B, named by their bytes: bash 3.2 has no `\u`.
quotable() {
  case "$1" in
    *\'* | *$'\xe2\x80\x98'* | *$'\xe2\x80\x99'* | *$'\xe2\x80\x9a'* | *$'\xe2\x80\x9b'*) return 1 ;;
  esac
}

# Pins the pane to the Pi session of the payload. With `$1` it leaves the pin of another session.
pin_pi() {
  local file name flags
  if file=$(string_field transcript_path) && [ -n "$file" ] && quotable "$file"; then
    name="'$file'"
  else
    name=$(session_id) || return 0
  fi
  if flags=$(string_field flags); then
    flags=${flags:+ $flags}
    restore "pi --session $name$flags || pi$flags" ${1:+--if-pin "$name"} && return 0
  fi
  restore --clear ${1:+--if-pin "$name"}
}

pi_hook() {
  local owner new
  owner=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)/agent-owner.sh
  if [ -r "$owner" ]; then
    . "$owner"
    spawned_by_agent && return 0
  fi
  new=
  [ "$(string_field source)" = startup ] && new=new
  case "$event" in
    start)
      agent_hook SessionStart
      pin_pi "$new"
      ;;
    prompt)
      agent_hook UserPromptSubmit
      [ -n "$new" ] && pin_pi
      ;;
    end)
      agent_hook SessionEnd
      [ "$(string_field reason)" = quit ] && agent_ended
      ;;
  esac
}

case "$agent" in
  claude) claude_hook ;;
  pi) pi_hook ;;
esac
exit 0
