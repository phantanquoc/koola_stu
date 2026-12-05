-- Chế độ sửa trực tiếp: việc làm thẳng trong repo của người dùng (không worktree, không nhánh riêng).

-- JSON mảng các file CHƯA theo dõi (không bị ignore) đã có sẵn trong repo lúc duyệt kế hoạch. Chúng là của người dùng:
-- không tính là thay đổi của việc, không đưa vào commit, không bị xoá khi bỏ thay đổi. NULL ở việc chế độ worktree.
ALTER TABLE workspaces ADD COLUMN direct_untracked TEXT;

-- Mỗi project chỉ có một việc sửa trực tiếp còn mở (open hoặc ready): hai việc cùng sửa một thư mục sẽ lẫn thay đổi.
-- Kiểm ở engine cho thông báo rõ; chỉ mục này là chốt chặn cuối khi hai lần duyệt chạy đồng thời.
CREATE UNIQUE INDEX workspaces_one_open_direct ON workspaces (team) WHERE mode = 'direct' AND status IN ('open', 'ready');
