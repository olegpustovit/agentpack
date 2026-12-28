#!/usr/bin/env bash
# Build and assemble CLI archives from independently published library pins.
# Publish on the release Mac through scripts/with-apple.sh. Rehearsal builds unsigned archives.
set -euo pipefail
cd "$(dirname "$0")/.."
rehearse=false
case $#:$* in
    0:) ;;
    1:--rehearse) rehearse=true ;;
    *) echo "Usage: $0 [--rehearse]" >&2; exit 2 ;;
esac
python=${PYTHON:-python3}
repository=${RELEASE_REPOSITORY:-olegpustovit/agentpack}
if $rehearse; then
    version=${VERSION:-$(sh scripts/build-version.sh)}
else
    git diff --quiet HEAD -- || { echo 'Commit the release tree first.' >&2; exit 1; }
    tag=$(git describe --tags --exact-match --match 'v[0-9]*' HEAD)
    version=${tag#v}
    : "${MACOS_SIGNING_KEYCHAIN:?Run through scripts/with-apple.sh}"
    sh scripts/gate.sh check
fi
dist=${RUST_RELEASE_OUTPUT:-dist/$version}
shopt -s nullglob
archives=("$dist/agentpack_$version"_*.tar.gz "$dist/agentpack_$version"_*.zip)
if (( ${#archives[@]} == 0 )); then
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    libraries=${RUST_RELEASE_LIBRARIES:-$work/libraries}
    if [[ ! -d $libraries ]]; then
        "$python" -B scripts/rust-release.py fetch-libraries "$libraries" --repository "$repository"
    fi
    build=()
    if ! $rehearse; then build+=(--sign-macos); fi
    "$python" -B scripts/rust-release.py build --version "$version" --libraries "$libraries" \
        --output "$dist" "${build[@]}"
fi
"$python" -B scripts/rust-release.py assemble --version "$version" --repository "$repository" "$dist"
if $rehearse; then
    echo "Verified four release archives in $dist"
    exit 0
fi
"$python" -B scripts/qualify-rust-host.py --candidate "$dist" --version "$version" --signed --notarize
assets=("$dist/agentpack_$version"_{darwin_arm64,linux_amd64,linux_arm64}.tar.gz
        "$dist/agentpack_$version"_windows_amd64.zip "$dist/checksums.txt"
        "$dist/agentpack-installer.sh" "$dist/agentpack-installer.ps1")
options=(--prerelease --latest=false)
if [[ $version =~ ^[0-9]+[.][0-9]+[.][0-9]+$ ]]; then options=(--latest); fi
gh release create "$tag" "${assets[@]}" --repo "$repository" --verify-tag --title "$tag" \
    --notes-file "$dist/release-notes.md" --generate-notes "${options[@]}"
if [[ $version =~ ^[0-9]+[.][0-9]+[.][0-9]+$ ]]; then
    cask=repos/${repository%/*}/homebrew-tap/contents/Casks/agentpack.rb
    gh api --method PUT "$cask" --silent -f message="Update agentpack to $version" \
        -f sha="$(gh api "$cask" --jq .sha)" -f content="$(base64 <"$dist/agentpack.rb" | tr -d '\n')"
fi
for run in $(gh run list --repo "$repository" --workflow release.yml --branch "$tag" --json databaseId,status --jq '.[] | select(.status != "completed") | .databaseId'); do
    gh run cancel "$run" --repo "$repository" || true
done
