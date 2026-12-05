-- Vòng đời việc: chế độ làm việc, xung đột khi cập nhật, dọn dẹp sau merge, kết quả test/review có dấu vân tay mã.

-- worktree: nhánh + worktree riêng (mặc định); direct: sửa thẳng trong repo chính (chế độ sửa trực tiếp).
ALTER TABLE workspaces ADD COLUMN mode TEXT NOT NULL DEFAULT 'worktree';
-- JSON mảng đường dẫn đang xung đột sau khi cập nhật từ nhánh gốc; NULL khi không có xung đột.
ALTER TABLE workspaces ADD COLUMN conflict_files TEXT;
-- 1 khi việc đã merge hoặc huỷ nhưng worktree/nhánh chưa dọn xong (dọn lại được từ app).
ALTER TABLE workspaces ADD COLUMN cleanup_pending INTEGER NOT NULL DEFAULT 0;

-- Lượt của lead được mở riêng cho một việc (thực hiện kế hoạch, kiểm lại sau cập nhật, gỡ xung đột, làm tiếp).
-- Lượt con của lead đã có workspace_id; cột này nối chính lượt lead với việc.
ALTER TABLE runs ADD COLUMN lead_workspace_id TEXT REFERENCES workspaces(id);
CREATE INDEX runs_lead_workspace ON runs (lead_workspace_id);

-- Kết luận có cấu trúc của tester (test) và reviewer (review). `tree` là dấu vân tay của mã mà kết luận áp dụng.
CREATE TABLE verdicts (
    id           TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    kind         TEXT NOT NULL,                 -- test | review
    passed       INTEGER NOT NULL,
    summary      TEXT NOT NULL,
    command      TEXT,
    agent        TEXT NOT NULL,
    run_id       TEXT,
    tree         TEXT NOT NULL,
    created_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX verdicts_workspace ON verdicts (workspace_id, kind, created_at);
