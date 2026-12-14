#include "sqlite3.c"

static int ap_busy(void *arg, int count) {
    sqlite3 *db = arg;
    if (db->xProgress(db->pProgressArg)) return 0;
    return sqliteDefaultBusyCallback(db, count);
}

/* Keep PRAGMA busy_timeout and SQLite's normal backoff, checking cancellation
 * between attempts. A busy_timeout pragma may replace this callback. */
void ap_sqlite_interruptible_busy(sqlite3 *db) {
    if (db->busyTimeout > 0) db->busyHandler.xBusyHandler = ap_busy;
}
