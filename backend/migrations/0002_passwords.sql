CREATE TABLE passwords (
    user_id TEXT PRIMARY KEY REFERENCES users(id),
    hash TEXT NOT NULL
);
