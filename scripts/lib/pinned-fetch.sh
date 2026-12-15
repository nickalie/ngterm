# shellcheck shell=bash
# Downloads of files that a sha256 in build/pins.env pins. Source it after lib/native.sh. Like that file, it runs under
# bash 3.2.

# pinned_download URL FILE SHA256: download URL to FILE, with four attempts. FILE appears only with the pinned content.
# Each call has its own temporary file, because checkouts that share the vendor root can download the same file.
# An attempt that gives other content fails too: a host in an outage can answer 200 with an error page.
# The subshell removes the temporary file on every exit, also on a signal. Without errexit, the caller must examine the
# status.
pinned_download() (
  local url="$1" file="$2" sha="$3" attempt attempts=4 problem part
  part="$(mktemp "$file.XXXXXX")" || die "cannot write beside $file"
  trap 'rm -f "$part"' EXIT
  for ((attempt = 1; attempt <= attempts; attempt++)); do
    if ! curl -fsSL -A ngterm-dev --connect-timeout 30 --max-time 600 -o "$part" "$url"; then
      problem="cannot download $url"
    elif ! sha256_matches "$sha" "$part"; then
      problem="sha256 mismatch: $url"
    else
      mv "$part" "$file" || die "cannot write $file"
      exit 0
    fi
    echo "$problem (attempt $attempt of $attempts)" >&2
    ((attempt == attempts)) || sleep $((attempt * 10))
  done
  die "$problem"
)

# pinned_file DIR URL SHA256 [COPY]: print the path of a file with the pinned content: the one in DIR, else COPY, else a
# download into DIR.
pinned_file() {
  local dir="$1" url="$2" sha="$3" copy="${4:-}" file
  file="$dir/${sha:0:16}-${url##*/}"
  if [[ -f "$file" ]] && sha256_matches "$sha" "$file"; then
    echo "$file"
  elif [[ -n "$copy" && -r "$copy" ]] && sha256_matches "$sha" "$copy"; then
    echo "$copy"
  else
    mkdir -p "$dir" || die "cannot create $dir"
    pinned_download "$url" "$file" "$sha" && echo "$file"
  fi
}
