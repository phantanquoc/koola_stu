-- Chat với leader bot: người dùng trao đổi, lead đề xuất kế hoạch, người dùng duyệt thì team mới làm.

-- Mỗi hội thoại là một phiên Agent SDK của lead, nối tiếp qua nhiều lượt chat.
CREATE TABLE conversations (
    id          TEXT PRIMARY KEY,
    team        TEXT NOT NULL,
    title       TEXT NOT NULL,
    session_id  TEXT,                -- phiên SDK của lead; NULL đến lượt đầu
    created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX conversations_team ON conversations (team, updated_at DESC);

-- Kế hoạch lead đề xuất. Chỉ bản mới nhất còn chờ duyệt; duyệt xong engine tạo việc và giao lead thực hiện.
CREATE TABLE plans (
    id              TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    version         INTEGER NOT NULL,
    status          TEXT NOT NULL DEFAULT 'proposed',   -- proposed | approved | superseded
    body            TEXT NOT NULL,                      -- JSON, xem conversations.rs
    created_by_run  TEXT REFERENCES runs(id),
    approved_at     TEXT,
    approved_by     TEXT,                               -- user | auto
    execution_run   TEXT REFERENCES runs(id),
    workspace_id    TEXT REFERENCES workspaces(id),
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    UNIQUE (conversation_id, version)
);

ALTER TABLE runs ADD COLUMN conversation_id TEXT REFERENCES conversations(id);
ALTER TABLE runs ADD COLUMN turn TEXT;          -- chat | execute: lượt của lead trong hội thoại
ALTER TABLE runs ADD COLUMN user_message TEXT;  -- đúng câu người dùng gõ, không kèm bối cảnh
CREATE INDEX runs_conversation ON runs (conversation_id, started_at);
