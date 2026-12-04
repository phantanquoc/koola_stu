-- Tách project và team: team là mẫu dùng chung (teams/<slug>.toml), project gắn nhiều team (projects/<slug>.toml).
-- Cột `team` của runs, workspaces, conversations, messages giữ nguyên tên nhưng từ nay chứa MÃ PROJECT.
-- Cột mới `team_template` ghi mã team mẫu đang làm việc; NULL (dữ liệu cũ) nghĩa là team mặc định của project,
-- engine tự điền lại khi mở app.
ALTER TABLE conversations ADD COLUMN team_template TEXT;
ALTER TABLE runs ADD COLUMN team_template TEXT;
ALTER TABLE workspaces ADD COLUMN team_template TEXT;
