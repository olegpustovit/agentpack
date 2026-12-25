#!/bin/sh
# Hotfix lane: put a fix on this machine first, then gate, tag and roll it out without waiting
# on anything that does not need to happen in sequence. See AGENTS.md, "Hotfix lane".
#   scripts/hotfix.sh local [TEST...]   run the named ap-host tests, build this host's ap with the
#                                       hotfix profile, swap ~/.local/bin/ap and restart the gateway
#   scripts/hotfix.sh prime             build every target once, so later hotfixes rebuild incrementally
#   scripts/hotfix.sh rollout [HOST:TARGET...]
#                                       on a clean HEAD: build while the TEST="..." names run; once they
#                                       pass, swap each machine as its build lands (with SHIP_APP=1 the
#                                       app lane too), then start the gate below as a detached job
#   scripts/hotfix.sh gate TAG          tag and push HEAD once ci-full passes
# local and rollout sign the macOS ap, so run them through scripts/with-apple.sh, in the foreground.
# Every swap keeps the previous binary (ap.prev) and rolls back unless the gateway is healthy
# within 90 s. Run it in the foreground: it waits for its own jobs and prints one line per step.
set -eu
cd "$(dirname "$0")/.."
started=$(date +%s)
log() { printf '[hotfix %4ss] %s\n' "$(($(date +%s) - started))" "$*"; }
die() {
    log "FAILED: $*"
    exit 1
}
hosts=${HOTFIX_HOSTS:-olegs-macbook-air:aarch64-apple-darwin cube-fedora:x86_64-unknown-linux-gnu.2.17}
targets=${HOTFIX_TARGET_ROOT:-$HOME/.cache/agentpack/hotfix-target}
run=$(mktemp -d "${TMPDIR:-/tmp}/ap-hotfix.XXXXXX")
ssh_options="-o BatchMode=yes -o ConnectTimeout=8 -o ServerAliveInterval=15 -o ServerAliveCountMax=4"
native=$(rustc -vV | sed -n 's/^host: //p')
[ "$native" = aarch64-apple-darwin ] || die "the hotfix lane swaps a macOS gateway; this host is $native"
# macOS ties its folder permissions to the signature: an ad-hoc one makes every update ask again.
case ${1:-} in
local | rollout) [ -n "${MACOS_SIGNING_IDENTITY:-}" ] || die "run it through scripts/with-apple.sh, which signs ap" ;;
esac

# build TARGET VERSION: one target directory per target, so the builds run side by side.
build() {
    target=$1
    name=${target%.2.17}
    exe=
    case $name in *windows*) exe=.exe ;; esac
    command=zigbuild
    [ "$name" = "$native" ] && command=build
    begun=$(date +%s)
    if (cd rustlibs && AGENTPACK_VERSION=$2 cargo "$command" --locked --profile hotfix -p ap-host \
        --target "$target" --target-dir "$targets/$name") >"$run/build-$name.log" 2>&1; then
        cp "$targets/$name/$name/hotfix/ap-host$exe" "$run/ap-$name$exe"
        # The release's identifier, so an answer given to either build holds for both.
        case $name:${MACOS_SIGNING_IDENTITY:-} in
        *darwin:?*)
            codesign --force --identifier ap --timestamp=none --keychain "$MACOS_SIGNING_KEYCHAIN" \
                --sign "$MACOS_SIGNING_IDENTITY" "$run/ap-$name" >>"$run/build-$name.log" 2>&1 ||
                { touch "$run/failed-$name"; return 1; }
            ;;
        esac
        echo $(($(date +%s) - begun)) >"$run/built-$name"
    else
        touch "$run/failed-$name"
        return 1
    fi
}

# swap HOST TARGET VERSION: copy the build over and run the platform's swap script.
swap() {
    host=$1
    name=${2%.2.17}
    if [ "$host" = local ]; then
        cp "$run/ap-$name" "$HOME/.local/bin/ap.new"
        bash scripts/hotfix/swap-macos.sh "$3"
        return
    fi
    # shellcheck disable=SC2086 # ssh_options is a list of options
    case $name in
    *apple-darwin)
        scp -q $ssh_options "$run/ap-$name" "$host:.local/bin/ap.new" &&
            ssh $ssh_options "$host" "bash -s -- $3" <scripts/hotfix/swap-macos.sh
        ;;
    *linux*)
        scp -q $ssh_options "$run/ap-$name" "$host:/tmp/ap-new" &&
            ssh $ssh_options "$host" "bash -s -- $3" <scripts/hotfix/swap-linux.sh
        ;;
    *windows*)
        encoded=$(sed "s/__VERSION__/$3/g" scripts/hotfix/swap-windows.ps1 | iconv -f UTF-8 -t UTF-16LE | base64 | tr -d '\r\n')
        scp -q $ssh_options "$run/ap-$name.exe" "$host:AppData/Local/Temp/ap-new.exe" || return 1
        status=0
        ssh $ssh_options "$host" "powershell -NoProfile -NonInteractive -EncodedCommand $encoded" \
            >"$run/windows-$host.out" 2>&1 || status=$?
        grep -v -e CLIXML -e '^<Objs' "$run/windows-$host.out" | grep . || true
        return $status
        ;;
    esac
}

# Wait for TARGET's build, then swap HOST; records the result for the summary.
swap_when_built() {
    name=${2%.2.17}
    while [ ! -f "$run/built-$name" ]; do
        [ ! -f "$run/failed-$name" ] || { echo "build failed" >"$run/result-$1"; return 1; }
        sleep 1
    done
    if swap "$1" "$2" "$3" >"$run/swap-$1.log" 2>&1; then
        log "LIVE on $1: $(tail -1 "$run/swap-$1.log")"
        echo ok >"$run/result-$1"
    else
        log "swap on $1 failed: $(tail -1 "$run/swap-$1.log")"
        echo failed >"$run/result-$1"
        return 1
    fi
}

# The ap-host tests a fix touches, before any machine gets it.
run_tests() {
    [ $# -gt 0 ] || return 0
    log "testing $*"
    (cd rustlibs && cargo t -p ap-host "$@") >"$run/test.log" 2>&1 || return 1
    log "tests passed"
}

# start_builds VERSION TARGET...: in the background, so they run beside the tests.
start_builds() {
    wanted_version=$1
    shift
    builds=
    for target in "$@"; do
        (build "$target" "$wanted_version" && log "built ${target%.2.17} in $(cat "$run/built-${target%.2.17}")s" ||
            log "build ${target%.2.17} failed: $run/build-${target%.2.17}.log") &
        builds="$builds $!"
    done
}

# A killed shell leaves cargo and rustc running, so take the children first.
kill_tree() {
    for child in $(pgrep -P "$1"); do kill_tree "$child"; done
    kill "$1" 2>/dev/null || true
}

tests_failed() {
    for job in $builds; do kill_tree "$job"; done
    die "tests failed, builds stopped, nothing swapped: $run/test.log"
}

local_lane() {
    version=$(sh scripts/build-version.sh)
    log "building $native $version"
    start_builds "$version" "$native"
    run_tests "$@" || tests_failed
    wait
    [ -f "$run/built-$native" ] || die "build failed: $run/build-$native.log"
    swap_when_built local "$native" "$version" || die "the local gateway did not come up; ap.prev is back"
    log "done: this machine runs $version"
}

rollout_lane() {
    git diff-index --quiet HEAD -- || die "commit the fix first"
    if [ $# -gt 0 ]; then
        hosts=$*
    elif released=$(git describe --tags --exact-match --match 'v[0-9]*' HEAD 2>/dev/null); then
        die "HEAD is $released already, so there is no fix to ship: pull it first (make ship-fix FROM=host:path), or name the HOST:TARGETs to repeat"
    fi
    tag=$(sh scripts/ship.sh next patch)
    version=${tag#v}
    wanted=$native
    for entry in $hosts; do
        case " $wanted " in *" ${entry#*:} "*) ;; *) wanted="$wanted ${entry#*:}" ;; esac
    done
    log "rolling out $tag ($(git rev-parse --short HEAD)); building $wanted"
    # shellcheck disable=SC2086 # both are lists
    start_builds "$version" $wanted
    # shellcheck disable=SC2086 # TEST is a list of names
    run_tests ${TEST:-} || tests_failed
    # The app lane (make ship-fix) swaps machines too, so it also waits for the tests.
    if [ -n "${SHIP_APP:-}" ]; then
        (if make --no-print-directory app-hotfix VERSION="$version" >"$run/app.log" 2>&1; then
            log "app: $(grep LIVE "$run/app.log" | sed 's/.*LIVE/LIVE/' | tr '\n' ' ')"
            echo ok >"$run/result-app"
        else
            log "app lane failed: $run/app.log"
            echo failed >"$run/result-app"
        fi) &
    fi
    swap_when_built local "$native" "$version" &
    for entry in $hosts; do
        swap_when_built "${entry%%:*}" "${entry#*:}" "$version" &
    done
    wait
    log "every reachable machine is updated; ci-full decides the tag (scripts/detach.sh wait hotfix-gate)"
    bash scripts/detach.sh start hotfix-gate sh scripts/hotfix.sh gate "$tag"
    failed=
    for result in "$run"/result-*; do
        [ "$(cat "$result")" = ok ] || failed="$failed ${result##*/result-}"
    done
    [ -z "$failed" ] || die "not rolled out to:$failed (logs in $run)"
    log "done: $tag on this machine and $(echo "$hosts" | wc -w | tr -d ' ') hosts"
}

# The rest of a rollout, detached: it needs no signing key and outlasts an agent shell.
gate_lane() {
    tag=$1
    make gate >"$run/gate.log" 2>&1 ||
        die "ci-full failed, so $tag is not tagged or pushed: fix it and roll out again ($run/gate.log)"
    log "ci-full passed ($(grep -E '^gate:|host cargo t:' "$run/gate.log" | tr '\n' ' '))"
    sh scripts/ship.sh push "$tag" >"$run/ship.log" 2>&1 || die "push failed: $run/ship.log"
    log "pushed $tag"
}

prime() {
    version=$(sh scripts/build-version.sh)
    wanted=$native
    for entry in $hosts; do
        case " $wanted " in *" ${entry#*:} "*) ;; *) wanted="$wanted ${entry#*:}" ;; esac
    done
    # shellcheck disable=SC2086 # a list
    start_builds "$version" $wanted
    wait
    for target in $wanted; do [ -f "$run/built-${target%.2.17}" ] || die "not every target built"; done
    log "primed: $wanted"
}

case ${1:-} in
prime) prime ;;
local) shift; local_lane "$@" ;;
rollout) shift; rollout_lane "$@" ;;
gate) shift; gate_lane "$@" ;;
*)
    echo "usage: scripts/hotfix.sh prime | local [TEST...] | rollout [HOST:TARGET...] | gate TAG" >&2
    exit 2
    ;;
esac
