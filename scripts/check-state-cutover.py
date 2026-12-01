#!/usr/bin/env python3
"""Check that the running pre-cutover gateway has pulled its reachable peers."""
import base64
import json
import os
from pathlib import Path
import sqlite3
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
                return json.loads(response.read((4 << 20) + 1))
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
        page = request(peer, since=cursor[0] if cursor else 0, exclude=local.hex())
        if page is None:
            raise ValueError(f"{peer}: gateway stopped answering during the check")
        if page["site_id"] != index["site_id"] or page["schema"] != LEGACY_SCHEMA:
            raise ValueError(f"{peer}: gateway identity changed during the check")
        if page.get("changes") or page.get("transfer"):
            raise ValueError(f"{peer}: reachable peer still has unpulled changes")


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


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, TypeError, sqlite3.Error) as error:
        print(f"State cutover blocked: {error}. Finish syncing or set FORCE=1.", file=sys.stderr)
        sys.exit(1)
