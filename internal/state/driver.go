package state

import (
	"crypto/rand"
	"database/sql"
	"encoding/hex"

	"github.com/ncruces/go-sqlite3"
	"github.com/ncruces/go-sqlite3/driver"
	"github.com/ncruces/go-sqlite3/ext/fts5"
)

func openStateWriter(dsn string) (*sql.DB, error) {
	return driver.Open(dsn, func(conn *sqlite3.Conn) error {
		if err := fts5.Register(conn); err != nil {
			return err
		}
		// A transaction and its capture triggers share a token until commit or rollback.
		var token string
		conn.CommitHook(func() bool { token = ""; return true })
		conn.RollbackHook(func() { token = "" })
		return conn.CreateFunction("replica_batch", 0, sqlite3.INNOCUOUS, func(ctx sqlite3.Context, _ ...sqlite3.Value) {
			if token == "" {
				var random [16]byte
				rand.Read(random[:])
				token = hex.EncodeToString(random[:])
			}
			ctx.ResultText(token)
		})
	})
}
