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

for command in uname mktemp mkdir mv chmod awk cp readlink rm rmdir; do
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
trap 'rm -rf "$temporary"' EXIT
trap 'exit 1' HUP INT TERM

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
    binary_name=agentpack.exe
    alias_name=ap.exe
else
    mkdir -p "$temporary/unpacked"
    tar -xzf "$temporary/$archive" -C "$temporary/unpacked"
    binary_name=agentpack
    alias_name=ap
fi
check_dirs() {
    case "$1" in ''|/) return ;; esac
    if [ "$1" != "${1%/*}" ]; then
        check_dirs "${1%/*}"
    fi
    # macOS spells these system paths both ways, including its default TMPDIR.
    case "$os:$1" in
        darwin:/var|darwin:/tmp) [ "$(readlink "$1")" != "private$1" ] || return 0 ;;
    esac
    if [ -L "$1" ] || { [ -e "$1" ] && [ ! -d "$1" ]; }; then
        fail "refusing redirected or non-directory path $1"
    fi
}

check_file() {
    if [ -L "$1" ] || { [ -e "$1" ] && [ ! -f "$1" ]; }; then
        fail "refusing redirected or non-file path $1"
    fi
}

# Read the line-oriented manifest emitted by the release builders.
read_pins() {
    awk -F '"' -v target="$os/$arch" -v legacy="$2" '
        { sub(/^[[:space:]]+/, ""); sub(/[[:space:]]+$/, "") }
        $0 == "" { next }
        !state && $0 == "{" { state = "abi"; next }
        state == "abi" && $0 ~ /^"abi_major": *1,$/ { state = "libraries"; next }
        state == "libraries" && $0 ~ /^"libraries": *\[$/ { state = "pin"; next }
        state == "pin" && $0 == "{" { state = "name"; next }
        state == "name" && $2 == "name" && $3 == ": " && $5 == "," && NF == 5 {
            name = $4
            if (name !~ /^(pm|db|harness_(agy|claude|codex|cursor|grok|opencode))$/ &&
                !(legacy && name ~ /^(secrets|codemode|harness_omp)$/)) exit 1
            if (seen[name]++) exit 1
            count++; state = "version"; next
        }
        state == "version" && $2 == "version" && $3 == ": " && $5 == "," && NF == 5 {
            version = $4
            if (version !~ /^[0-9][0-9A-Za-z.+-]*$/ || version ~ /\.$/) exit 1
            state = "sha256"; next
        }
        state == "sha256" && $0 ~ /^"sha256": *\{$/ { hash = ""; state = "hash"; next }
        state == "hash" && $2 ~ /^[A-Za-z0-9_]+\/[A-Za-z0-9_]+$/ && $3 == ": " && NF == 5 {
            if (length($4) != 64 || $4 ~ /[^0-9a-f]/ || $1 != "" || $5 !~ /^,?$/) exit 1
            if ($2 == target) {
                if (hash != "") exit 1
                hash = $4
            }
            if ($5 == "") state = "endhash"
            next
        }
        state == "endhash" && $0 == "}" && hash != "" {
            print name, version, hash
            state = "endpin"; next
        }
        state == "endpin" && $0 == "}," { state = "pin"; next }
        state == "endpin" && $0 == "}" { state = "endlist"; next }
        state == "endlist" && $0 == "]" { state = "end"; next }
        state == "end" && $0 == "}" { state = "done"; next }
        { exit 1 }
        END { if (state != "done" || !(count == 8 || (legacy && (count == 9 || count == 11))) ||
                  (count != 11 && (seen["secrets"] || seen["codemode"]))) exit 1 }
    ' "$1"
}

unpacked=$temporary/unpacked
manifest=$unpacked/release-manifest.json
binary=$unpacked/$binary_name
for entry in "$binary" "$manifest"; do
    check_file "$entry"
    [ -f "$entry" ] || fail "${entry##*/} is missing from $archive"
done
pins=$temporary/pins
read_pins "$manifest" 0 > "$pins" || fail "invalid release manifest for $os/$arch"
case "$os" in
    darwin) library_suffix=dylib ;;
    linux) library_suffix=so ;;
    windows) library_suffix=dll ;;
esac
while read -r name version expected; do
    relative=agentpack-libs/$name/$version/libap_$name.$library_suffix
    check_dirs "$unpacked/${relative%/*}"
    check_file "$unpacked/$relative"
    [ -f "$unpacked/$relative" ] || fail "$relative is missing from $archive"
    [ "$(sha256 "$unpacked/$relative")" = "$expected" ] || fail "checksum mismatch for $relative"
done < "$pins"

case "$os:$install_dir" in
    windows:[A-Za-z]:*) install_dir=$(cygpath -au "$install_dir") ;;
esac
case "$install_dir" in /*) ;; *) install_dir=$PWD/$install_dir ;; esac
check_dirs "$install_dir"
mkdir -p "$install_dir"
pending=$install_dir/.agentpack-install
mkdir -m 700 "$pending" || fail "cannot reserve $pending"

replace() {
    # Treat the final component as a file even if a directory appears there.
    case "$os" in
        darwin) mv -fh "$1" "$2" ;;
        *) mv -fT "$1" "$2" ;;
    esac
}

attempted=
created_dirs=
cleanup() {
    result=$?
    trap '' HUP INT TERM
    rollback_failed=0
    if [ "$result" -ne 0 ]; then
        for path in $attempted; do
            [ ! -f "$pending/new/$path" ] || continue
            if [ -f "$pending/old/$path" ]; then
                replace "$pending/old/$path" "$install_dir/$path" || rollback_failed=1
            else
                rm -f "$install_dir/$path" || rollback_failed=1
            fi
        done
        for path in $created_dirs; do
            rmdir "$install_dir/$path" 2>/dev/null || true
        done
    fi
    if [ "$rollback_failed" -eq 0 ]; then
        rm -rf "$pending"
    else
        printf 'agentpack installer: rollback incomplete, backups retained in %s\n' "$pending" >&2
    fi
    rm -rf "$temporary"
}
trap cleanup EXIT
mkdir "$pending/new" "$pending/old"

owned=0
keep_alias=0
for entry in "$binary_name" "$alias_name"; do
    destination="$install_dir/$entry"
    if [ "$entry" = "$alias_name" ] && [ -L "$destination" ] && [ "$(readlink "$destination")" = "$binary_name" ]; then
        keep_alias=1
        continue
    fi
    check_file "$destination"
    if [ -e "$destination" ]; then
        if [ ! -x "$destination" ] || ! existing_version=$("$destination" --version 2>/dev/null); then
            fail "refusing to replace unrelated $destination"
        fi
        case "$existing_version" in
            agentpack\ [0-9]*) owned=1 ;;
            *) fail "refusing to replace unrelated $destination" ;;
        esac
    fi
done
installed_manifest=$install_dir/release-manifest.json
check_file "$installed_manifest"
old_pins=$temporary/old-pins
: > "$old_pins"
if [ -f "$installed_manifest" ]; then
    if [ "$owned" -ne 1 ] || ! read_pins "$installed_manifest" 1 > "$old_pins"; then
        fail "refusing to replace unrelated $installed_manifest"
    fi
fi

plan=
stage() {
    if [ "$2" != "${2%/*}" ]; then
        mkdir -p "$pending/new/${2%/*}" "$pending/old/${2%/*}"
    fi
    cp -p "$1" "$pending/new/$2"
    if [ -f "$install_dir/$2" ]; then
        cp -p "$install_dir/$2" "$pending/old/$2"
    fi
    plan="$plan $2"
}

while read -r name version expected; do
    relative=agentpack-libs/$name/$version/libap_$name.$library_suffix
    destination=$install_dir/$relative
    check_dirs "${destination%/*}"
    check_file "$destination"
    if [ -f "$destination" ]; then
        installed_hash=$(sha256 "$destination")
        [ "$installed_hash" != "$expected" ] || continue
        old_hash=$(awk -v name="$name" -v version="$version" '$1 == name && $2 == version { print $3 }' "$old_pins")
        [ -n "$old_hash" ] && [ "$installed_hash" = "$old_hash" ] || fail "refusing to replace unrelated $destination"
    fi
    stage "$unpacked/$relative" "$relative"
done < "$pins"
chmod 755 "$binary"
stage "$binary" "$binary_name"
if [ "$keep_alias" -eq 0 ]; then
    stage "$binary" "$alias_name"
fi
stage "$manifest" release-manifest.json

make_install_dirs() {
    [ -d "$install_dir/$1" ] && return 0
    if [ "$1" != "${1%/*}" ]; then
        make_install_dirs "${1%/*}"
    fi
    mkdir "$install_dir/$1"
    created_dirs="$1 $created_dirs"
}
for entry in $plan; do
    destination=$install_dir/$entry
    check_dirs "${destination%/*}"
    check_file "$destination"
    if [ "$entry" != "${entry%/*}" ]; then
        make_install_dirs "${entry%/*}"
    fi
    attempted="$entry $attempted"
    replace "$pending/new/$entry" "$destination"
done
say "Installed agentpack ${APP_VERSION} to $install_dir/$binary_name (alias: $alias_name)"
