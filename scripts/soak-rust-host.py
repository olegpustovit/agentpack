#!/usr/bin/env python3
"""Exercise the installed host over verified, loopback HTTPS before a release."""

import argparse
import base64
import concurrent.futures
import contextlib
import datetime as dt
import http.cookiejar
import http.server
import io
import json
import os
from pathlib import Path
import shutil
import signal
import sqlite3
import ssl
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import urllib.error
import urllib.request
import uuid


COMMIT = 'a' * 40
ACCOUNT = {'email': 'fixture@example.test', 'password': 'scratch-only-fixture-password'}
ORIGIN = '/repos/fixture/soak'
LATEST = '/repos/olegpustovit/agentpack/releases/latest'
PUSH = '/fixture-push'
AGENT_TOKEN = '/fixture-agent-token'
MCP_TOKEN = '/fixture-mcp-token'


def until(label, check, timeout=15):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = check()
        if result:
            return result
        time.sleep(0.05)
    raise AssertionError(f'timed out waiting for {label}')


def jwt(expiry):
    payload = json.dumps({'exp': expiry, 'https://api.openai.com/profile': {'email': ACCOUNT['email']}})
    return 'eyJhbGciOiJub25lIn0.' + base64.urlsafe_b64encode(payload.encode()).decode().rstrip('=') + '.fixture'


def certificate(root):
    config = root / 'cert.cnf'
    config.write_text('''[req]
    distinguished_name=subject
    prompt=no
    [subject]
    CN=Agentpack scratch TLS
    [ca]
    basicConstraints=critical,CA:TRUE
    keyUsage=critical,keyCertSign
    subjectKeyIdentifier=hash
    [server]
    basicConstraints=critical,CA:FALSE
    keyUsage=critical,digitalSignature
    extendedKeyUsage=serverAuth
    authorityKeyIdentifier=keyid
    subjectAltName=DNS:api.github.com,DNS:codeload.github.com,DNS:fcm.googleapis.com
    ''')
    commands = [
        ['req', '-new', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '1',
         '-config', 'cert.cnf', '-extensions', 'ca', '-keyout', 'ca.key', '-out', 'ca.pem'],
        ['req', '-new', '-newkey', 'rsa:2048', '-nodes', '-config', 'cert.cnf',
         '-keyout', 'server.key', '-out', 'server.csr'],
        ['x509', '-req', '-in', 'server.csr', '-CA', 'ca.pem', '-CAkey', 'ca.key',
         '-set_serial', '2', '-days', '1', '-extfile', 'cert.cnf', '-extensions', 'server', '-out', 'server.pem'],
    ]
    for args in commands:
        subprocess.run(['openssl', *args], cwd=root, check=True, capture_output=True, timeout=10)
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(root / 'server.pem', root / 'server.key')
    return tls


def archive():
    output = io.BytesIO()
    contents = b'---\nname: tls-fixture\ndescription: Local TLS fixture\n---\nFixture.\n'
    with tarfile.open(fileobj=output, mode='w:gz') as package:
        item = tarfile.TarInfo('fixture-root/tls-fixture/SKILL.md')
        item.size = len(contents)
        package.addfile(item, io.BytesIO(contents))
    return output.getvalue()


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, body, status=200, content_type='application/json'):
        if not isinstance(body, bytes):
            body = json.dumps(body).encode()
        self.send_response(status)
        self.send_header('Content-Type', content_type)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)


@contextlib.contextmanager
def provider(tls):
    observed = []
    tarball = archive()

    class Request(Handler):
        def do_GET(self):
            observed.append(self.path)
            if self.path == LATEST:
                self.reply({'tag_name': 'v0.15.99',
                            'html_url': 'https://github.com/olegpustovit/agentpack/releases/tag/v0.15.99'})
            elif self.path == ORIGIN:
                self.reply({'full_name': 'fixture/soak'})
            elif self.path.startswith('/fixture/') and self.path.endswith('/tar.gz/' + COMMIT):
                self.reply(tarball, content_type='application/gzip')
            else:
                self.reply({}, 404)

        def do_POST(self):
            self.rfile.read(int(self.headers.get('Content-Length', '0')))
            observed.append(self.path)
            if self.path in (AGENT_TOKEN, MCP_TOKEN):
                self.reply({'access_token': jwt(int(time.time()) + 86400), 'refresh_token': 'fixture-rotated',
                            'expires_in': 86400, 'token_type': 'Bearer'})
            elif self.path == PUSH:
                self.reply(b'', 201)
            else:
                self.reply({}, 404)

    class Proxy(Handler):
        def do_CONNECT(self):
            if self.path not in ('api.github.com:443', 'codeload.github.com:443', 'fcm.googleapis.com:443'):
                self.reply({}, 403)
                return
            self.send_response_only(200, 'Connection Established')
            self.end_headers()
            self.connection.settimeout(8)
            try:
                with tls.wrap_socket(self.connection, server_side=True) as secure:
                    Request(secure, self.client_address, self.server)
            except (OSError, ssl.SSLError):
                # The deliberately untrusted-CA probe ends the handshake here.
                pass

    with http.server.ThreadingHTTPServer(('127.0.0.1', 0), Proxy) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            yield f'http://127.0.0.1:{server.server_port}', observed
        finally:
            server.shutdown()
            thread.join()


FAKE_HARNESS = '''import json, sys
if '--version' in sys.argv:
    print('1.2.3')
elif 'acp' not in sys.argv:
    for line in sys.stdin:
        print('terminal:' + line.strip(), flush=True)
else:
    def send(message):
        print(json.dumps({'jsonrpc':'2.0', **message}), flush=True)
    for line in sys.stdin:
        msg = json.loads(line)
        if 'id' not in msg:
            continue
        method = msg['method']
        params = msg.get('params', {})
        result = {}
        if method == 'initialize':
            result = {'protocolVersion':1, 'agentCapabilities':{'loadSession':True}, 'authMethods':[]}
        elif method == 'session/new':
            result = {'sessionId':'tls-fixture-session'}
        elif method == 'session/prompt':
            text = ''.join(part.get('text','') for part in params['prompt'])
            send({'method':'session/update', 'params':{'sessionId':params['sessionId'],
                'update':{'sessionUpdate':'agent_message_chunk','content':{'type':'text','text':'acp:'+text}}}})
            result = {'stopReason':'end_turn'}
        send({'id':msg['id'], 'result':result})
'''


class Scratch:
    def __init__(self, root, candidate, proxy, ca):
        self.root = root
        self.home = root / 'ap'
        self.project = root / 'project'
        user = root / 'user'
        self.install = root / 'install'
        self.binary = self.install / 'ap'
        for directory in (self.home, self.project, user, self.install, root / 'tmp', root / 'stage'):
            directory.mkdir(mode=0o700, parents=True)
        self.candidate = candidate
        self.env = {'HOME': str(user), 'USERPROFILE': str(user), 'PATH': '/usr/bin:/bin:/usr/sbin:/sbin',
                    'LANG': 'en_US.UTF-8', 'SHELL': '/bin/sh', 'TMPDIR': str(root / 'tmp'),
                    'AGENTPACK_HOME': str(self.home), 'AGENTPACK_STAGING_ROOT': str(root / 'stage'),
                    'TS_SOCKET': str(root / 'offline.sock'), 'GIT_CONFIG_GLOBAL': '/dev/null', 'GIT_CONFIG_NOSYSTEM': '1',
                    'HTTPS_PROXY': proxy, 'HTTP_PROXY': proxy, 'NO_PROXY': '127.0.0.1,localhost',
                    'SSL_CERT_FILE': str(ca), 'AGENTPACK_ACTIVE_PROBES': '1',
                    'AGENTPACK_TEST_ORIGINS_INTERVAL_MS': '250', 'AGENTPACK_CATCHUP_SECONDS': '0',
                    'AGENTPACK_AGENT_SYNC_INTERVAL_MS': '1000', 'AGENTPACK_MCP_SYNC_INTERVAL_MS': '1000',
                    'AGENTPACK_CODEX_TOKEN_URL': 'https://api.github.com' + AGENT_TOKEN}
        for key in ('XDG_CONFIG_HOME', 'XDG_CACHE_HOME', 'XDG_DATA_HOME', 'XDG_STATE_HOME', 'XDG_RUNTIME_DIR',
                    'CLAUDE_CONFIG_DIR', 'OPENCODE_CONFIG_DIR', 'OPENCODE_DATA_DIR', 'GH_CONFIG_DIR'):
            self.env[key] = str(user / key)
        (user / '.codex').mkdir(mode=0o700)
        shim = root / 'opencode'
        shim.write_text('#!' + str(Path(sys.executable).resolve()) + '\n' + FAKE_HARNESS)
        shim.chmod(0o700)
        self.env['OPENCODE_PATH'] = str(shim)
        self.env['PATH'] = str(root) + ':' + self.env['PATH']
        (self.project / 'agentpack.toml').write_text('[dependencies]\n')
        (self.project / 'pack.lock').write_text('lockfile_version = 2\n')
        self.children = []
        self.sessions = []
        self.browser = urllib.request.build_opener(urllib.request.ProxyHandler({}),
                         urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()))
        self.prefix = []
        if sys.platform == 'darwin':
            profile = root / 'offline.sb'
            profile.write_text('(version 1)\n(allow default)\n(deny network-outbound)\n'
                               '(allow network-outbound (remote ip "localhost:*"))\n'
                               '(deny process-exec (literal "/usr/sbin/lsof"))\n'
                               '(deny file-read* (subpath "/Library/Tailscale"))\n'
                               f'(deny file-write* (subpath {json.dumps(str(Path.home()))}))\n')
            self.prefix = ['/usr/bin/sandbox-exec', '-f', str(profile)]

    def replace(self, binary):
        pending = self.install / 'ap.new'
        shutil.copy2(binary, pending)
        if binary == self.candidate:
            for name in ('agentpack-libs', 'ui', 'release-manifest.json', 'ui.current'):
                source = binary.parent / name
                if source.is_dir():
                    shutil.copytree(source, self.install / name)
                else:
                    shutil.copy2(source, self.install / name)
        pending.replace(self.binary)

    def run(self, args, **options):
        return subprocess.run([*self.prefix, self.binary, *args], cwd=self.project, env=self.env,
                              timeout=15, **options)

    def spawn(self, label, args, body=None):
        log = self.root / (label + '.log')
        with log.open('wb') as output:
            child = subprocess.Popen([*self.prefix, self.binary, *args], cwd=self.project, env=self.env,
                                      stdin=subprocess.PIPE if body else subprocess.DEVNULL,
                                      stdout=output, stderr=output, start_new_session=True)
        self.children.append((child, log))
        if body:
            child.stdin.write(json.dumps(body).encode())
            child.stdin.close()
        return child

    def record(self, relative):
        try:
            return json.loads((self.home / 'network' / relative).read_bytes())
        except (FileNotFoundError, json.JSONDecodeError):
            return None

    def gateway(self, label):
        child = self.spawn(label, ['gateway', 'serve', '--listen', '127.0.0.1:0'])
        def ready():
            self.check(child)
            record = self.record('node.json')
            if not record:
                return False
            self.origin = 'http://' + record['address']
            try:
                status = self.request('GET', '/api/status')
                return isinstance(status, dict)
            except OSError:
                return False
        until(label, ready)
        return child

    def request(self, method, path, body=None):
        headers = {'Origin': self.origin}
        if body is not None:
            body = body if isinstance(body, bytes) else json.dumps(body).encode()
            headers['Content-Type'] = 'application/json'
        request = urllib.request.Request(self.origin + path, method=method, data=body, headers=headers)
        timeout = 20 if method == 'POST' and path == '/api/sessions' else 5
        with self.browser.open(request, timeout=timeout) as reply:
            data = reply.read()
            if reply.headers.get('Content-Type', '').startswith('application/x-ndjson'):
                return [json.loads(line) for line in data.splitlines()]
            return json.loads(data) if data else None

    def session(self, transport):
        session_id = 'session-' + uuid.uuid4().hex
        input_data = {'id': session_id, 'transport': transport, 'directory': str(self.project),
                      'harness': 'opencode', 'tools': False}
        self.sessions.append(session_id)
        assert self.request('POST', '/api/sessions', input_data)['id'] == session_id
        self.worker(session_id)
        return session_id

    def worker(self, session_id):
        record = until(session_id, lambda: self.record(f'sessions/{session_id}/worker.json'))
        os.kill(record['pid'], 0)
        return record

    def check(self, active):
        if active.poll() is not None:
            log = next(log for child, log in self.children if child is active)
            raise AssertionError(f'process {active.pid} exited with {active.returncode}: {log.read_text()[-2000:]}')
        for _, log in self.children:
            assert b'panicked at' not in log.read_bytes(), f'panic in {log}'

    def stop(self, child):
        if child.poll() is None:
            child.terminate()
            try:
                child.wait(timeout=7)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait(timeout=3)

    def close(self):
        client = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        for session_id in self.sessions:
            record = self.record(f'sessions/{session_id}/worker.json')
            if not record:
                continue
            assert record['id'] == session_id and record['address'].startswith('127.0.0.1:')
            stop = urllib.request.Request('http://' + record['address'] + '/stop', data=b'', method='POST',
                                          headers={'Authorization': 'Bearer ' + record['secret']})
            try:
                client.open(stop, timeout=3).close()
            except OSError:
                pass
        for process, _ in reversed(self.children):
            self.stop(process)
        # A detached worker can miss its record if a start request times out.
        listing = subprocess.check_output(['/bin/ps', '-axo', 'pid=,command='], text=True, timeout=5)
        for line in listing.splitlines():
            pid, command = line.strip().split(maxsplit=1)
            if command.startswith(str(self.binary) + ' '):
                with contextlib.suppress(ProcessLookupError):
                    os.kill(int(pid), signal.SIGTERM)

    def db(self):
        db = sqlite3.connect(self.home / 'state.db', timeout=5)
        # Fixture rows are local. Production DB handles provide this hook to sync triggers.
        db.create_function('replica_batch', 0, lambda: 1)
        return contextlib.closing(db)


def closed_pipes(scratch, expected_failure):
    cases = [('pm', 'unknown'), ('state', 'unknown'), ('claude-acp',), ('hook-exec',), ('mcp-exec',),
             ('mcp-bridge',), ('session-worker',), ('session-signal',), ('retired-entry',)]
    failures = []
    for args in cases:
        reader, writer = os.pipe()
        os.close(reader)
        try:
            code = scratch.run(args, stdin=subprocess.DEVNULL, stdout=writer, stderr=writer).returncode
        finally:
            os.close(writer)
        if code not in (1, 2):
            failures.append((args, code))
    if expected_failure:
        assert any(args[0] == 'pm' and code < 0 for args, code in failures), failures
        print(f'published crash reproduced with closed pipes: {failures}', flush=True)
    else:
        assert not failures, failures
        print('legacy error exits passed with both pipes closed', flush=True)


def seed(scratch):
    with scratch.db() as db, db:
        local, = db.execute('SELECT node_id FROM local_node WHERE id=1').fetchone()
        assert local.startswith('site:') and db.execute('SELECT count(*) FROM registry_peers').fetchone() == (0,)
        db.execute('UPDATE sync_meta SET applying=1 WHERE id=1')
        if not db.execute("SELECT 1 FROM sessions WHERE project_key='github.com/fixture/soak'").fetchone():
            db.execute("INSERT INTO sessions(id,node_id,directory,project_key,transport,ended_at) "
                       "VALUES ('session-fixture-origin',?,?,'github.com/fixture/soak','terminal',1)",
                       (local, str(scratch.project)))
        db.execute("INSERT INTO mesh_settings(key,value) VALUES ('main_node',?) "
                   "ON CONFLICT(key) DO UPDATE SET value=excluded.value", (local,))
        now = dt.datetime.now(dt.timezone.utc)
        auth = {'tokens': {'access_token': jwt(int(time.time()) + 7200), 'refresh_token': 'fixture-old-refresh',
                           'account_id': 'fixture-user'}, 'last_refresh': (now - dt.timedelta(days=8)).isoformat()}
        auth_data = {'data': base64.b64encode(json.dumps(auth).encode()).decode(), 'modified': time.time_ns(),
                     'rev': 1, 'node': local}
        db.execute("INSERT INTO agent_credentials(key,value) VALUES ('codex/auth.json',?)", (json.dumps(auth_data),))
        client = {'client_id': 'fixture', 'token_url': 'https://api.github.com' + MCP_TOKEN}
        token = {'access_token': 'fixture-access', 'refresh_token': 'fixture-mcp-refresh',
                 'expiry': (now - dt.timedelta(seconds=3)).isoformat(),
                 'issued_at': (now - dt.timedelta(hours=1)).isoformat()}
        state = {'status': 'connected', 'generation': 1, 'renewer': local, 'token': token}
        db.execute("INSERT INTO mcp_credentials(id,match,kind,account,client,state,created_node) "
                   "VALUES ('fixture-tls','https://api.github.com/fixture-mcp','oauth',?,?,?,?)",
                   (ACCOUNT['email'], json.dumps(client), json.dumps(state), local))
        db.execute('UPDATE sync_meta SET applying=0 WHERE id=1')


def test_entry_tls(scratch, observed):
    cli = scratch.run(['--definition-root', str(scratch.project), '--no-progress', 'add',
                       'fixture/cli/tls-fixture@' + COMMIT], capture_output=True)
    assert cli.returncode == 0, cli.stderr.decode(errors='replace')
    assert '/fixture/cli/tar.gz/' + COMMIT in observed
    # Keep the verified lock and remove just the scratch cache so the worker must download it.
    shutil.rmtree(scratch.home / 'cache')
    session_id = 'session-' + uuid.uuid4().hex
    path = '/fixture/cli/tar.gz/' + COMMIT
    before = observed.count(path)
    with scratch.db() as db:
        local, = db.execute('SELECT node_id FROM local_node WHERE id=1').fetchone()
    worker = scratch.spawn('worker-tls', ['session-worker'], {
        'transport': 'acp', 'directory': str(scratch.project), 'program': scratch.env['OPENCODE_PATH'],
        'rows': 24, 'columns': 80,
        'session': {'id': session_id, 'directory': str(scratch.project), 'transport': 'acp',
                    'harness': 'opencode', 'mode': 'default', 'tools': False,
                    'started_by': {'kind': 'browser', 'node': local, 'user': ACCOUNT['email'],
                                   'incarnation': 'tls-worker-fixture'}},
    })
    until('Rust worker HTTPS', lambda: observed.count(path) > before or worker.poll() is not None)
    scratch.check(worker)
    assert observed.count(path) > before
    def ready_worker():
        scratch.check(worker)
        for path in (scratch.home / 'network' / 'sessions').glob('*/worker.json'):
            record = scratch.record(f'sessions/{path.parent.name}/worker.json')
            if record and record['pid'] == worker.pid:
                return path.parent.name
        return None
    scratch.sessions.append(until('TLS worker ready', ready_worker))
    print('CLI lock resolution and Rust worker staging completed verified TLS', flush=True)


def history(scratch, session_id, expected):
    return expected in json.dumps(scratch.request('GET', f'/api/sessions/{session_id}/conversation'))


def exchange(scratch, terminal, chat, marker):
    scratch.request('POST', f'/api/sessions/{terminal}/input', (marker + '\n').encode())
    scratch.request('POST', f'/api/sessions/{chat}/conversation/prompt', {'text': marker})
    until('ACP reply', lambda: history(scratch, chat, 'acp:' + marker))
    def terminal_reply():
        value = scratch.request('GET', f'/api/sessions/{terminal}/output')
        for field in ('data', 'output', 'bytes'):
            data = value.get(field)
            if isinstance(data, str):
                if 'terminal:' + marker in data:
                    return True
                with contextlib.suppress(ValueError):
                    if ('terminal:' + marker).encode() in base64.b64decode(data + '=' * (-len(data) % 4)):
                        return True
        return False
    until('terminal reply', terminal_reply)


def lane(root, candidate, old, tls, ca, seconds):
    label = 'mixed' if old else 'fresh'
    with provider(tls) as (proxy, observed):
        scratch = Scratch(root, candidate, proxy, ca)
        with contextlib.ExitStack() as cleanup:
            cleanup.callback(scratch.close)
            if old:
                assert sys.platform == 'darwin', 'legacy soak requires the macOS loopback sandbox'
                scratch.replace(old)
                version = scratch.run(['--version'], check=True, capture_output=True, text=True)
                assert version.stdout.strip() == 'agentpack 0.14.37', version.stdout
                scratch.run(['gateway', 'sharing', 'off'], check=True, capture_output=True)
                prior = scratch.gateway('go')
                scratch.request('POST', '/api/claim', ACCOUNT)
                terminal, chat = scratch.session('terminal'), scratch.session('acp')
                exchange(scratch, terminal, chat, 'before-upgrade')
                pids = [scratch.worker(id)['pid'] for id in (terminal, chat)]
                scratch.stop(prior)
            scratch.replace(candidate)
            if not old:
                closed_pipes(scratch, False)
                scratch.run(['gateway', 'sharing', 'off'], check=True, capture_output=True)
                test_entry_tls(scratch, observed)
            seed(scratch)
            gateway = scratch.gateway('rust')
            start = time.monotonic()
            if not old:
                scratch.request('POST', '/api/claim', ACCOUNT)
            release = scratch.request('GET', '/api/version/latest')
            assert release['version'] == '0.15.99' and LATEST in observed, release
            until('background GitHub origin refresh', lambda: ORIGIN in observed, 20)
            until('background agent OAuth refresh', lambda: AGENT_TOKEN in observed, 20)
            until('background MCP OAuth refresh', lambda: MCP_TOKEN in observed, 20)
            push_key = scratch.request('GET', '/api/push/key')['public_key']
            push_endpoint = 'https://fcm.googleapis.com' + PUSH
            scratch.request('POST', '/api/push/subscription', {'endpoint': push_endpoint,
                            'keys': {'auth': 'AAAAAAAAAAAAAAAAAAAAAA', 'p256dh': push_key}})
            scratch.request('POST', '/api/push/test', {'endpoint': push_endpoint})
            assert PUSH in observed
            if old:
                assert history(scratch, chat, 'acp:before-upgrade')
                exchange(scratch, terminal, chat, 'after-upgrade')
            print(f'{label}: GitHub refresh, release check, both OAuth refresh loops, and push completed TLS', flush=True)
            tick = 0
            while time.monotonic() - start < seconds:
                scratch.check(gateway)
                scratch.request('GET', '/api/status')
                now = time.monotonic()
                if old and now - start >= tick:
                    assert [scratch.worker(id)['pid'] for id in (terminal, chat)] == pids
                    exchange(scratch, terminal, chat, f'soak-{tick}')
                    tick += 60
                time.sleep(min(2, max(0, seconds - (time.monotonic() - start))))
            scratch.check(gateway)
            if old:
                assert [scratch.worker(id)['pid'] for id in (terminal, chat)] == pids
                exchange(scratch, terminal, chat, 'finish')
            with scratch.db() as db:
                assert db.execute('PRAGMA quick_check').fetchall() == [('ok',)]
                assert db.execute('SELECT count(*) FROM registry_peers').fetchone() == (0,)
            print(f'{label}: {time.monotonic() - start:.1f} s, {len(observed)} HTTPS requests, zero panics', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True, type=Path)
    parser.add_argument('--go-binary', type=Path)
    parser.add_argument('--smoke', action='store_true', help='exercise TLS and worker entry points without the soak delay')
    parser.add_argument('--reproduce-legacy', action='store_true', help='prove the old Rust binary aborts on closed output')
    args = parser.parse_args()
    candidate = args.binary.resolve(strict=True)
    old = args.go_binary.resolve(strict=True) if args.go_binary else None
    if not (old or args.smoke or args.reproduce_legacy):
        parser.error('the release soak requires --go-binary for its second lane')
    with tempfile.TemporaryDirectory(prefix='ap-tls-', dir='/tmp') as temp:
        root = Path(temp).resolve()
        tls = certificate(root)
        ca = root / 'ca.pem'
        if args.reproduce_legacy:
            with provider(tls) as (proxy, _):
                scratch = Scratch(root / 'old-rust', candidate, proxy, ca)
                scratch.replace(candidate)
                closed_pipes(scratch, True)
            return
        with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
            modes = (None, old) if old else (None,)
            work = [pool.submit(lane, root / ('mixed' if go else 'fresh'), candidate, go, tls, ca,
                                0 if args.smoke else 900) for go in modes]
            errors = []
            for result in work:
                try:
                    result.result()
                except Exception as error:
                    errors.append(error)
            if errors:
                raise ExceptionGroup('release smoke failed', errors)


if __name__ == '__main__':
    main()
