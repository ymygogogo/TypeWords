CREATE TABLE users (id TEXT PRIMARY KEY, name TEXT UNIQUE NOT NULL);
CREATE TABLE credentials (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id),
    credential TEXT NOT NULL
);
CREATE INDEX credentials_user ON credentials (user_id);
CREATE TABLE sessions (
    token TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id),
    expires INTEGER NOT NULL
);
CREATE INDEX sessions_user ON sessions (user_id);
CREATE TABLE codes (
    token TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('invite', 'device', 'recovery', 'wechat')),
    user_id TEXT REFERENCES users(id),
    expires INTEGER NOT NULL
);
CREATE TABLE snapshots (
    user_id TEXT PRIMARY KEY REFERENCES users(id),
    revision INTEGER NOT NULL CHECK (revision > 0),
    payload TEXT NOT NULL
);
CREATE TABLE wechat_identities (
    app_id TEXT NOT NULL,
    open_id TEXT NOT NULL,
    user_id TEXT NOT NULL REFERENCES users(id),
    PRIMARY KEY (app_id, open_id),
    UNIQUE (app_id, user_id)
);
