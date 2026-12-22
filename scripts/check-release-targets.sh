#!/usr/bin/env bash
set -eu
cd "$(dirname "$0")/.."

status=0
matches=$(git grep --untracked -nIiE \
    'darwin[_/]amd64|x86_64-apple-darwin|macos-[^[:space:]]*-intel|(^|[^[:alnum:]])lipo([^[:alnum:]]|$)|(^|[^[:alnum:]])universal2?([^[:alnum:]-]|$)|universal[-_](binary|build|arch|dmg)' -- \
    .github scripts Makefile macos \
    ':(glob)rustlibs/**/Makefile' ':(glob)rustlibs/**/rust-toolchain*' \
    ':(glob)rustlibs/**/build.rs' ':(glob)rustlibs/**/.cargo/**' rustlibs/tools \
    rustlibs/codemode/qualification/src/precompile.rs \
    ':(glob)rustlibs/**/Cargo.toml' ':(glob)rustlibs/**/*.lock' ':(glob)rustlibs/**/*.json' \
    ':(glob)rustlibs/**/*.sh' ':(glob)rustlibs/**/*.py' ':(glob)rustlibs/**/*.yml' \
    ':(glob)rustlibs/**/*.yaml' ':(exclude)scripts/check-release-targets.sh') || status=$?
case $status in
    0) ;;
    1) exit 0 ;;
    *) exit "$status" ;;
esac

# The DMG builder inspects Mach-O slices and extracts ARM64 from upstream Sparkle binaries.
status=0
dmg_line='^scripts/build-macos-dmg\.sh:[0-9]+:[[:space:]]+'
violations=$(printf '%s\n' "$matches" | grep -vE \
    -e "$dmg_line"'if \[\[ \$\(xcrun lipo -archs "\$binary"\) != arm64 \]\]; then$' \
    -e "$dmg_line"'xcrun lipo "\$binary" -thin arm64 -output "\$binary\.arm64"$' \
    -e "$dmg_line"'\[\[ \$\(xcrun lipo -archs "\$binary"\) == arm64 \]\] \|\| fail "Expected an ARM64 Mach-O: \$binary"$') || status=$?
case $status in
    0)
        printf '%s\n' "$violations"
        echo 'Release configuration must target Apple Silicon only on macOS.' >&2
        exit 1
        ;;
    1) exit 0 ;;
    *) exit "$status" ;;
esac
