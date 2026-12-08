import hashlib
import json
import sqlite3
import uuid
from contextlib import closing


def operation_id(org_id, policy_type, name):
    request = json.dumps([org_id, policy_type, name], ensure_ascii=False).encode("utf-8")
    return hashlib.sha256(request).hexdigest()


def idempotency_key(path, operation):
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    with closing(sqlite3.connect(path)) as db, db:
        db.execute(
            "CREATE TABLE IF NOT EXISTS pending_posts (operation TEXT PRIMARY KEY, key TEXT NOT NULL)"
        )
        inserted = db.execute(
            "INSERT INTO pending_posts (operation, key) VALUES (?, ?) ON CONFLICT DO NOTHING",
            (operation, str(uuid.uuid4())),
        )
        key, = db.execute(
            "SELECT key FROM pending_posts WHERE operation = ?", (operation,),
        ).fetchone()
        return key, inserted.rowcount == 0


def finish_operation(path, operation, key):
    with closing(sqlite3.connect(path)) as db, db:
        db.execute("DELETE FROM pending_posts WHERE operation = ? AND key = ?", (operation, key))
