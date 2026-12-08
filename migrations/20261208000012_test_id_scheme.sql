-- Phiên bản cách đặt mã test và lý do chặn của lần chạy test.

-- Cách đặt mã test và định dạng `tests_json`: 1 = mã thô → trạng thái (cũ); 3 = mã thô → {status, norm, seq} (tên đã chuẩn hoá các token
-- đổi theo từng lần chạy như ObjectId, UUID, thời gian... và thứ tự báo cáo, để ghép hai bước). Dòng cũ không so được nên không được dùng lại
-- (xem `cached_baseline`, `start_head_run`, `latest_test_run`): chạy lại.
ALTER TABLE test_runs ADD COLUMN id_scheme INTEGER NOT NULL DEFAULT 1;

-- Lý do cụ thể khi lần chạy HEAD bị chặn chỉ vì mã thoát (không có test mới hỏng hay bị mất); NULL = không thuộc loại này
-- (qua, hoặc bị chặn vì test mới hỏng/bị mất, hoặc dòng ghi trước migration này).
ALTER TABLE test_runs ADD COLUMN block_reason TEXT;
