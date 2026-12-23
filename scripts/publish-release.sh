#!/usr/bin/env bash
# Build, sign, notarize and publish the product release HEAD is tagged with. GitHub only hosts the files.
#   scripts/with-apple.sh make publish-release    on the release Mac, after make hotfix-rollout tagged and pushed HEAD
#   scripts/publish-release.sh --rehearse         the same unsigned, for any clean HEAD; publishes nothing
# This Mac builds the macOS gateway and disk image. RELEASE_AMD64_HOST builds the Linux and Windows gateways side by side.
# The Linux app builds and runs in Ubuntu 24.04 containers: arm64 here, amd64 on that host. The first run installs both
# containers; later ones build incrementally.
set -euo pipefail
cd "$(dirname "$0")/.."
started=$SECONDS
log() { printf '[release %4ss] %s\n' "$((SECONDS - started))" "$*"; }
die() { log "FAILED: $*" >&2; exit 1; }
amd64_host=${RELEASE_AMD64_HOST:-cube-fedora}
source_dir=.cache/agentpack/release-src
repository=olegpustovit/agentpack
rehearse=false
[[ ${1:-} != --rehearse ]] || rehearse=true

[[ $(uname -sm) == 'Darwin arm64' ]] || die 'releases are built on an Apple Silicon Mac'
[[ -z $(git status --porcelain --untracked-files=no) ]] || die 'commit the change first'
if $rehearse; then
    tag=v0.0.0-dev.$(git rev-parse HEAD)
else
    tag=$(git describe --tags --exact-match --match 'v[0-9]*' --exclude '*-*' HEAD) || die 'run make hotfix-rollout first: it tags HEAD'
    [[ -n ${MACOS_SIGNING_KEYCHAIN:-} ]] || die 'run it through scripts/with-apple.sh'
    : "${MACOS_SPARKLE_PRIVATE_KEY:?The Apple secret holds no Sparkle key}"
    sh scripts/gate.sh check || die 'HEAD has not passed make gate'
    git ls-remote --exit-code --tags origin "refs/tags/$tag" >/dev/null || die "$tag is not pushed"
    ! gh release view "$tag" --repo "$repository" >/dev/null 2>&1 || die "$tag is already published"
fi
version=${tag#v}
dist=$PWD/dist/$version
macos=$dist/macos
rm -rf "$dist"
mkdir -p "$macos"
work=$(mktemp -d "${TMPDIR:-/tmp}/ap-release.XXXXXX")

tags=$(cat scripts/release-library-tags.txt)
libraries=$HOME/.cache/agentpack/release-libraries/$(shasum -a 256 scripts/release-library-tags.txt | cut -c1-16)
if [[ ! -d $libraries ]]; then
    mkdir -p "${libraries%/*}"
    RUST_LIBRARY_TAGS=$tags python3 scripts/rust-release.py fetch-libraries "$work/libraries"
    mv "$work/libraries" "$libraries"
fi
mkdir "$work/source"
git ls-files --recurse-submodules -z | rsync -a --files-from=- --from0 . "$work/source/"

# on HOST COMMAND: run it in the release source there ("local" is this Mac).
on() {
    local command="mkdir -p ~/$source_dir && cd ~/$source_dir && $2"
    if [[ $1 == local ]]; then bash -c "$command"; else ssh -o BatchMode=yes "$1" "$command"; fi
}
at() { if [[ $1 == local ]]; then echo "$HOME/$source_dir"; else echo "$1:$source_dir"; fi; }
container='AP_LINUX_NAME=ap-release bash scripts/linux-app-container.sh exec'

send_source() {
    on "$1" true
    # By content, so an unchanged file keeps its time and Cargo rebuilds only what changed.
    rsync -rlpc --delete --exclude=/rustlibs/target-linux --exclude=/qualify "$work/source/" "$(at "$1")/"
}
linux_app() {
    local arch=$1 host=$2
    on "$host" "$container 'make APP_PROFILE=app VERSION=$version app-build && install -m 755 rustlibs/target-linux/app/libpxui.so.2 /usr/local/lib/libpxui.so.2 && ldconfig && bash scripts/linux-app-verify.sh && bash scripts/check-app-deps.sh && strip rustlibs/target-linux/app/agentpack-app'"
    rsync -L "$(at "$host")/rustlibs/target-linux/app/agentpack-app" "$dist/agentpack-app-linux-$arch"
    rsync -L "$(at "$host")/rustlibs/target-linux/app/libpxui.so.2" "$dist/libpxui.so.2-linux-$arch"
}
# cross_host TARGET TRIPLE: one Linux or Windows gateway, in its own target directory so the three build side by side.
cross_host() {
    local triple=${2%.2.17} exe=
    [[ $1 != windows* ]] || exe=.exe
    on "$amd64_host" "$container 'cd rustlibs && AGENTPACK_VERSION=$version cargo zigbuild --locked --release -p ap-host --target $2 --target-dir target-linux/host-$1'"
    rsync "$(at "$amd64_host")/rustlibs/target-linux/host-$1/$triple/release/ap-host$exe" "$work/hosts/$1"
}
macos_image() {
    if $rehearse; then set --; else set -- --sign-macos; fi
    python3 scripts/rust-release.py build --target darwin/arm64 --version "$version" --libraries "$libraries" --output "$dist" "$@"
    if $rehearse; then set -- --unsigned; else set -- --release; fi
    make dmg MACOS_DMG_MODE="$1" VERSION="$version" MACOS_ARCHIVES="$dist" MACOS_DMG_DIR="$macos" PYTHON=python3
}
qualify_linux() {
    on "$1" 'mkdir -p qualify'
    rsync -a --delete --include='/agentpack_*' --include=/checksums.txt --include='/agentpack-installer.*' --exclude='*' "$dist/" "$(at "$1")/qualify/"
    on "$1" "$container 'python3 -u scripts/qualify-rust-host.py --candidate qualify --version $version'"
}
qualify_macos() {
    if $rehearse; then set --; else set -- --signed; fi
    python3 -u scripts/qualify-rust-host.py --candidate "$dist" --version "$version" "$@"
}

# start NAME COMMAND...: run a step beside the others; finish waits for all of them and names one that failed.
names=() pids=()
start() {
    local name=$1 begun=$SECONDS
    shift
    (set -e; "$@"; log "$name done in $((SECONDS - begun))s" >&3) 3>&1 >"$work/$name.log" 2>&1 &
    names+=("$name") pids+=($!)
}
finish() {
    local index failed=
    for index in "${!pids[@]}"; do
        wait "${pids[$index]}" || { failed="$failed ${names[$index]}"; tail -20 "$work/${names[$index]}.log" >&2; }
    done
    names=() pids=()
    [[ -z $failed ]] || die "$failed (logs in $work)"
}

log "building $tag"
mkdir "$work/hosts"
send_source local
send_source "$amd64_host"
on "$amd64_host" "$container 'command -v cargo-zigbuild || { apt-get update -qq && apt-get install -y --no-install-recommends python3-pip && pip3 install --break-system-packages -q ziglang==0.17.1 cargo-zigbuild==0.25.0; }; cd rustlibs && rustup target add x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu x86_64-pc-windows-gnu'" >"$work/zig.log" 2>&1 || die "zig ($work/zig.log)"
start linux-arm64 linux_app arm64 local
start linux-amd64 linux_app amd64 "$amd64_host"
start host-linux-amd64 cross_host linux_amd64 x86_64-unknown-linux-gnu.2.17
start host-linux-arm64 cross_host linux_arm64 aarch64-unknown-linux-gnu.2.17
start host-windows-amd64 cross_host windows_amd64 x86_64-pc-windows-gnu
start macos macos_image
finish
python3 scripts/rust-release.py build --target linux/amd64 --target linux/arm64 --target windows/amd64 --hosts "$work/hosts" \
    --version "$version" --libraries "$libraries" --output "$dist"
start qualify-macos qualify_macos
start qualify-arm64 qualify_linux local
start qualify-amd64 qualify_linux "$amd64_host"
finish
python3 scripts/rust-release.py assemble --version "$version" --repository "$repository" "$dist"
(cd "$dist" && shasum -a 256 -c checksums.txt >/dev/null)
rm -rf "$work"
if $rehearse; then log "rehearsed: $dist"; exit; fi

dmg=$macos/agentpack_${version}_darwin_arm64.dmg
printf '%s\n' "$MACOS_SPARKLE_PRIVATE_KEY" | env -u MACOS_SPARKLE_PRIVATE_KEY ./scripts/build-sparkle-appcast.sh "$tag" "$dmg"
gh release create "$tag" "$dist"/agentpack_*.{tar.gz,zip} "$dist/checksums.txt" "$dist"/agentpack-installer.{sh,ps1} \
    "$dist"/agentpack-app-linux-* "$dist"/libpxui.so.2-linux-* "$dmg" "$macos/appcast.xml" --repo "$repository" \
    --verify-tag --title "$tag" --notes-file "$dist/release-notes.md" --generate-notes --latest
log "published $tag"
cask=repos/${repository%/*}/homebrew-tap/contents/Casks/agentpack.rb
gh api --method PUT "$cask" --silent -f message="Update agentpack to $version" \
    -f sha="$(gh api "$cask" --jq .sha)" -f content="$(base64 <"$dist/agentpack.rb" | tr -d '\n')"
# The pushed tag also started the GitHub workflow, the fallback when this Mac cannot build.
for run in $(gh run list --repo "$repository" --workflow release.yml --branch "$tag" --json databaseId,status --jq '.[] | select(.status != "completed") | .databaseId'); do
    gh run cancel "$run" --repo "$repository" || true
done
log "done: $tag"
