#!/usr/bin/env python3
"""Check that the running pre-cutover gateway has pulled its reachable peers."""
import base64
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import urllib.error
import urllib.parse
import urllib.request

LEGACY_SCHEMA = 1750902445


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def gateway_request(record):
    host, _, port = record["address"].rpartition(":")
    if host != "127.0.0.1" or not port.isdecimal() or len(record["secret"]) != 64:
        raise ValueError("invalid local gateway record")
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())

    def request(peer, **query):
        url = f"http://{record['address']}/api/sync/changes?"
        url += urllib.parse.urlencode(dict(query, node=peer, schema=LEGACY_SCHEMA))
        req = urllib.request.Request(url, headers={"Authorization": "Bearer " + record["secret"]})
        try:
            with opener.open(req, timeout=15) as response:
                body = response.read((4 << 20) + 1)
                if len(body) > 4 << 20:
                    raise ValueError(f"{peer}: replication check response exceeds the page limit")
                return json.loads(body)
        except urllib.error.HTTPError as error:
            body = error.read(2048).decode(errors="replace").strip()
            offline = (
                error.code == 502 and body.startswith("remote node connection failed;")
                or error.code == 503 and body == "node is unavailable or not allowed"
            )
            if offline:
                return None
            raise ValueError(f"{peer}: replication check returned HTTP {error.code}") from error

    return request


def check(db, request, peers):
    if db.execute("SELECT EXISTS(SELECT 1 FROM sync_deferred)").fetchone()[0]:
        raise ValueError("deferred archive changes still need to apply")
    local, = db.execute("SELECT site_id FROM crsql_site_id WHERE ordinal=0").fetchone()
    reachable = []
    for peer in peers:
        index = request(peer)
        if index is None:
            continue
        site = base64.b64decode(index["site_id"], validate=True)
        if len(site) != 16 or site == local or index["schema"] != LEGACY_SCHEMA:
            raise ValueError(f"{peer}: invalid legacy replication identity")
        cursor = db.execute(
            "SELECT version FROM crsql_tracked_peers WHERE site_id=? AND event=0 AND tag=0",
            (site,),
        ).fetchone()
        since = cursor[0] if cursor else 0
        page = request(peer, since=since, exclude=local.hex())
        if page is None:
            raise ValueError(f"{peer}: gateway stopped answering during the check")
        if page["site_id"] != index["site_id"] or page["schema"] != LEGACY_SCHEMA:
            raise ValueError(f"{peer}: gateway identity changed during the check")
        if page.get("transfer"):
            raise ValueError(f"{peer}: reachable peer still has unpulled changes")
        if not isinstance(page.get("changes"), list) or type(page.get("next")) is not int or page["next"] < since:
            raise ValueError(f"{peer}: invalid legacy replication page")
        if page["changes"]:
            raise ValueError(f"{peer}: reachable peer still has unpulled changes")
        reachable.append(peer)
    # The legacy controller has now observed the reachable machines' last
    # published session rows. A live row is enough to block; it can belong
    # to a worker that survives a clean gateway stop.
    active = db.execute(
        """SELECT node_id FROM sessions
           WHERE ended_at=0 AND archived_at=0 AND
           (node_id=(SELECT node_id FROM local_node WHERE id=1) OR node_id IN (SELECT value FROM json_each(?)))
           LIMIT 1""",
        (json.dumps(reachable),),
    ).fetchone()
    if active:
        raise ValueError(f"{active[0]}: a legacy session is still running")


def check_workers():
    # The worker may have started before it writes a sessions row or endpoint.
    processes = subprocess.run(
        ["ps", "-x", "-ww", "-o", "command="], check=True, stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL, text=True, errors="replace", timeout=10,
    ).stdout
    if any(line.rstrip().endswith(" session-worker") for line in processes.splitlines()):
        raise ValueError("the controller still has a legacy session worker process")


def main():
    home = Path(
        os.environ.get("AGENTPACK_HOME")
        or Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local/share") / "agentpack"
    )
    path = home / "state.db"
    if not path.exists():
        return
    with sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True) as db:
        if not db.execute("SELECT 1 FROM sqlite_schema WHERE name='crsql_site_id'").fetchone():
            return
        check_workers()
        peers = [
            row[0] for row in db.execute(
                "SELECT node_id FROM registry_peers WHERE mesh=1 AND removed=0 ORDER BY node_id"
            )
        ]
        request = None
        if peers:
            record = json.loads((home / "network/node.json").read_text())
            request = gateway_request(record)
        check(db, request, peers)
        print("legacy")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, TypeError, sqlite3.Error, subprocess.SubprocessError) as error:
        print(f"State cutover blocked: {error}. Stop legacy workers, finish syncing, or set FORCE=1.", file=sys.stderr)
        sys.exit(1)
