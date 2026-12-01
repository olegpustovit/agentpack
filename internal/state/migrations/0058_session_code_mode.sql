-- crsql-alter: sessions
ALTER TABLE sessions ADD COLUMN code_mode INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sessions ADD COLUMN replace_shell INTEGER NOT NULL DEFAULT 0;
