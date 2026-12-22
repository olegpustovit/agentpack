#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

app_tree=$(cd rustlibs && cargo tree --locked -p app_bin --target all -e normal --prefix none)
if forbidden=$(grep -E '^(ap-host|ap_db|gix|reqwest|codemode|age|tokio) v|[/\\]crates[/\\]private[/\\]' <<< "$app_tree"); then
    printf 'Forbidden native app dependency:\n%s\n' "$forbidden" >&2
    exit 1
fi

core_tree=$(cd rustlibs && cargo tree --locked -p app_core --target all --prefix none)
if forbidden=$(grep -E '^(pxui([_-][[:alnum:]_-]+)?|ap-host) v' <<< "$core_tree"); then
    printf 'Forbidden app_core dependency:\n%s\n' "$forbidden" >&2
    exit 1
fi

# app_core owns JSON; app_ui may read its typed model through that dependency.
ui_tree=$(cd rustlibs && cargo tree --locked -p app_ui --target all -e normal --depth 1 --prefix none)
if forbidden=$(grep -E '^(ureq|serde_json) v' <<< "$ui_tree"); then
    printf 'Forbidden UI dependency:\n%s\n' "$forbidden" >&2
    exit 1
fi
if grep -rnE '(^|[^[:alnum:]_])unsafe([^[:alnum:]_]|$)' rustlibs/app_ui/src; then
    echo 'Unsafe Rust in app_ui' >&2
    exit 1
fi
python3 -B - <<'PY'
from pathlib import Path
import re

io_path = re.compile(r"\bstd\s*::\s*(?:(?:fs|net)\b|\{[^;]*\b(?:fs|net)\b)")
violations = []
for path in sorted(Path("rustlibs/app_ui/src").rglob("*.rs")):
    source = path.read_text(encoding="utf-8")
    for match in io_path.finditer(source):
        line = source.count("\n", 0, match.start()) + 1
        violations.append(f"{path}:{line}")
if violations:
    raise SystemExit("Filesystem or network access in app_ui:\n" + "\n".join(violations))
PY

app="${CARGO_TARGET_DIR:-rustlibs/target}/app/agentpack-app"
if [[ -f "$app" ]]; then
    case "$(uname -s)-$(uname -m)" in
        Darwin-arm64) platform=macos-arm64 ;;
        Linux-aarch64) platform=linux-arm64 ;;
        Linux-x86_64) platform=linux-amd64 ;;
        *) echo 'No native app size budget for this platform' >&2; exit 1 ;;
    esac
    budget=$(awk -v platform="$platform" '$1 == platform { print $2 }' scripts/app-size-budget.txt)
    if [[ ! $budget =~ ^[0-9]+$ ]]; then
        echo "No native app size budget for $platform" >&2
        exit 1
    fi
    size=$(wc -c < "$app")
    if (( size > budget )); then
        echo "Native app exceeds $platform budget: $size > $budget bytes" >&2
        exit 1
    fi
    echo "Native app size $((size)) / $budget bytes ($platform)"
fi
