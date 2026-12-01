package state

import (
	"context"
	"fmt"
	"time"
)

// UIUsageRow is one day's accumulated uses of a control on a route and device.
type UIUsageRow struct {
	Day    string
	ID     string
	Route  string
	Device string
	N      int
}

// RecordUIUsage adds n to each row for today (UTC), creating the day key when missing.
func (s *Store) RecordUIUsage(ctx context.Context, day string, rows []UIUsageRow) error {
	if len(rows) == 0 {
		return nil
	}
	tx, err := s.DB.BeginTx(ctx, nil)
	if err != nil {
		return err
	}
	defer func() { _ = tx.Rollback() }()
	stmt, err := tx.PrepareContext(ctx, `INSERT INTO ui_usage(day, id, route, device, n) VALUES (?, ?, ?, ?, ?)
		ON CONFLICT(day, id, route, device) DO UPDATE SET n = n + excluded.n`)
	if err != nil {
		return err
	}
	defer stmt.Close()
	for _, row := range rows {
		if _, err := stmt.ExecContext(ctx, day, row.ID, row.Route, row.Device, row.N); err != nil {
			return err
		}
	}
	return tx.Commit()
}

// ListUIUsage returns every ui_usage row with day >= since (inclusive, UTC date text).
func (s *Store) ListUIUsage(ctx context.Context, since string) ([]UIUsageRow, error) {
	rows, err := s.Reader.QueryContext(ctx, `SELECT day, id, route, device, n FROM ui_usage WHERE day >= ? ORDER BY id, day`, since)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []UIUsageRow
	for rows.Next() {
		var row UIUsageRow
		if err := rows.Scan(&row.Day, &row.ID, &row.Route, &row.Device, &row.N); err != nil {
			return nil, err
		}
		out = append(out, row)
	}
	return out, rows.Err()
}

// PruneUIUsage deletes rows older than retain days (by UTC calendar day).
func (s *Store) PruneUIUsage(ctx context.Context, now time.Time, retainDays int) (int64, error) {
	if retainDays < 1 {
		return 0, fmt.Errorf("retain days must be positive")
	}
	cutoff := now.UTC().AddDate(0, 0, -retainDays).Format(time.DateOnly)
	result, err := s.DB.ExecContext(ctx, `DELETE FROM ui_usage WHERE day < ?`, cutoff)
	if err != nil {
		return 0, err
	}
	return result.RowsAffected()
}

// UIUsageCutoff returns the UTC date string for the first day still kept in a days-long window.
func UIUsageCutoff(now time.Time, days int) string {
	if days < 1 {
		days = 1
	}
	return now.UTC().AddDate(0, 0, -(days - 1)).Format(time.DateOnly)
}
