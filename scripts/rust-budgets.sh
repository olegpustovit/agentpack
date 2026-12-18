#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/../rustlibs"
export LC_ALL=C
clean_limit=10
# Regex compilation is included in the Secrets dependency exception ceiling.
secrets_clean_limit=10
warm_limit=1
packages=(ap_pm ap_db ap_secrets ap_codemode)
for dir in harness_*/; do
    packages+=("ap_${dir%/}")
done

case "$#:${1:-}" in
    1:ap_secrets) packages=(ap_secrets); checked=(ap_secrets) ;;
    0:|1:--deps-only) checked=("${packages[@]}" ap-host) ;;
    *) echo 'Usage: scripts/rust-budgets.sh [--deps-only | ap_secrets]' >&2; exit 2 ;;
esac

for package in "${checked[@]}"; do
    tree=$(cargo tree --locked --offline -p "$package" --target all --all-features --prefix none --format '{p}')
    while read -r dependency _ source; do
        [[ "$dependency" == "$package" ]] && continue
        case "$dependency" in
            ap_pm|ap_db|ap_secrets|ap_codemode|ap_harness_*|ap-host)
                echo "$package must not depend on $dependency" >&2
                exit 1 ;;
        esac
        # tiny_http is the host's checked-in third-party fork.
        if [[ "$package" == ap-host && "$source" == \(/* && "$dependency" != ap_abi \
            && "$source" != "($PWD/host/vendor/tiny_http)"* ]]; then
            echo "ap-host has an unexpected path dependency: $dependency $source" >&2
            exit 1
        fi
    done < <(printf '%s\n' "$tree")
done

if [[ ${1:-} == --deps-only ]]; then
    exit 0
fi

scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

measure() {
    perl -MTime::HiRes=time -e '$start=time; system @ARGV; exit 1 if $?; printf "%.6f\n", time-$start' "$@"
}
median() {
    printf '%s\n' "$@" | sort -n | sed -n '2p'
}

printf '%-25s %9s %9s\n' 'Crate' 'Clean (s)' 'Warm (s)'
failed=0
for package in "${packages[@]}"; do
    dir=${package#ap_}
    clean=() warm=()
    for trial in 1 2 3; do
        target="$scratch/$package-$trial"
        clean+=("$(measure cargo build --locked --offline -q -p "$package" --target-dir "$target")")
        cargo check --locked --offline -q -p "$package" --target-dir "$target"
        touch "$dir/src/lib.rs"
        warm+=("$(measure cargo check --locked --offline -q -p "$package" --target-dir "$target")")
        rm -rf "$target"
    done
    clean_median=$(median "${clean[@]}")
    warm_median=$(median "${warm[@]}")
    printf '%-25s %9.3f %9.3f\n' "$package" "$clean_median" "$warm_median"
    limit=$clean_limit
    if [[ "$package" == ap_secrets ]]; then
        limit=$secrets_clean_limit
    fi
    if ! awk -v clean="$clean_median" -v warm="$warm_median" -v c="$limit" -v w="$warm_limit" \
        'BEGIN { exit !(clean < c && warm < w) }'; then
        echo "$package exceeded its build budget (clean < ${limit}s, warm < ${warm_limit}s)" >&2
        failed=1
    fi
done
exit "$failed"
