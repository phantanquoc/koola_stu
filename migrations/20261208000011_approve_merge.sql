-- Duyệt kế hoạch nguyên tử và merge gộp (squash): trạng thái `approving`, lỗi duyệt, lúc worktree chuẩn bị xong, tiêu đề commit.

-- Lý do duyệt thất bại (chuẩn bị worktree, test baseline, mở lượt lead...); NULL khi chưa có lỗi hoặc đã duyệt xong.
ALTER TABLE plans ADD COLUMN approve_error TEXT;

-- Lúc copy_files và setup_command của worktree chạy xong êm; NULL = chưa chuẩn bị xong (duyệt lại sẽ chuẩn bị lại).
ALTER TABLE workspaces ADD COLUMN prepared_at TEXT;
-- Việc đã có từ trước coi như đã chuẩn bị: không chạy lại setup.
UPDATE workspaces SET prepared_at = updated_at WHERE prepared_at IS NULL;

-- Tiêu đề commit do lead đặt khi request_merge (một dòng, tối đa 100 ký tự); NULL thì dùng tiêu đề kế hoạch.
ALTER TABLE workspaces ADD COLUMN commit_title TEXT;
