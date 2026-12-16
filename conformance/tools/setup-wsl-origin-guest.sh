#!/usr/bin/env bash
# The part of setup-wsl-origin.ps1 that runs in the distribution, as root from the checkout: the packages, the account
# `origin` that serves the guest origin, and in its home the harness (suite/) and the staged build.
#
#   conformance/tools/setup-wsl-origin-guest.sh STAGE_TAR
set -euo pipefail

archive="$1"
home=/home/origin
scripts/apt-install.sh openssh-server python3-pytest python3-yaml
useradd --create-home --home-dir "$home" --shell /bin/bash origin
as_origin=(runuser -u origin --)
"${as_origin[@]}" mkdir "$home/suite"
"${as_origin[@]}" cp -r conformance/agterm_conformance conformance/tools conformance/catalog.yaml "$home/suite/"
"${as_origin[@]}" conformance/tools/stage-archive.sh unpack "$archive" "$home/$(basename "$archive" .tar)"
cd "$home"
"${as_origin[@]}" env "PYTHONPATH=$home/suite" python3 -m agterm_conformance.guest_origin --help >/dev/null
