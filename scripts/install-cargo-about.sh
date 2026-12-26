#!/usr/bin/env bash
# Install the pinned cargo-about on a Linux x86_64 CI runner, checksum-verified.
#
# The one place the version is stated: security.yml checks the license notices
# with it and notices.yml regenerates them, and two versions could format the
# file differently. The checksum is the one GitHub reports for the release
# asset, checked by hand; bump both together, and run `make notices` with the
# new version in the same PR.
#
# Usage: install-cargo-about.sh

set -euo pipefail

version="0.9.3"
sha256="3ad1e94ea1e63d69d1961f4fb15ccbbe9575d906111f96d2cb4dce6df48f71b4"

cd "${RUNNER_TEMP:?this script is for CI runners; locally use brew or cargo install}"
stem="cargo-about-${version}-x86_64-unknown-linux-musl"
curl -sfLO "https://github.com/EmbarkStudios/cargo-about/releases/download/${version}/${stem}.tar.gz"
echo "${sha256}  ${stem}.tar.gz" | sha256sum -c
tar -xzf "${stem}.tar.gz" "${stem}/cargo-about"
install -m 755 "${stem}/cargo-about" /usr/local/bin/cargo-about
