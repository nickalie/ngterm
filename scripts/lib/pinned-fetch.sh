# shellcheck shell=bash
# Downloads of files that a sha256 in build/pins.env pins. Source it after lib/native.sh. Like that file, it runs under
# bash 3.2.

# pinned_download URL FILE SHA256: download URL to FILE with four attempts, or die. FILE must be in a scratch directory
# that the caller removes on exit, because a failed or stopped download leaves it there.
# An attempt that gives other content fails too: a host in an outage can answer 200 with an error page.
pinned_download() {
  local url="$1" file="$2" sha="$3" attempt attempts=4 problem
  for ((attempt = 1; attempt <= attempts; attempt++)); do
    if ! curl -fsSL -A ngterm-dev --connect-timeout 30 --max-time 600 -o "$file" "$url"; then
      problem="cannot download $url"
    elif ! sha256_matches "$sha" "$file"; then
      problem="sha256 mismatch: $url"
    else
      return 0
    fi
    echo "$problem (attempt $attempt of $attempts)" >&2
    ((attempt == attempts)) || sleep $((attempt * 10))
  done
  die "$problem"
}

# pinned_file DIR SCRATCH URL SHA256 [COPY]: print the path of a file with the pinned content: the one in DIR, else
# COPY, else a download, which goes through SCRATCH (on the filesystem of DIR) and moves into DIR complete.
pinned_file() {
  local dir="$1" scratch="$2" url="$3" sha="$4" copy="${5:-}" name
  name="${sha:0:16}-${url##*/}"
  if [[ -f "$dir/$name" ]] && sha256_matches "$sha" "$dir/$name"; then
    echo "$dir/$name"
  elif [[ -n "$copy" && -r "$copy" ]] && sha256_matches "$sha" "$copy"; then
    echo "$copy"
  else
    pinned_download "$url" "$scratch/$name" "$sha"
    { mkdir -p "$dir" && mv "$scratch/$name" "$dir/$name"; } || die "cannot write $dir/$name"
    echo "$dir/$name"
  fi
}
