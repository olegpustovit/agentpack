package omp

import (
	"bytes"
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"net/http"
	"os"
	"path/filepath"
	"sync"
	"time"

	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
)

// Reads that run the omp CLI are kept this long so the settings page never waits on repeated runs.
const ompReadTTL = 30 * time.Second

// NetworkSettings caches this machine's omp answers and the overlay last written from omp_settings.
type NetworkSettings struct {
	mu         sync.Mutex // held through a settings probe so concurrent readers share one run
	settingsAt time.Time
	version    string
	values     map[string]json.RawMessage
	modelsMu   sync.Mutex // the models probe is slower and must not hold up settings
	modelsAt   time.Time
	models     []json.RawMessage

	overlayMu sync.Mutex
	overlay   []byte // nil until the first write
}

// Register binds the settings endpoints to the gateway's route and JSON handling.
func (c *NetworkSettings) Register(mux interface {
	HandleFunc(string, func(http.ResponseWriter, *http.Request))
}, db, reader *sql.DB, readJSON func(http.ResponseWriter, *http.Request, any) bool, writeJSON func(http.ResponseWriter, any), fail func(http.ResponseWriter, *http.Request, error)) {
	mux.HandleFunc("GET /api/omp/settings", func(w http.ResponseWriter, r *http.Request) {
		shared, err := c.Network(r.Context(), reader)
		if err != nil {
			fail(w, r, err)
			return
		}
		c.mu.Lock()
		if time.Since(c.settingsAt) >= ompReadTTL {
			version, values, err := Settings(context.WithoutCancel(r.Context()))
			if err != nil {
				// The schema and network values stay useful without this machine's values.
				if event := obs.From(r.Context()); event != nil {
					event.Fail(err)
				}
				values = map[string]json.RawMessage{}
			}
			c.settingsAt, c.version, c.values = time.Now(), version, values
		}
		version, values := c.version, c.values
		c.mu.Unlock()
		writeJSON(w, map[string]any{"version": version, "schema": Schema(), "values": values, "network": shared})
	})
	mux.HandleFunc("GET /api/omp/models", func(w http.ResponseWriter, r *http.Request) {
		c.modelsMu.Lock()
		defer c.modelsMu.Unlock()
		if time.Since(c.modelsAt) >= ompReadTTL {
			models, err := Models(context.WithoutCancel(r.Context()))
			if err != nil {
				http.Error(w, err.Error(), http.StatusBadGateway)
				return
			}
			c.modelsAt, c.models = time.Now(), models
		}
		writeJSON(w, map[string]any{"models": c.models})
	})
	mux.HandleFunc("PUT /api/omp/settings/{key}", func(w http.ResponseWriter, r *http.Request) {
		var input struct {
			Value json.RawMessage `json:"value"`
		}
		if !readJSON(w, r, &input) {
			return
		}
		key := r.PathValue("key")
		_, setting := Lookup(key)
		if _, entry := RecordEntry(key); !setting && !entry {
			http.Error(w, "unknown OMP setting", http.StatusBadRequest)
			return
		}
		if err := Validate(r.Context(), key, input.Value); err != nil {
			http.Error(w, err.Error(), http.StatusBadRequest)
			return
		}
		var value bytes.Buffer
		if err := json.Compact(&value, input.Value); err != nil {
			http.Error(w, "invalid value", http.StatusBadRequest)
			return
		}
		_, err := db.ExecContext(r.Context(), "INSERT INTO omp_settings(key,value) VALUES (?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", key, value.String())
		c.respondNetwork(w, r, reader, writeJSON, err)
	})
	mux.HandleFunc("DELETE /api/omp/settings/{key}", func(w http.ResponseWriter, r *http.Request) {
		// Resetting a record resets its entries too.
		key := r.PathValue("key")
		_, err := db.ExecContext(r.Context(), "DELETE FROM omp_settings WHERE key=? OR substr(key,1,?)=?", key, len(key)+1, key+".")
		c.respondNetwork(w, r, reader, writeJSON, err)
	})
}

// respondNetwork applies a change to this machine's overlay at once and answers with the network rows.
func (c *NetworkSettings) respondNetwork(w http.ResponseWriter, r *http.Request, reader *sql.DB, writeJSON func(http.ResponseWriter, any), err error) {
	if err == nil {
		err = c.WriteOverlay(r.Context(), reader)
	}
	var shared map[string]json.RawMessage
	if err == nil {
		shared, err = c.Network(r.Context(), reader)
	}
	if err != nil {
		http.Error(w, err.Error(), http.StatusInternalServerError)
		return
	}
	writeJSON(w, map[string]any{"network": shared})
}

func (c *NetworkSettings) Network(ctx context.Context, reader *sql.DB) (map[string]json.RawMessage, error) {
	rows, err := reader.QueryContext(ctx, "SELECT key,value FROM omp_settings")
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	network := map[string]json.RawMessage{}
	for rows.Next() {
		var key, value string
		if err := rows.Scan(&key, &value); err != nil {
			return nil, err
		}
		if json.Valid([]byte(value)) {
			network[key] = json.RawMessage(value)
		}
	}
	return network, rows.Err()
}

// Run keeps the overlay that every OMP launch reads in step with replicated rows.
func (c *NetworkSettings) Run(ctx context.Context, reader *sql.DB, interval time.Duration) {
	ticker := time.NewTicker(interval)
	defer ticker.Stop()
	for {
		if err := c.WriteOverlay(ctx, reader); err != nil && ctx.Err() == nil {
			_, event := obs.Start(ctx, "omp.settings", "write overlay")
			event.Fail(err)
			event.End()
		}
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
		}
	}
}

// WriteOverlay atomically replaces the overlay file; an empty table removes it.
func (c *NetworkSettings) WriteOverlay(ctx context.Context, reader *sql.DB) error {
	network, err := c.Network(ctx, reader)
	if err != nil {
		return err
	}
	data := []byte{}
	if len(network) > 0 {
		if data, err = RenderOverlay(network); err != nil {
			return err
		}
	}
	c.overlayMu.Lock()
	defer c.overlayMu.Unlock()
	if c.overlay != nil && bytes.Equal(c.overlay, data) {
		return nil
	}
	path, err := OverlayPath()
	if err != nil {
		return err
	}
	if len(data) == 0 {
		if err := os.Remove(path); err != nil && !errors.Is(err, os.ErrNotExist) {
			return err
		}
	} else {
		if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
			return err
		}
		if err := paths.WriteAtomic(path, data, 0o600); err != nil {
			return err
		}
	}
	c.overlay = data
	return nil
}
