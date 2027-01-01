#!/usr/bin/env bash
# dev32.sh REPO BASH WORK: runs run-gpui-dev.sh of REPO under BASH, with a stand-in cargo, stage.sh and uname (Darwin)
set -euo pipefail
repo="$1" shell="$2" work="$3"
mkdir -p "$work/r/scripts/lib" "$work/r/build" "$work/bin"
cp "$repo/scripts/run-gpui-dev.sh" "$work/r/scripts/"; cp "$repo"/scripts/lib/*.sh "$work/r/scripts/lib/"; cp "$repo/build/pins.env" "$work/r/build/"
ln -sf "$shell" "$work/bin/bash"
printf '#!/bin/sh\necho Darwin\n' >"$work/bin/uname"
printf '#!/bin/sh\necho "cargo $*" >>"%s/calls"\n' "$work" >"$work/bin/cargo"
cat >"$work/r/scripts/stage.sh" <<EOF
#!/bin/sh
mkdir -p "\$1/bin"
printf '#!/bin/sh\necho "app args: \$# \$*"\n' >"\$1/bin/ngterm"; cp "\$1/bin/ngterm" "\$1/bin/ngtermctl"
chmod +x "\$1/bin/ngterm" "\$1/bin/ngtermctl"
EOF
chmod +x "$work/bin/uname" "$work/bin/cargo" "$work/r/scripts/stage.sh"
"$shell" --version | head -1
run() {
  : >"$work/calls"; echo "== run-gpui-dev.sh $*"
  env -i HOME="$HOME" PATH="$work/bin:/usr/bin:/bin" "$work/bin/bash" "$work/r/scripts/run-gpui-dev.sh" --state "$work/s" "$@" 2>&1 | grep -E 'app args|unbound|rror' || true
  cat "$work/calls"
}
run
run --release -- one 'two words'
