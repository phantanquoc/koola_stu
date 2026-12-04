-- Team coding: mỗi việc (workspace) là một nhánh + worktree riêng, chờ người dùng duyệt merge.

CREATE TABLE workspaces (
    id             TEXT PRIMARY KEY,
    team           TEXT NOT NULL,
    name           TEXT NOT NULL,
    branch         TEXT NOT NULL,
    path           TEXT NOT NULL,
    base_branch    TEXT NOT NULL,
    base_commit    TEXT NOT NULL,
    status         TEXT NOT NULL DEFAULT 'open',   -- open | ready | merged | discarded
    summary        TEXT,
    created_by_run TEXT REFERENCES runs(id),
    merge_commit   TEXT,
    created_at     TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at     TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    UNIQUE (team, name)
);

ALTER TABLE runs ADD COLUMN workspace_id TEXT REFERENCES workspaces(id);
CREATE INDEX runs_workspace ON runs (workspace_id);
