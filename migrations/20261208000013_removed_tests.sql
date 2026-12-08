-- Khai báo test bị xoá/đổi tên có chủ đích của một việc, do lead đưa ra lúc `request_merge`.
-- `removed_tests_json`: mảng JSON `[{"test": "<mã thô>", "reason": "<lý do>"}]`; NULL = không khai báo.
-- `removed_tests_commit`: HEAD lúc khai báo. Cổng chỉ nhận khai báo khi HEAD hiện tại còn đúng bằng mã này (commit mới thì hết hiệu lực).
ALTER TABLE workspaces ADD COLUMN removed_tests_json TEXT;
ALTER TABLE workspaces ADD COLUMN removed_tests_commit TEXT;
