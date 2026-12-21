#!/usr/bin/env python3
"""Keep docs/research/rust-host-parity.md in step with the Go host.

    scripts/host-parity.py           check: fail on drift, unknown status, a Go item
                                     without a Rust counterpart or work package, or a stale ref
    scripts/host-parity.py --write   regenerate the Go goldens and the inventory tables,
                                     keeping every existing row's status
    scripts/host-parity.py --replays check recording and replay coverage
    scripts/host-parity.py --freeze  save the reviewed Go inventory before removing Go
    scripts/host-parity.py --cutover require complete inventory and replay coverage

Items come from the Go source: Cobra commands and flags (internal/cli/testdata/commands.txt),
gateway routes (internal/gateway/testdata/registered-routes.txt), side listeners, obs.Go
background tasks, MCP tools (internal/gateway/mcp/testdata/tools.txt), per-harness files and
every Go package. The two goldens are pinned by Go tests, so the Go side cannot drift either.
"""
import json
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DOC = ROOT / "docs/research/rust-host-parity.md"
FROZEN = ROOT / "testdata/parity/inventory.json"
# S10 removes the two transports while preserving their frozen Go recordings.
RETIRED_REPLAYS = {'TestRustStaticGoParity', 'TestRustPushGoParity'}
STATUSES = ("done", "partial", "missing", "drop")
HEADER = "| Go item | Rust | Rust ref | Proof | WP |\n| --- | --- | --- | --- | --- |\n"
SIDE_LISTENERS = {  # listener name -> files whose literal patterns it serves
    "mcp": ["internal/gateway/mcp/oauth.go", "internal/gateway/mcp/tools.go"],
    "presence": ["internal/gateway/presence.go"],
    "app-worker": ["internal/network/app_worker.go"],
    "worker": sorted(str(p.relative_to(ROOT)) for p in (ROOT / "internal/network").glob("*.go")
                     if not p.name.endswith("_test.go") and p.name != "app_worker.go"),
    "proxy": ["internal/proxy/server.go"],
}


def lines(path):
    return [l for l in (ROOT / path).read_text().splitlines() if l]


def go_files(directory):
    return sorted(p for p in (ROOT / directory).rglob("*.go") if not p.name.endswith("_test.go"))


def side_routes():
    items = []
    for name, files in SIDE_LISTENERS.items():
        for file in files:
            text = (ROOT / file).read_text()
            found = re.findall(r'Handle(?:Func)?\("((?:[A-Z]+ )?/[^"]*)"', text)
            for paths, method in re.findall(r'range \[\]string\{([^}]*)\} \{\s*mux\.HandleFunc\("([A-Z]+) "\+path', text):
                found += [method + " " + p for p in re.findall(r'"([^"]+)"', paths)]
            if 'mux.HandleFunc("POST "+path' in text:
                found += ["POST " + p for p in re.findall(r'serve\("(/[^"]+)"', text)]
            items += [name + ": " + f for f in found]
    return sorted(set(items))


def tasks():
    names = set()
    for p in go_files("internal"):
        text = p.read_text()
        for name, concatenated in re.findall(r'obs\.Go\("([^"]+)"(\+?)', text):
            names.add(name + ("*" if concatenated else ""))
        names.update(re.findall(r'\{"(gateway\.[a-z_]+)", ', text))
    return sorted(names)


def harness_files():
    return sorted(str(p.relative_to(ROOT / "internal/harness")) for p in (ROOT / "internal/harness").glob("*/*.go")
                  if not p.name.endswith("_test.go"))


def packages():
    return sorted({str(p.parent.relative_to(ROOT)) for d in ("cmd", "internal") for p in go_files(d)})


def sources():
    return {
        "commands": [l.replace(" (hidden)", "").replace(" (alias)", "") for l in lines("internal/cli/testdata/commands.txt")],
        "routes": lines("internal/gateway/testdata/registered-routes.txt"),
        "side-routes": side_routes(),
        "tasks": tasks(),
        "tools": sorted({l.split(" ", 1)[1] for l in lines("internal/gateway/mcp/testdata/tools.txt")}),
        "harness": harness_files(),
        "packages": packages(),
    }


SECTION = re.compile(r"(<!-- inventory:([a-z-]+) -->\n)(.*?)(<!-- /inventory:\2 -->)", re.S)
ROW = re.compile(r"^\| `(.+?)` \| (.*?) \| (.*?) \| (.*?) \| (.*?) \|$")


def parse(doc):
    rows = {}
    for _, name, body, _ in SECTION.findall(doc):
        rows[name] = {m[1]: list(m.groups()[1:]) for m in map(ROW.match, body.splitlines()) if m}
    return rows


def summary(rows):
    out = "| Kind | Items | done | partial | missing | drop |\n| --- | ---: | ---: | ---: | ---: | ---: |\n"
    for name, section in rows.items():
        counts = [sum(r[0] == s for r in section.values()) for s in STATUSES]
        out += f"| {name} | {len(section)} | " + " | ".join(map(str, counts)) + " |\n"
    return out


def render(doc, items):
    old = parse(doc)
    rows = {name: {k: old.get(name, {}).get(k, ["missing", "—", "—", "TBD"]) for k in keys} for name, keys in items.items()}

    def section(m):
        if m[2] == "summary":
            body = summary(rows)
        else:
            body = HEADER + "".join(f"| `{k}` | " + " | ".join(v) + " |\n" for k, v in rows[m[2]].items())
        return m[1] + body + m[4]
    return SECTION.sub(section, doc), rows


def ref_errors(cell, historical=()):
    if cell == "—":
        return []
    errors = []
    for ref in cell.split("; "):
        if ref in historical:
            continue
        path, _, symbol = ref.strip("`").partition("#")
        file = ROOT / path
        if not file.exists():
            errors.append(f"missing file {path}")
        elif symbol and file.is_file() and symbol not in file.read_text():
            errors.append(f"{symbol} not found in {path}")
    return errors


def check(doc, rows, rust_routes, historical=()):
    packages = set(re.findall(r"^### (WP\d\d)\b", doc, re.M))
    errors = []
    for name, section in rows.items():
        for key, (status, rust, proof, wp) in section.items():
            where = f"{name} {key}"
            if status not in STATUSES:
                errors.append(f"{where}: unknown status {status!r}")
                continue
            if name == "routes" and status in ("done", "partial") and key not in rust_routes:
                errors.append(f"{where}: missing from rustlibs/host/tests/routes.txt")
            if status == "done" and "—" in (rust, proof):
                errors.append(f"{where}: done needs a Rust ref and a proof")
            if status == "partial" and rust == "—":
                errors.append(f"{where}: partial needs a Rust ref")
            if status != "done" and wp not in packages:
                errors.append(f"{where}: {status} needs a defined work package, got {wp!r}")
            errors += [f"{where}: {e}" for e in ref_errors(rust, historical) + ref_errors(proof, historical)]
    return errors



def go_parity_tests(root):
    go_tests = set()
    pattern = re.compile(r"^func (TestRust\w*GoParity)\(", re.MULTILINE)
    for directory in ("cmd", "integration", "internal"):
        for path in (root / directory).rglob("*_test.go"):
            go_tests.update(pattern.findall(path.read_text()))
    return go_tests


def replay_coverage(root):
    frozen = root / 'testdata/parity/inventory.json'
    go_tests = set(json.loads(frozen.read_text())['tests']) if frozen.exists() else go_parity_tests(root)
    go_tests -= RETIRED_REPLAYS
    fixtures = {p.name for p in (root / "testdata/parity").iterdir()
                if p.is_dir() and any(p.rglob("*.json"))} - RETIRED_REPLAYS
    rust_tests = set()
    host = root / "rustlibs/host"
    for glob in ("tests/parity_replay.rs", "tests/parity_replay/**/*.rs", "src/**/tests/*.rs"):
        for path in host.glob(glob):
            rust_tests.update(re.findall(r'"(TestRust\w*GoParity)"', path.read_text()))
    converted = go_tests & fixtures & rust_tests
    return len(converted), len(go_tests), sorted(go_tests - converted), sorted((fixtures | rust_tests) - go_tests)


def check_replay_coverage():
    converted, total, missing, stale = replay_coverage(ROOT)
    print(f"host parity replays: {converted}/{total}")
    for name in missing:
        print(f"missing recording or replay: {name}")
    for name in stale:
        print(f"recording or replay has no Go test: {name}")
    if missing or stale or total == 0:
        sys.exit(1)


def cutover_errors(rows, root):
    errors = [f"{name} {item}: {row[0]}" for name, section in rows.items()
              for item, row in section.items() if row[0] in ('missing', 'partial')]
    dispatch = root / 'rustlibs/host/src/launch/mod.rs'
    if 'frozen launcher staging is unavailable on Windows' in dispatch.read_text():
        errors.append('Windows frozen staging and launcher dispatch are unavailable')
    return errors


def main():
    if sys.argv[1:] == ["--replays"]:
        check_replay_coverage()
        return
    if sys.argv[1:] not in ([], ["--write"], ["--freeze"], ["--cutover"]):
        sys.exit(__doc__)
    write = sys.argv[1:] == ["--write"]
    freeze = sys.argv[1:] == ["--freeze"]
    cutover = sys.argv[1:] == ["--cutover"]
    has_go_source = (ROOT / 'go.mod').is_file()
    if freeze and not has_go_source:
        sys.exit("freezing an inventory requires a pre-cutover Go checkout")
    refresh_go = write and has_go_source
    if refresh_go:
        env = dict(os.environ, AGENTPACK_UPDATE_HOST_INVENTORY="1")
        subprocess.run(["go", "test", "-count=1", "-run", "^(TestCommandInventory|TestToolInventory)$",
                        "./internal/cli", "./internal/gateway/mcp"], cwd=ROOT, env=env, check=True)
    doc = DOC.read_text()
    snapshot = json.loads(FROZEN.read_text()) if FROZEN.exists() and not freeze and not refresh_go else None
    rendered, rows = render(doc, snapshot['sources'] if snapshot else sources())
    if write:
        DOC.write_text(rendered)
    elif rendered != doc:
        sys.exit(f"{DOC.relative_to(ROOT)} is out of date with the reference inventory")
    historical = snapshot['go_refs'] if snapshot else ()
    errors = check(rendered, rows, set(lines("rustlibs/host/tests/routes.txt")), historical)
    if cutover:
        errors += cutover_errors(rows, ROOT)
        if not errors:
            check_replay_coverage()
    if freeze and not errors:
        refs = {ref for section in rows.values() for _, rust, proof, _ in section.values()
                for cell in (rust, proof) for ref in cell.split('; ')
                if ref.strip('`').startswith(('cmd/', 'internal/', 'integration/'))}
        revision = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip()
        FROZEN.write_text(json.dumps({'reference': revision, 'sources': sources(),
                                      'tests': sorted(go_parity_tests(ROOT)), 'go_refs': sorted(refs)}, indent=2) + '\n')
    for error in errors:
        print(error, file=sys.stderr)
    if errors:
        sys.exit(f"{len(errors)} parity inventory problems")
    print(f"host parity inventory ok: {sum(map(len, rows.values()))} items")


if __name__ == "__main__":
    main()
