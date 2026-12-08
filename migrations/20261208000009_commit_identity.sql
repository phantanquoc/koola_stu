-- Danh tính theo commit: kết luận review gắn với mã commit chứ không còn dấu vân tay của nội dung.
-- Chế độ sửa trực tiếp bị gỡ: việc cũ còn mở chỉ còn là lịch sử.

-- HEAD của worktree lúc lượt chạy bắt đầu; NULL ở lượt không có việc và ở lượt cũ.
ALTER TABLE runs ADD COLUMN head_at_start TEXT;

-- Mã commit mà kết luận áp dụng; NULL ở kết luận cũ (không bao giờ tính là còn hiệu lực).
ALTER TABLE verdicts ADD COLUMN commit_sha TEXT;

-- Việc sửa trực tiếp còn mở hoặc chờ merge: chuyển thành đã huỷ để làm lịch sử. KHÔNG đụng tới file nào trong repo của người dùng
-- và không đánh dấu cần dọn (`cleanup_pending` giữ nguyên): `path` của việc này là repo của họ.
UPDATE workspaces
SET status = 'discarded',
    summary = CASE
        WHEN summary IS NULL OR trim(summary) = '' THEN 'Chế độ sửa trực tiếp đã bị gỡ: việc này chỉ còn là lịch sử; thay đổi (nếu có) vẫn nằm trong repo của bạn, hãy tự xem và xử lý.'
        ELSE summary || char(10) || char(10) || 'Chế độ sửa trực tiếp đã bị gỡ: việc này chỉ còn là lịch sử; thay đổi (nếu có) vẫn nằm trong repo của bạn, hãy tự xem và xử lý.'
    END,
    updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
WHERE mode = 'direct' AND status IN ('open', 'ready');
