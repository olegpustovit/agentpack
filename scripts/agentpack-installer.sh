#!/bin/sh
set -eu

APP_NAME=agentpack
APP_VERSION=${AGENTPACK_VERSION:-@AGENTPACK_VERSION@}
REPOSITORY=${AGENTPACK_REPOSITORY:-olegpustovit/agentpack}

usage() {
    cat <<EOF
agentpack-installer.sh

Download, verify, and install agentpack ${APP_VERSION}.

Usage: agentpack-installer.sh [-q|--quiet] [-h|--help]

Environment:
  AGENTPACK_VERSION          release version (default: ${APP_VERSION})
  AGENTPACK_DOWNLOAD_URL     release asset base URL
  AGENTPACK_INSTALL_ARCHIVES local directory containing the archive and checksums
  AGENTPACK_INSTALL_DIR      binary destination (default: $HOME/.local/bin)
  AGENTPACK_GITHUB_TOKEN     token for private GitHub/GHE downloads
  AGENTPACK_RESTART_SERVICE=1 restarts an installed gateway after updating it
EOF
}

quiet=${AGENTPACK_PRINT_QUIET:-${INSTALLER_PRINT_QUIET:-0}}
for argument in "$@"; do
    case "$argument" in
        -h|--help) usage; exit 0 ;;
        -q|--quiet) quiet=1 ;;
        *) echo "agentpack installer: unknown option: $argument" >&2; exit 2 ;;
    esac
done

say() {
    if [ "$quiet" != "1" ]; then
        printf '%s\n' "$*"
    fi
}

fail() {
    printf 'agentpack installer: %s\n' "$*" >&2
    exit 1
}

for command in uname mktemp mkdir mv chmod awk cp rmdir; do
    command -v "$command" >/dev/null 2>&1 || fail "required command not found: $command"
done

case "$(uname -s)" in
    Darwin) os=darwin; archive_format=tar ;;
    Linux) os=linux; archive_format=tar ;;
    CYGWIN*|MSYS*|MINGW*) os=windows; archive_format=zip ;;
    *) fail "unsupported operating system: $(uname -s)" ;;
esac

case "$(uname -m)" in
    x86_64|amd64) arch=amd64 ;;
    arm64|aarch64) arch=arm64 ;;
    *) fail "unsupported architecture: $(uname -m)" ;;
esac
if [ "$os" = darwin ] && [ "$arch" = amd64 ]; then
    fail 'Intel Macs are not supported; agentpack requires Apple Silicon'
fi
if [ "$os" = windows ]; then
    arch=amd64
    archive="${APP_NAME}_${APP_VERSION}_${os}_${arch}.zip"
    command -v unzip >/dev/null 2>&1 || fail "required command not found: unzip"
else
    archive="${APP_NAME}_${APP_VERSION}_${os}_${arch}.tar.gz"
    command -v tar >/dev/null 2>&1 || fail "required command not found: tar"
fi

if [ -n "${AGENTPACK_DOWNLOAD_URL:-}" ]; then
    base_url=${AGENTPACK_DOWNLOAD_URL%/}
elif [ -n "${INSTALLER_DOWNLOAD_URL:-}" ]; then
    base_url=${INSTALLER_DOWNLOAD_URL%/}
elif [ -n "${AGENTPACK_INSTALLER_GHE_BASE_URL:-}" ]; then
    base_url="${AGENTPACK_INSTALLER_GHE_BASE_URL%/}/${REPOSITORY}/releases/download/v${APP_VERSION}"
elif [ -n "${AGENTPACK_INSTALLER_GITHUB_BASE_URL:-}" ]; then
    base_url="${AGENTPACK_INSTALLER_GITHUB_BASE_URL%/}/${REPOSITORY}/releases/download/v${APP_VERSION}"
else
    base_url="https://github.com/${REPOSITORY}/releases/download/v${APP_VERSION}"
fi

if [ -n "${AGENTPACK_INSTALL_DIR:-}" ]; then
    install_dir=$AGENTPACK_INSTALL_DIR
else
    [ -n "${HOME:-}" ] || fail "HOME is unset; set AGENTPACK_INSTALL_DIR"
    install_dir="$HOME/.local/bin"
fi

temporary=$(mktemp -d "${TMPDIR:-/tmp}/agentpack-install.XXXXXX")
pending_bundle=
trap 'rm -rf "$temporary"; if [ -n "$pending_bundle" ]; then rm -rf "$pending_bundle"; fi' EXIT HUP INT TERM

download() {
    source_url=$1
    destination=$2
    if command -v curl >/dev/null 2>&1; then
        curl_protocol_args="--proto =https --tlsv1.2"
        case "$source_url" in
            http://127.0.0.1:*|http://localhost:*) curl_protocol_args= ;;
        esac
        if [ -n "${AGENTPACK_GITHUB_TOKEN:-}" ]; then
            # shellcheck disable=SC2086 # two intentional curl arguments
            curl $curl_protocol_args -fsSL -H "Authorization: Bearer ${AGENTPACK_GITHUB_TOKEN}" "$source_url" -o "$destination"
        else
            # shellcheck disable=SC2086 # two intentional curl arguments
            curl $curl_protocol_args -fsSL "$source_url" -o "$destination"
        fi
    elif command -v wget >/dev/null 2>&1; then
        if [ -n "${AGENTPACK_GITHUB_TOKEN:-}" ]; then
            wget -q --header="Authorization: Bearer ${AGENTPACK_GITHUB_TOKEN}" -O "$destination" "$source_url"
        else
            wget -q -O "$destination" "$source_url"
        fi
    else
        fail "curl or wget is required"
    fi
}

if [ -n "${AGENTPACK_INSTALL_ARCHIVES:-}" ]; then
    cp "$AGENTPACK_INSTALL_ARCHIVES/$archive" "$AGENTPACK_INSTALL_ARCHIVES/checksums.txt" "$temporary/"
else
    say "Downloading agentpack ${APP_VERSION} (${os}/${arch})"
    download "$base_url/$archive" "$temporary/$archive"
    download "$base_url/checksums.txt" "$temporary/checksums.txt"
fi
expected=$(awk -v name="$archive" '$2 == name || $2 == "*" name { print $1; exit }' "$temporary/checksums.txt")
[ -n "$expected" ] || fail "checksum for $archive is missing"
sha256() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print $1}'
    elif command -v openssl >/dev/null 2>&1; then
        openssl dgst -sha256 "$1" | awk '{print $NF}'
    else
        fail "sha256sum, shasum, or openssl is required"
    fi
}
actual=$(sha256 "$temporary/$archive")
[ "$actual" = "$expected" ] || fail "checksum mismatch for $archive"

if [ "$archive_format" = zip ]; then
    unzip -q "$temporary/$archive" -d "$temporary/unpacked"
    binary_name=ap.exe
else
    mkdir -p "$temporary/unpacked"
    tar -xzf "$temporary/$archive" -C "$temporary/unpacked"
    binary_name=ap
fi
[ -f "$temporary/unpacked/$binary_name" ] || fail "$binary_name is missing from $archive"
unpacked=$temporary/unpacked
manifest=$unpacked/release-manifest.json
[ -f "$manifest" ] || fail "release-manifest.json is missing from $archive"
# Both release generators emit one field per line, with name and version before hashes.
pins=$temporary/pins
awk -F '"' -v target="$os/$arch" '
    $2 == "abi_major" { if ($3 !~ /^: *1, *$/) exit 1; abi++ }
    $2 == "name" {
        if (name != "" && hash == "") exit 1
        name = $4; version = ""; hash = ""
        if (name !~ /^(pm|db|secrets|codemode|harness_(agy|claude|codex|cursor|grok|omp|opencode))$/ || seen[name]++) exit 1
    }
    $2 == "version" {
        if (name == "" || version != "" || $4 !~ /^[0-9][0-9A-Za-z.+-]*$/) exit 1
        version = $4
    }
    $2 == target {
        if (version == "" || hash != "" || length($4) != 64 || $4 ~ /[^0-9a-f]/) exit 1
        hash = $4
        print name, version, hash
    }
    END { if (abi != 1 || seen["pm"] != 1 || hash == "") exit 1 }
' "$manifest" > "$pins" || fail "invalid release manifest for $os/$arch"
case "$os" in
    darwin) library_suffix=dylib ;;
    linux) library_suffix=so ;;
    windows) library_suffix=dll ;;
esac
while read -r name version expected; do
    relative=agentpack-libs/$name/$version/libap_$name.$library_suffix
    [ -f "$unpacked/$relative" ] && [ ! -L "$unpacked/$relative" ] || fail "$relative is missing from $archive"
    [ "$(sha256 "$unpacked/$relative")" = "$expected" ] || fail "checksum mismatch for $relative"
done < "$pins"

ui_hash=$(cat "$unpacked/ui.current")
case "$ui_hash" in
    *[!0-9a-f]*) fail "invalid UI bundle hash" ;;
esac
[ "${#ui_hash}" -eq 64 ] && [ -f "$unpacked/ui/$ui_hash/index.html" ] || fail "UI bundle is missing from $archive"

mkdir -p "$install_dir/ui"
if [ ! -d "$install_dir/ui/$ui_hash" ]; then
    pending_bundle=$(mktemp -d "$install_dir/ui/.pending.XXXXXX")
    cp -R "$unpacked/ui/$ui_hash" "$pending_bundle/bundle"
    mv "$pending_bundle/bundle" "$install_dir/ui/$ui_hash"
    rmdir "$pending_bundle"
    pending_bundle=
fi
[ -f "$install_dir/ui/$ui_hash/index.html" ] || fail "installed UI bundle is incomplete"
mv "$unpacked/ui.current" "$install_dir/ui.current.new"
mv -f "$install_dir/ui.current.new" "$install_dir/ui.current"

while read -r name version expected; do
    relative=agentpack-libs/$name/$version/libap_$name.$library_suffix
    mkdir -p "$install_dir/${relative%/*}"
    if [ ! -f "$install_dir/$relative" ] || [ "$(sha256 "$install_dir/$relative")" != "$expected" ]; then
        mv "$unpacked/$relative" "$install_dir/$relative.new"
        mv -f "$install_dir/$relative.new" "$install_dir/$relative"
    fi
done < "$pins"
mv "$manifest" "$install_dir/release-manifest.json.new"
mv -f "$install_dir/release-manifest.json.new" "$install_dir/release-manifest.json"
chmod 755 "$temporary/unpacked/$binary_name"
mv "$temporary/unpacked/$binary_name" "$install_dir/$binary_name.new"
mv "$install_dir/$binary_name.new" "$install_dir/$binary_name"

# Keep an existing `agentpack` entry point (and gateway executable) on the same release.
agentpack_binary="$install_dir/agentpack"
if [ -f "$agentpack_binary" ] && [ ! -L "$agentpack_binary" ]; then
    cp "$install_dir/$binary_name" "$agentpack_binary.new"
    chmod 755 "$agentpack_binary.new"
    mv -f "$agentpack_binary.new" "$agentpack_binary"
fi

if [ "${AGENTPACK_RESTART_SERVICE:-0}" = "1" ]; then
    "$install_dir/$binary_name" gateway restart
fi

say "Installed agentpack ${APP_VERSION} to $install_dir/$binary_name"
if [ "${AGENTPACK_RESTART_SERVICE:-0}" != "1" ]; then
    say "To install and start the gateway user service, run: \"$install_dir/$binary_name\" gateway install"
fi
