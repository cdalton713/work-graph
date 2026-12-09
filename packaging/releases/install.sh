#!/bin/sh
# Install wg from a release: download the archive and signed manifest for
# this OS and CPU, then run the release's own `wg install`, which checks the
# signature and installs wg, the skill and the Orca plugin under
# ~/.local/share/work-graph. Needs only sh, curl and tar.
#
# The release workflow fills in the repository and tag. To run this file
# from a checkout, set WG_REPOSITORY=owner/name (and WG_TAG, else the latest
# release). Arguments go to `wg install`, for example --key HEX.
set -eu
repo=${WG_REPOSITORY:-__WG_REPOSITORY__}
tag=${WG_TAG:-__WG_TAG__}
site=${WG_RELEASE_SITE:-https://github.com}
case $repo in
  __*) echo "install.sh: set WG_REPOSITORY to the owner/name of the release repository" >&2; exit 2 ;;
esac
case $tag in
  __*)
    tag=$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$site/$repo/releases/latest")
    tag=${tag##*/}
    ;;
esac
case "$(uname -s) $(uname -m)" in
  "Darwin arm64") target=aarch64-apple-darwin ;;
  "Darwin x86_64") target=x86_64-apple-darwin ;;
  "Linux aarch64" | "Linux arm64") target=aarch64-unknown-linux-gnu ;;
  "Linux x86_64") target=x86_64-unknown-linux-gnu ;;
  *) echo "install.sh: no wg release for $(uname -s) $(uname -m)" >&2; exit 1 ;;
esac
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
# sh runs the EXIT trap on exit, but not when a signal ends it.
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
asset=$tag-$target
for ext in tar.gz json sig; do
  curl -fsSL -o "$dir/$asset.$ext" "$site/$repo/releases/download/$tag/$asset.$ext"
done
tar -xzf "$dir/$asset.tar.gz" -C "$dir"
"$dir/wg" install "$@"
