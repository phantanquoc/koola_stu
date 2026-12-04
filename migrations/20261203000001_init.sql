-- Agent Studio desktop: schema SQLite, một file trên mỗi máy.
-- id là UUID dạng chữ; thời điểm là chuỗi ISO 8601 UTC, riêng jobs.run_at là mili-giây Unix để so sánh nhanh.

CREATE TABLE teams (
    id          TEXT PRIMARY KEY,
    slug        TEXT NOT NULL UNIQUE,
    name        TEXT NOT NULL,
    repo_path   TEXT NOT NULL,
    monthly_budget_usd REAL,
    created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

-- Mỗi lượt chạy của một agent.
CREATE TABLE runs (
    id            TEXT PRIMARY KEY,
    team          TEXT NOT NULL,
    agent         TEXT NOT NULL,
    runtime       TEXT NOT NULL,              -- claude-sdk | managed-agents
    model         TEXT NOT NULL,
    prompt        TEXT NOT NULL,
    status        TEXT NOT NULL DEFAULT 'running', -- running | done | error
    result        TEXT,
    error         TEXT,
    num_turns     INTEGER,
    input_tokens  INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    cache_read_input_tokens     INTEGER NOT NULL DEFAULT 0,
    cache_creation_input_tokens INTEGER NOT NULL DEFAULT 0,
    cost_usd      REAL,
    commit_sha    TEXT,
    worktree      TEXT NOT NULL,
    started_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    finished_at   TEXT
);
CREATE INDEX runs_started ON runs (started_at DESC);

-- Toàn bộ sự kiện của một lượt chạy (JSON), để xem lại và tính lại chi phí.
CREATE TABLE run_events (
    run_id     TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    seq        INTEGER NOT NULL,
    type       TEXT NOT NULL,
    payload    TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (run_id, seq)
);

-- Hộp thư giữa các agent. Tin quá hạn mà chưa giao thì bên gửi đi tiếp.
CREATE TABLE messages (
    id           TEXT PRIMARY KEY,
    team         TEXT NOT NULL,
    from_agent   TEXT NOT NULL,
    to_agent     TEXT NOT NULL,
    body         TEXT NOT NULL,
    created_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    expires_at   TEXT,
    delivered_at TEXT
);
CREATE INDEX messages_inbox ON messages (team, to_agent) WHERE delivered_at IS NULL;

-- Kết quả cuối có phiên bản.
CREATE TABLE artifacts (
    id         TEXT PRIMARY KEY,
    team       TEXT NOT NULL,
    name       TEXT NOT NULL,
    version    INTEGER NOT NULL,
    path       TEXT NOT NULL,
    run_id     TEXT REFERENCES runs(id),
    commit_sha TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    UNIQUE (team, name, version)
);

-- Hàng đợi việc và lịch chạy.
CREATE TABLE jobs (
    id        TEXT PRIMARY KEY,
    kind      TEXT NOT NULL,
    payload   TEXT NOT NULL DEFAULT '{}',
    run_at    INTEGER NOT NULL,              -- mili-giây Unix
    cron      TEXT,
    locked_at INTEGER,
    done_at   INTEGER,
    attempts  INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX jobs_due ON jobs (run_at) WHERE done_at IS NULL AND locked_at IS NULL;
