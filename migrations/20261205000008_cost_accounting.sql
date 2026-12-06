-- Chi phí theo từng lượt của lead.
--
-- `total_cost_usd` của SDK là TÍCH LUỸ theo phiên và đi tiếp qua `resume`, nên lượt thứ n của một hội thoại trước đây
-- lưu tổng cả phiên chứ không phải chi phí của riêng lượt đó. Từ nay:
--   session_id        phiên SDK của lượt chạy (chỉ lượt lead trong hội thoại chạy bằng runtime báo tổng tích luỹ, tức claude-sdk;
--                     lượt con, lượt không phiên và runtime khác như managed-agents, vốn báo chi phí riêng từng session, thì NULL)
--   session_cost_usd  tổng tích luỹ của phiên mà SDK báo khi lượt chạy kết thúc (NULL nếu không biết, ví dụ bị tắt cứng)
--   cost_usd          chi phí CỦA RIÊNG lượt = session_cost_usd trừ session_cost_usd của lượt trước đó cùng phiên
ALTER TABLE runs ADD COLUMN session_id TEXT;
ALTER TABLE runs ADD COLUMN session_cost_usd REAL;
CREATE INDEX runs_session ON runs (session_id, started_at);

-- Điền lại lịch sử. Lượt claude-sdk cũ trong hội thoại đang lưu tổng tích luỹ trong cost_usd (runtime khác giữ nguyên).
-- Giới hạn của cách suy luận: mọi lượt của một hội thoại được gán `conversations.session_id` HIỆN TẠI. Engine chỉ đổi
-- session_id của hội thoại khi hội thoại chưa có lượt nào xong (`next_session`), mà lượt lỗi hoặc bị dừng trước đây không
-- lưu chi phí (cost_usd NULL, không được điền lại ở đây), nên mọi lượt có chi phí đều thuộc đúng phiên hiện tại.
UPDATE runs
SET session_cost_usd = cost_usd,
    session_id = (SELECT c.session_id FROM conversations c WHERE c.id = runs.conversation_id)
WHERE conversation_id IS NOT NULL AND cost_usd IS NOT NULL AND runtime = 'claude-sdk';

-- cost_usd = chênh lệch so với lượt trước (cùng hội thoại, có chi phí; xếp theo started_at rồi rowid).
-- Chênh lệch âm (phiên bị đặt lại) hoặc không có lượt trước: giữ nguyên tổng. Chỉ đọc session_cost_usd nên không
-- phụ thuộc thứ tự cập nhật.
UPDATE runs
SET cost_usd = CASE
    WHEN prev.cost IS NULL OR runs.session_cost_usd < prev.cost THEN runs.session_cost_usd
    ELSE runs.session_cost_usd - prev.cost
END
FROM (
    SELECT r.rowid AS rid,
           (SELECT p.session_cost_usd FROM runs p
             WHERE p.conversation_id = r.conversation_id
               AND p.session_cost_usd IS NOT NULL
               AND (p.started_at < r.started_at OR (p.started_at = r.started_at AND p.rowid < r.rowid))
             ORDER BY p.started_at DESC, p.rowid DESC LIMIT 1) AS cost
    FROM runs r
    WHERE r.session_cost_usd IS NOT NULL
) AS prev
WHERE runs.rowid = prev.rid;

-- Mỗi hội thoại chỉ có một lượt lead đang chạy tại một thời điểm. Việc kiểm "đang rảnh" rồi mới ghi dòng lượt chạy không
-- nguyên tử; chỉ mục này làm chốt chặn cuối (engine báo "lead đang làm trong hội thoại này"). Lượt còn 'running' sót lại sau
-- khi app tắt giữa chừng không thể tiếp tục: đánh dấu lỗi trước (đúng như engine làm khi mở app), nếu không chỉ mục không tạo được.
UPDATE runs SET status = 'error', error = 'app đã đóng khi đang chạy' WHERE status = 'running';
CREATE UNIQUE INDEX runs_one_running_turn ON runs (conversation_id) WHERE conversation_id IS NOT NULL AND status = 'running';
