#!/usr/bin/env python3
"""Pin native libraries, stage the PM product payload, and smoke the packaged ABI."""
import ctypes
import errno
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.request
import zipfile


TARGETS = {
    "linux/amd64": ".so",
    "linux/arm64": ".so",
    "darwin/amd64": ".dylib",
    "darwin/arm64": ".dylib",
    "windows/amd64": ".dll",
}
ABI_MAJOR = 1
PM_VERSION = Path(__file__).with_name("release-pm-version").read_text().strip()
MANIFEST = "release-manifest.json"


LIBRARIES = {
    "pm", "db", "secrets", "codemode", "harness_agy", "harness_claude", "harness_codex", "harness_cursor",
    "harness_grok", "harness_omp", "harness_opencode",
}


def release_selection(tag):
    if not tag:
        return "pm", PM_VERSION
    match = re.fullmatch(r"lib/(pm|db|secrets|codemode|harness/[a-z]+)/v([0-9]+[.][0-9]+[.][0-9]+(?:[-+][0-9A-Za-z.+-]+)?)", tag)
    if not match:
        raise ValueError("unsupported native library release tag")
    component, version = match.groups()
    name = component.replace("/", "_")
    if name not in LIBRARIES:
        raise ValueError("unsupported native library release tag")
    return name, version


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def asset(root, target, name):
    return root / f"libap_{name}-{target.replace('/', '_')}{TARGETS[target]}"


def pin(root, name, version, targets=TARGETS):
    manifest = {
        "abi_major": ABI_MAJOR,
        "libraries": [{
            "name": name,
            "version": version,
            "sha256": {target: digest(asset(root, target, name)) for target in targets},
        }],
    }
    (root / MANIFEST).write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")


def checksums(root):
    manifest = json.loads((root / MANIFEST).read_text(encoding="utf-8"))
    library, = manifest["libraries"]
    if manifest["abi_major"] != ABI_MAJOR or library["name"] != "pm" or library["version"] != PM_VERSION:
        raise ValueError("PM release pin has an incompatible ABI, name, or version")
    return library["sha256"]


def library_path(root, target):
    return root / "agentpack-libs" / "pm" / PM_VERSION / ("libap_pm" + TARGETS[target])


def stage(root, output):
    hashes = checksums(root)
    for target in TARGETS:
        source = asset(root, target, "pm")
        if digest(source) != hashes[target]:
            raise ValueError(f"PM release hash mismatch: {target}")
        destination = library_path(output / target.replace("/", "_"), target)
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, destination)
    shutil.copyfile(root / MANIFEST, output / MANIFEST)


def verified_library(root, target):
    path = library_path(root, target)
    if digest(path) != checksums(root)[target]:
        raise ValueError(f"packaged PM hash mismatch: {target}")
    return path


def verified_independent_library(root, target, tag, installed=False):
    name, version = release_selection(tag)
    if name == "pm":
        raise ValueError("use the packaged PM qualification for PM")
    if installed:
        manifest = json.loads((root / "libs.lock").read_text(encoding="utf-8"))["pins"][name]
    else:
        manifest = json.loads((root / MANIFEST).read_text(encoding="utf-8"))
    library, = manifest["libraries"]
    if manifest["abi_major"] != ABI_MAJOR or library["name"] != name or library["version"] != version:
        raise ValueError(f"expected independent pin {tag}")
    expected = library["sha256"][target]
    if not re.fullmatch(r"[0-9a-f]{64}", expected):
        raise ValueError(f"invalid independent library hash: {tag} {target}")
    if installed:
        path = root / "agentpack-libs" / name / version / expected / (f"libap_{name}" + TARGETS[target])
    else:
        path = asset(root, target, name)
    if path.is_symlink() or digest(path) != expected:
        raise ValueError(f"independent library hash mismatch: {tag} {target}")
    return path.resolve()


def smoke(root, target):
    smoke_library(verified_library(root, target), target, "pm")


def smoke_library(path, target, name, require_product_caps=False):
    if name == "codemode" and path.stat().st_size > 32 << 20:
        raise ValueError(f"Code Mode exceeds the host download limit: {target}")
    library = ctypes.CDLL(str(path.resolve()))
    prefix = "libap_" if name in ("secrets", "codemode") or name.startswith("harness_") else "ap_"
    abi = getattr(library, f"{prefix}{name}_abi")

    class ABI(ctypes.Structure):
        _fields_ = [("size", ctypes.c_uint32), ("major", ctypes.c_uint16),
                    ("minor", ctypes.c_uint16), ("caps", ctypes.c_uint64)]

    class Buffer(ctypes.Structure):
        _fields_ = [("ptr", ctypes.c_void_p), ("length", ctypes.c_size_t)]

    abi.argtypes = [ctypes.POINTER(ABI)]
    info = ABI()
    if abi(ctypes.byref(info)) or info.size != ctypes.sizeof(info) or info.major != ABI_MAJOR:
        raise ValueError(f"packaged {name} ABI mismatch: {target}")
    if name == "codemode":
        for symbol in ("open", "call", "memory", "cancel", "close"):
            getattr(library, f"libap_codemode_guest_{symbol}")
        if not info.caps & 1 or library.libap_codemode_qualification_fixture(1):
            raise ValueError(f"packaged Code Mode failed its guest smoke: {target}")
        return
    open_handle, call, free, close = (
        getattr(library, f"{prefix}{name}_{symbol}") for symbol in ("open", "call", "free", "close")
    )
    open_handle.argtypes = [ctypes.POINTER(ctypes.c_void_p)]
    call.argtypes = [ctypes.c_void_p, ctypes.c_uint32, ctypes.POINTER(Buffer),
                     ctypes.c_size_t, ctypes.POINTER(Buffer), ctypes.c_size_t]
    free.argtypes = [Buffer]
    free.restype = None
    close.argtypes = [ctypes.c_void_p]
    close.restype = None
    handle = ctypes.c_void_p()
    if open_handle(ctypes.byref(handle)) or not handle:
        raise ValueError(f"could not open packaged {name}: {target}")

    def invoke(op, *data, outputs=1, expected_status=0):
        payloads = [ctypes.create_string_buffer(value) for value in data]
        inputs = (Buffer * len(data))(*(
            Buffer(ctypes.addressof(payload), len(value)) for payload, value in zip(payloads, data)
        )) if data else None
        result = (Buffer * outputs)()
        status = call(handle, op, inputs, len(data), result, outputs)
        try:
            if status != expected_status:
                raise ValueError(f"packaged {name} operation {op} returned {status}, expected {expected_status}: {target}")
            return [ctypes.string_at(out.ptr, out.length) if out.ptr else b"" for out in result]
        finally:
            for out in result:
                if out.ptr:
                    free(out)

    try:
        if name == "pm":
            with tempfile.TemporaryDirectory() as directory:
                result, = invoke(1, directory.encode())
                expected = b"sha256-tree-v2:" + hashlib.sha256(b"").hexdigest().encode()
                if result != expected:
                    raise ValueError(f"packaged PM returned an incorrect digest: {target}")
                invoke(3, directory.encode(), expected, outputs=0)
                (Path(directory) / 'changed').write_bytes(b'changed')
                invoke(3, directory.encode(), expected, outputs=0, expected_status=3)
        elif name == "db":
            invoke(1, b":memory:")
            rows, error = invoke(2, b"SELECT 1", outputs=2)
            if not rows or error:
                raise ValueError(f"packaged DB returned no rows: {target}")
            bootstrap = info.caps & (1 << 12)
            if bootstrap or os.environ.get("AGENTPACK_REQUIRE_DB_BOOTSTRAP") == "1":
                if info.minor < 2 or not bootstrap:
                    raise ValueError(f"packaged DB lacks the fresh bootstrap capability: {target}")
                expected = invoke(2, b"SELECT 1 AS bootstrap", outputs=2)
                for _ in range(2):
                    invoke(39, b"")
                    actual = invoke(2, b"""SELECT (length(site) = 16
                        AND (SELECT count(*) FROM schema_meta) = 1
                        AND (SELECT node_id FROM local_node WHERE id = 1) = 'site:' || lower(hex(site))
                        AND (SELECT count(*) FROM sqlite_schema
                             WHERE name IN ('crew_memory_fts', 'crew_items_fts')) = 2) AS bootstrap
                        FROM sync_meta WHERE id = 1""", outputs=2)
                    if actual != expected:
                        raise ValueError(f"packaged DB returned invalid fresh state: {target}")
        elif name == "secrets":
            message = b"agentpack release ABI smoke"
            key = bytes(range(32))
            nonce = bytes(range(24))
            sealed, = invoke(1, message, key, nonce)
            if not sealed.startswith(nonce) or len(sealed) != len(nonce) + len(message) + 16:
                raise ValueError(f"packaged secrets returned an invalid sealed envelope: {target}")
            opened, = invoke(2, sealed, key)
            rejected, = invoke(2, sealed[:-1] + bytes([sealed[-1] ^ 1]), key, expected_status=2)
            if opened != message or rejected:
                raise ValueError(f"packaged secrets authentication failed: {target}")
            if require_product_caps:
                if not info.caps & 2:
                    raise ValueError(f"packaged secrets lacks the Keychain metadata capability: {target}")
                attributes = b'    "mdat"<timedate>=0x32303236313230383132333435365A00  "20261208123456Z\000"'
                timestamp, = invoke(5, attributes)
                if timestamp != b"20261208123456":
                    raise ValueError(f"packaged secrets returned invalid Keychain metadata: {target}")
        else:
            result, = invoke(1)
            if not result:
                raise ValueError(f"packaged {name} returned no harness data: {target}")
    finally:
        close(handle)
    print(f'{target} {name} sha256={digest(path)} ABI={info.major}.{info.minor} caps={info.caps:#x}')


def extract(dist, output, target):
    extension = 'zip' if target.startswith('windows/') else 'tar.gz'
    archive, = dist.glob(f"agentpack_*_{target.replace('/', '_')}.{extension}")
    with (zipfile.ZipFile(archive) if extension == 'zip' else tarfile.open(archive)) as package:
        if extension == 'zip':
            package.extractall(output)
        else:
            package.extractall(output, filter='data')
    verified_library(output, target)
    verify_ui(output)


def ui_pointer(root):
    pointer = root / 'ui.current'
    if pointer.is_symlink() or not pointer.is_file():
        raise ValueError('missing or invalid UI pointer')
    expected = pointer.read_bytes().decode('ascii').removesuffix('\n')
    if not re.fullmatch('[0-9a-f]{64}', expected):
        raise ValueError('invalid UI pointer')
    return expected


def verify_ui(root, pin=None):
    expected = ui_pointer(root)
    if pin is not None and expected != pin:
        raise ValueError('packaged UI does not match the expected hash')
    return verify_ui_bundle(root / 'ui' / expected, expected)


def verify_ui_bundle(bundle, expected):
    if bundle.is_symlink() or bundle.parent.is_symlink() or bundle.is_junction() or bundle.parent.is_junction():
        raise ValueError('packaged UI contains a linked directory')
    if not (bundle / 'index.html').is_file():
        raise ValueError('missing packaged UI index')
    names = set()
    for parent, directories, files in bundle.walk():
        entries = (parent / name for name in directories + files)
        if any(path.is_symlink() or path.is_junction() or not (path.is_dir() or path.is_file()) for path in entries):
            raise ValueError('packaged UI contains a link or unsupported file type')
        names.update((parent / name).relative_to(bundle).as_posix() for name in files)
    compressed = {name + '.gz' for name in names if re.fullmatch(r'assets/.*[.](js|css|svg)', name)}
    sha = hashlib.sha256()
    for name in sorted(names - compressed, key=lambda value: value.encode('utf-16-be')):
        if name.endswith(('.map', '.map.gz')):
            raise ValueError(f'packaged UI contains a source map: {name}')
        for entry in (name, name + '.gz') if name + '.gz' in compressed else (name,):
            body = (bundle / entry).read_bytes()
            sha.update(entry.encode() + bytes(1) + str(len(body)).encode() + bytes(1))
            sha.update(body)
    if sha.hexdigest() != expected:
        raise ValueError('packaged UI content does not match ui.current')
    return bundle


def standalone_ui_install_dir(root):
    resolved = root.resolve(strict=True)
    if any(part.lower().endswith('.app') for path in (root.absolute(), resolved) for part in path.parts):
        raise ValueError('macOS app resources must be updated through the signed app release')
    binaries = (resolved / 'ap', resolved / 'ap.exe')
    if not any(binary.is_file() and not binary.is_symlink() for binary in binaries):
        raise ValueError('expected an already-installed standalone ap or ap.exe')
    ui_pointer(resolved)
    return resolved


def activate_ui(root, pin):
    pending = tempfile.NamedTemporaryFile(dir=root, prefix='.ui.current-', delete=False)
    pointer = Path(pending.name)
    try:
        with pending:
            pending.write((pin + '\n').encode('ascii'))
        pointer.chmod(stat.S_IMODE((root / 'ui.current').stat().st_mode))
        pointer.replace(root / 'ui.current')
    finally:
        pointer.unlink(missing_ok=True)
    print(f'ui_sha256={pin}')


def install_ui(root, source, pin):
    root = standalone_ui_install_dir(root)
    bundle = verify_ui(source, pin)
    directory = root / 'ui'
    if directory.is_symlink() or directory.is_junction():
        raise ValueError('installed UI directory must be a real directory')
    directory.mkdir(exist_ok=True)
    destination = directory / pin
    if not destination.exists():
        with tempfile.TemporaryDirectory(dir=directory, prefix='.pending-') as temporary:
            pending = Path(temporary) / pin
            shutil.copytree(bundle, pending, symlinks=True)
            verify_ui_bundle(pending, pin)
            try:
                pending.rename(destination)
            except OSError as error:
                # Another updater may have installed the same immutable directory.
                if error.errno not in (errno.EEXIST, errno.ENOTEMPTY) or not destination.exists():
                    raise
    verify_ui_bundle(destination, pin)
    activate_ui(root, pin)


def rollback_ui(root, pin):
    root = standalone_ui_install_dir(root)
    if not re.fullmatch('[0-9a-f]{64}', pin):
        raise ValueError('rollback requires the prior UI SHA-256')
    verify_ui_bundle(root / 'ui' / pin, pin)
    activate_ui(root, pin)


def check_served_ui(base, bundle):
    index = (bundle / 'index.html').read_bytes()
    entry = re.search(rb'src="(/assets/index-[A-Za-z0-9_-]+[.]js)"', index)
    if not entry:
        raise ValueError('packaged UI index does not reference a Vite entry')
    asset = entry[1].decode('ascii')
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    for path, body in (('/', index), ('/library/example', index), (asset, (bundle / asset[1:]).read_bytes())):
        with opener.open(base + path, timeout=5) as response:
            if response.read() != body:
                raise ValueError(f'served UI does not match the external bundle: {path}')
    request = urllib.request.Request(base + asset, headers={'Accept-Encoding': 'gzip'})
    with opener.open(request, timeout=5) as response:
        if (response.headers.get('Content-Encoding') != 'gzip'
                or response.read() != (bundle / (asset[1:] + '.gz')).read_bytes()):
            raise ValueError('served gzip entry does not match the external bundle')


def smoke_external_ui(root, target):
    root = root.resolve()
    bundle = verify_ui(root)
    binary = root / ('ap.exe' if target.startswith('windows/') else 'ap')
    env = {key: value for key, value in os.environ.items() if not key.upper().startswith('AGENTPACK_')}
    with tempfile.TemporaryDirectory() as directory, tempfile.TemporaryFile() as log:
        home = Path(directory)
        env['AGENTPACK_HOME'] = directory
        subprocess.run([binary, 'gateway', 'sharing', 'off'], cwd=home, env=env,
                       stdout=log, stderr=log, check=True, timeout=10)
        smoke_gateway_ui(binary, home, env, bundle, log)
    print(f'{target} external UI {bundle.name} verified through the packaged host')


def smoke_gateway_ui(binary, home, env, bundle, log):
    record = home / 'network' / 'node.json'
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    with subprocess.Popen([binary, 'gateway', 'serve', '--listen', '127.0.0.1:0'],
                          cwd=home, env=env,
                          stdout=log, stderr=log) as gateway:
        try:
            deadline = time.monotonic() + 15
            while gateway.poll() is None and time.monotonic() < deadline:
                try:
                    address = json.loads(record.read_text(encoding='utf-8'))['address']
                except (FileNotFoundError, json.JSONDecodeError):
                    time.sleep(0.05)
                    continue
                if not re.fullmatch(r'127[.]0[.]0[.]1:[0-9]+', address):
                    raise ValueError('packaged gateway did not bind to loopback')
                base = 'http://' + address
                try:
                    with opener.open(base + '/healthz', timeout=1):
                        break
                except urllib.error.URLError:
                    time.sleep(0.05)
            else:
                log.seek(0)
                raise ValueError(f'packaged gateway failed to start: {log.read(4096)!r}')
            # The marker exists only on disk and is removed after the request.
            with tempfile.NamedTemporaryFile(dir=bundle, suffix='.txt', delete=False) as probe:
                probe.write(b'Agentpack external UI smoke')
            probe_path = Path(probe.name)
            try:
                check_served_ui(base, bundle)
                with opener.open(base + '/' + probe_path.name, timeout=5) as response:
                    if response.read() != probe_path.read_bytes():
                        raise ValueError('gateway did not serve the external UI marker')
            finally:
                probe_path.unlink()
        finally:
            if gateway.poll() is None:
                gateway.terminate()
                try:
                    gateway.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    gateway.kill()


def verify_source_maps(root, bundle, pin=None):
    sha = hashlib.sha256()
    main = False
    for path in sorted(root.iterdir()):
        asset = path.name.removesuffix('.map')
        if path.is_symlink() or not path.is_file() or asset == path.name or not (bundle / 'assets' / asset).is_file():
            raise ValueError(f'unmatched UI source map: {path.name}')
        body = path.read_bytes()
        source_map = json.loads(body)
        if source_map.get('version') != 3:
            raise ValueError(f'invalid UI source map: {path.name}')
        if re.fullmatch(r'index-.*[.]js', asset):
            if source_map.get('file') != asset or not source_map.get('sourcesContent') or not source_map.get('mappings'):
                raise ValueError(f'entry source map cannot resolve locations: {path.name}')
            main = True
        sha.update(path.name.encode() + bytes(1) + str(len(body)).encode() + bytes(1))
        sha.update(body)
    result = sha.hexdigest()
    if not main:
        raise ValueError('UI source maps have no entry map')
    if pin is not None and result != pin:
        raise ValueError('UI source maps do not match the expected hash')
    return result


def verify_ui_run(run, repository):
    if (run['event'] != 'workflow_dispatch' or run['conclusion'] != 'success'
            or run.get('display_title') != 'ui-only'
            or run['head_repository']['full_name'] != repository
            or run['repository']['full_name'] != repository
            or run['path'].split('@', 1)[0] != '.github/workflows/release.yml'):
        raise ValueError('UI artifact must come from a successful same-repository Release dispatch')


def read_ui_release_pin(path):
    pin = json.loads(path.read_text(encoding='utf-8'))
    patterns = {'run_id': r'[1-9][0-9]*', 'ui_sha256': r'[0-9a-f]{64}', 'maps_sha256': r'[0-9a-f]{64}'}
    if not isinstance(pin, dict) or pin.keys() != patterns.keys() or any(
        not isinstance(pin[name], str) or not re.fullmatch(pattern, pin[name]) for name, pattern in patterns.items()
    ):
        raise ValueError('release UI pin requires a workflow run ID and two SHA-256 digests')
    return tuple(pin[name] for name in patterns)


def stage_pinned_ui(root, maps, ui_pin, maps_pin, external_only=False):
    bundle = verify_ui(root, ui_pin)
    verify_source_maps(maps, bundle, maps_pin)
    if not external_only:
        webdist = Path('internal/gateway/webdist')
        placeholder = (webdist / 'placeholder.html').read_bytes()
        shutil.rmtree(webdist)
        shutil.copytree(bundle, webdist)
        (webdist / 'placeholder.html').write_bytes(placeholder)
    dist = Path('ui/dist')
    if dist.exists():
        shutil.rmtree(dist)
    shutil.copytree(maps, dist / 'assets')


def copy_pinned_ui(root, pin, output):
    bundle = verify_ui(root, pin)
    shutil.copytree(bundle, output / 'ui' / bundle.name)
    (output / 'ui.current').write_text(bundle.name + '\n', encoding='ascii')



def pin_macos_bundle(root):
    manifest_path = root / "Resources" / MANIFEST
    manifest = json.loads(manifest_path.read_text(encoding='utf-8'))
    signed_hash = digest(root / "Frameworks" / "libap_pm.dylib")
    manifest['libraries'][0]['sha256'] = dict.fromkeys(('darwin/amd64', 'darwin/arm64'), signed_hash)
    manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding='utf-8')


def smoke_macos_bundle(root, target):
    resources = root / 'Resources'
    library = root / 'Frameworks' / 'libap_pm.dylib'
    if digest(library) != checksums(resources)[target]:
        raise ValueError(f'packaged PM hash mismatch: {target}')
    verify_ui(resources)
    smoke_library(library, target, 'pm')


if __name__ == "__main__":
    match sys.argv[1:]:
        case ["pin", root]:
            pin(Path(root), "pm", PM_VERSION)
        case ["pin", root, tag]:
            pin(Path(root), *release_selection(tag))
        case ["select", tag]:
            name, version = release_selection(tag)
            print(f"library={name}\nversion={version}")
        case ["stage", root, output]:
            stage(Path(root), Path(output))
        case ["smoke", root, target]:
            smoke(Path(root), target)
        case ["packaged-pm", root, target]:
            print(verified_library(Path(root), target).resolve().as_posix())
        case ["smoke-external-ui", root, target]:
            smoke_external_ui(Path(root), target)
        case ["extract" | "archive" as mode, dist, output, target]:
            extract(Path(dist), Path(output), target)
            if mode == "archive":
                smoke(Path(output), target)
        case ["smoke-asset", root, target]:
            smoke_library(asset(Path(root), target, "pm"), target, "pm")
        case ["smoke-asset", root, target, tag]:
            name, _ = release_selection(tag)
            smoke_library(asset(Path(root), target, name), target, name)
        case ["independent-asset", root, target, tag]:
            print(verified_independent_library(Path(root), target, tag).as_posix())
        case ["installed-pin", root, target, tag]:
            print(verified_independent_library(Path(root), target, tag, installed=True).as_posix())
        case ["smoke-installed-pin", root, target, tag]:
            path = verified_independent_library(Path(root), target, tag, installed=True)
            name, _ = release_selection(tag)
            smoke_library(path, target, name, require_product_caps=True)
        case ["smoke-macos-bundle", root, target]:
            smoke_macos_bundle(Path(root), target)
        case ["pin-macos-bundle", root]:
            pin_macos_bundle(Path(root))
        case ["verify-ui-run", repository]:
            verify_ui_run(json.load(sys.stdin), repository)
        case ["ui-release-pin", pin]:
            print(*read_ui_release_pin(Path(pin)))
        case ["ui-smoke-served", root, address]:
            bundle = verify_ui(Path(root))
            check_served_ui(address.rstrip('/'), bundle)
            print(f'gateway serves packaged UI {bundle.name}')
        case ["ui-digests", root, maps]:
            bundle = verify_ui(Path(root))
            print(f'ui_sha256={bundle.name}')
            print(f'maps_sha256={verify_source_maps(Path(maps), bundle)}')
        case ["ui-stage", root, maps, ui_pin, maps_pin]:
            stage_pinned_ui(Path(root), Path(maps), ui_pin, maps_pin)
        case ["ui-stage", root, maps, ui_pin, maps_pin, "--external-only"]:
            stage_pinned_ui(Path(root), Path(maps), ui_pin, maps_pin, external_only=True)
        case ["ui-copy", root, pin, output]:
            copy_pinned_ui(Path(root), pin, Path(output))
        case ["ui-install", install_dir, source, pin]:
            install_ui(Path(install_dir), Path(source), pin)
        case ["ui-rollback", install_dir, pin]:
            rollback_ui(Path(install_dir), pin)
        case _:
            sys.exit("usage: release-native.py select TAG | pin ASSETS [TAG] | stage ASSETS OUTPUT | smoke ROOT TARGET | smoke-external-ui ROOT TARGET | extract DIST ROOT TARGET | archive DIST ROOT TARGET | smoke-asset ASSETS TARGET [TAG] | pin-macos-bundle ROOT | smoke-macos-bundle ROOT TARGET | verify-ui-run REPOSITORY | ui-release-pin PIN_FILE | ui-smoke-served ROOT URL | ui-digests ROOT MAPS | ui-stage ROOT MAPS UI_SHA MAPS_SHA [--external-only] | ui-copy ROOT UI_SHA OUTPUT | ui-install INSTALL_DIR SOURCE UI_SHA | ui-rollback INSTALL_DIR UI_SHA")
