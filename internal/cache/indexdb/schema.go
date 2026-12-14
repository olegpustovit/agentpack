package indexdb

const schema = `CREATE TABLE IF NOT EXISTS cache_entries(cache_key TEXT PRIMARY KEY,body BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS aliases(alias TEXT PRIMARY KEY,cache_key TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS github_metadata(bucket BLOB NOT NULL,key BLOB NOT NULL,body BLOB NOT NULL,PRIMARY KEY(bucket,key));`
