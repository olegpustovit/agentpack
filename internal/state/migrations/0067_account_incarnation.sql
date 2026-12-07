ALTER TABLE users ADD COLUMN incarnation TEXT NOT NULL DEFAULT '';
CREATE UNIQUE INDEX users_incarnation ON users(incarnation) WHERE incarnation<>'';

CREATE TRIGGER users_incarnation_immutable BEFORE UPDATE OF incarnation ON users
WHEN OLD.incarnation<>'' AND NEW.incarnation<>OLD.incarnation
 AND (SELECT applying=0 FROM sync_meta WHERE id=1)
BEGIN
    SELECT RAISE(ABORT, 'account incarnation is immutable');
END;
