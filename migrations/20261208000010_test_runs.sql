-- Engine tự chạy test: mỗi lần chạy một dòng. `baseline` = chạy trên commit gốc của việc (kết quả được dùng lại cho mọi việc
-- cùng project/commit/lệnh), `head` = chạy trên HEAD của việc rồi so với baseline: lỗi có sẵn từ trước không chặn merge.
CREATE TABLE test_runs (
    id                TEXT PRIMARY KEY,
    project           TEXT NOT NULL,
    workspace_id      TEXT REFERENCES workspaces(id),   -- NULL với baseline chạy trong worktree tạm
    commit_sha        TEXT NOT NULL,
    command           TEXT NOT NULL,
    kind              TEXT NOT NULL,                    -- baseline | head
    status            TEXT NOT NULL,                    -- running | passed | failed | error | cancelled
    exit_code         INTEGER,
    report_format     TEXT,                             -- jest-json | junit | exit-code
    tests_json        TEXT,                             -- {"<file>::<tên test>": "passed|failed|skipped"}
    new_failures_json TEXT,                             -- chỉ head: test hỏng mà baseline không hỏng
    missing_json      TEXT,                             -- chỉ head: test qua ở baseline mà head không còn
    output_tail       TEXT,                             -- 2000 ký tự cuối của stdout + stderr
    started_at        TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    finished_at       TEXT
);
CREATE INDEX test_runs_baseline ON test_runs (project, commit_sha, command, kind);
CREATE INDEX test_runs_workspace ON test_runs (workspace_id, kind, started_at);
