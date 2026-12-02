package state

import (
	"crypto/rand"
	"database/sql"
	"encoding/hex"

	"github.com/mattn/go-sqlite3"
)

const driverName = "agentpack-state"

func init() {
	sql.Register(driverName, &sqlite3.SQLiteDriver{ConnectHook: func(conn *sqlite3.SQLiteConn) error {
		// SQLite transactions and trigger bodies run on the same connection. Rows
		// written by a statement that rolls back disappear with its batch.
		var token string
		conn.RegisterCommitHook(func() int { token = ""; return 0 })
		conn.RegisterRollbackHook(func() { token = "" })
		return conn.RegisterFunc("replica_batch", func() string {
			if token == "" {
				var random [16]byte
				rand.Read(random[:])
				token = hex.EncodeToString(random[:])
			}
			return token
		}, false)
	}})
}
