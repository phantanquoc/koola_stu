# Agent Studio

App desktop chạy **một team agent viết code** trên repo của bạn: tech lead chia việc, coder sửa code trong nhánh riêng, tester chạy test, reviewer xem diff, và bạn bấm Merge khi hài lòng. Vỏ app là Tauri 2, lõi Rust chạy ngay trong tiến trình app, giao diện là React trong webview. Dữ liệu lưu SQLite trên máy.

Vòng lặp agent chạy sau trait `AgentRuntime`, hiện có hai adapter:

- `claude-sdk`: tiến trình con `runner-claude/` (TypeScript + Claude Agent SDK), nói chuyện với Rust bằng JSON lines qua stdio.
- `managed-agents`: Claude Managed Agents (beta), Rust gọi thẳng REST + SSE. Vòng lặp và container chạy trên cloud của Anthropic.

Kế hoạch đầy đủ nằm trong doc "Kế hoạch dựng Agent Studio cho team (v2 – backend Rust)".

## Cấu trúc

```
app/
  src/               giao diện React: canvas team (React Flow), Inspector, bảng lượt chạy
  src-tauri/         crate studio-desktop: lệnh Tauri (agent, lượt chạy, cài đặt); event studio-event; API key trong Credential Manager
crates/
  studio-core/       kiểu dùng chung: AgentDef (đọc agents/*.md), RunRequest, RunEvent
  studio-runtime/    trait AgentRuntime + adapter claude-sdk và managed-agents
  studio-engine/     lõi điều phối: SQLite, lượt chạy và lượt con, MCP server cho tool studio.*, hộp thư, chi phí
  studio-workspace/  git repo mỗi team, worktree mỗi agent, commit sau mỗi lượt
  studio-scheduler/  hàng đợi việc trên SQLite
  studio-cli/        lệnh `studio`: `run` (spike một agent) và `team` (chạy qua engine, có giao việc)
runner-claude/       runner TS bọc Claude Agent SDK, có hook chặn lệnh nguy hiểm
agents/              định nghĩa vai: frontmatter (model, effort, tools, runtime) + role prompt
migrations/          schema SQLite (sqlx migrate, chạy tự động khi mở app)
```

## Chuẩn bị (Windows)

- Rust stable với toolchain **MSVC**. Toolchain GNU trên máy này thiếu `dlltool.exe`. Hoặc đặt mặc định một lần bằng `rustup default stable-x86_64-pc-windows-msvc`, hoặc đặt `RUSTUP_TOOLCHAIN=stable-x86_64-pc-windows-msvc` trước mỗi lệnh.
- Node 22+.
- WebView2 (có sẵn trên Windows 10/11).

```sh
cd runner-claude && npm install && npm run build && npm test && cd ..
cd app && npm install && cd ..
cargo test --workspace
```

## Chạy app

```sh
export RUSTUP_TOOLCHAIN=stable-x86_64-pc-windows-msvc
cd app && npm run tauri dev
```

Lần đầu biên dịch mất vài phút. App tạo `studio.db` trong `%APPDATA%\internal.agentstudio.desktop\` và workspace trong `~/AgentStudio/work`.

API key nhập ở nút **Cài đặt**, lưu trong Windows Credential Manager (mục `agent-studio`). Không có key thì runner `claude-sdk` dùng phiên đăng nhập Claude Code trên máy; runtime `managed-agents` luôn cần key. Biến môi trường `ANTHROPIC_API_KEY` vẫn được đọc nếu chưa lưu key trong app.

## Team coding

Mỗi team là một file `teams/<slug>.toml`. Team `coding` mặc định trỏ tới repo mẫu `samples/todo-api`; đổi `repo` sang repo thật của bạn:

```toml
name = "Coding"
lead = "tech-lead"
members = ["coder", "tester", "reviewer"]
repo = "D:/code/du-an-cua-ban"   # tuyệt đối, hoặc tương đối từ thư mục gốc Agent Studio
base_branch = "main"
test_command = "npm test"
max_review_rounds = 3
```

Một yêu cầu đi qua các bước sau:

1. Bạn giao yêu cầu cho `tech-lead` (tab **Chạy** trong app, hoặc `studio team --team coding --prompt "..."`).
2. `tech-lead` đọc repo (chỉ đọc), rồi tạo một **việc**: nhánh `studio/<tên>` và worktree riêng ở `~/AgentStudio/work/.tasks/<team>/<tên>`, nằm ngoài repo của bạn.
3. `coder` sửa code và chạy test trong worktree đó; `tester` chạy test và kiểm hành vi; `reviewer` đọc diff và kết luận DUYỆT hay CẦN SỬA. Lặp tối đa `max_review_rounds` vòng.
4. `tech-lead` gọi `request_merge`: việc chuyển sang "chờ bạn duyệt" ở tab **Việc**, kèm tóm tắt và diff có tô màu.
5. Bạn bấm **Merge**: app merge `--no-ff` vào nhánh gốc ngay trong repo của bạn (phải đang checkout nhánh gốc và không có thay đổi chưa commit), rồi xoá worktree và nhánh việc. Có xung đột thì app huỷ merge và báo file xung đột. App **không push**.
6. Chưa ưng diff: gõ phản hồi vào ô **Yêu cầu sửa thêm** của việc đó. Lead làm tiếp trên đúng nhánh, không tạo việc mới. Từ dòng lệnh: `studio team --team coding --workspace <tên-việc> --prompt "..."`.

Nút **Dừng** ở tab Chạy dừng lượt đang chạy cùng mọi lượt con của nó, và tắt cả cây tiến trình runner. Lượt bị dừng có trạng thái `cancelled`; phần đã sửa trong worktree vẫn được commit lên nhánh việc để bạn xem lại.

Ràng buộc an toàn:

- Vai có quyền sửa file hoặc chạy lệnh (`coder`, `tester`) chỉ chạy được trong worktree của một việc; không bao giờ chạy trong repo chính.
- Không có lượt chạy nào commit vào repo của bạn; chỉ commit trên nhánh việc.
- Mỗi việc tối đa một agent có quyền sửa tại một thời điểm; agent chỉ đọc (reviewer) chạy song song được; nhiều việc chạy song song được.
- Hook của runner chặn `git push/merge/rebase/reset --hard/switch/checkout <nhánh>/branch -D/worktree/remote`, `rm -rf`, `sudo`, `curl | sh`, và mọi lần ghi ra ngoài worktree. Trên Windows chưa có sandbox thật cho Bash.

Duyệt việc từ dòng lệnh:

```sh
cargo run -p studio-cli --bin studio -- ws list --team coding
cargo run -p studio-cli --bin studio -- ws diff <id>
cargo run -p studio-cli --bin studio -- ws merge <id>      # hoặc: ws discard <id>
```

## Team agent: Orchestrator giao việc

Vai khai báo tool `studio.*` trong frontmatter được nhận một token MCP riêng cho mỗi lượt chạy. Lõi Rust chạy một MCP server trên `127.0.0.1` (cổng ngẫu nhiên) và tự thực thi các tool:

| Tool | Việc |
| --- | --- |
| `studio.list_team` | Liệt kê agent khác trong team |
| `studio.assign_task` | Giao việc cho agent khác, trả `run_id` ngay; các việc chạy song song |
| `studio.wait_task` | Chờ các việc đã giao (tối đa 600 giây mỗi lần), việc chưa xong báo `running` |
| `studio.send_message` | Gửi tin vào hộp thư; agent nhận thấy tin ở lượt chạy kế tiếp |
| `studio.read_messages` | Đọc hộp thư của mình |

Giới hạn: chỉ lượt gốc được giao việc (lượt con không giao tiếp được); không giao cho agent đang bận; mỗi lượt con có trần $2. Hiện chỉ runtime `claude-sdk` dùng được tool studio; Managed Agents chạy trên cloud nên không gọi được MCP server trên máy (sẽ làm bằng custom tool).

Chạy cả team không cần mở app (dùng đúng engine như app, lưu vào `.studio/cli.db`):

```sh
cargo run -p studio-cli --bin studio -- team --agent orchestrator --team ai-trending --budget 3 \
  --prompt "Làm bản tin AI trending hôm nay."
```

## Đóng gói bản cài

Runner được đóng gói thành một file chạy độc lập (Node SEA, khoảng 87 MB), nên máy người dùng không cần cài Node. Claude Code (`claude.exe` của Agent SDK, khoảng 422 MB) là file riêng; có hai cách phát hành:

```sh
export RUSTUP_TOOLCHAIN=stable-x86_64-pc-windows-msvc
cd runner-claude && npm run package && cd ..      # → app/src-tauri/binaries/runner-claude-<triple>.exe

cd app
# Bản nhẹ: không kèm claude.exe. Người dùng đặt STUDIO_CLAUDE_EXE trỏ tới claude.exe, hoặc chỉ dùng managed-agents.
npx tauri build --config src-tauri/tauri.release.conf.json
# Bản đầy đủ: kèm claude.exe, cài xong chạy được ngay.
npx tauri build --config src-tauri/tauri.with-claude.conf.json
```

Bản cài nằm ở `target/release/bundle/nsis/`. Chưa ký số: Windows SmartScreen sẽ cảnh báo, và việc chèn runner vào `node.exe` làm chữ ký gốc của Node mất hiệu lực, nên bản phát hành cần ký lại bằng chứng thư của công ty.

## Chạy spike bằng CLI (Giai đoạn 0)

So sánh hai runtime trên cùng một agent và một prompt. Mỗi lượt có trần chi phí riêng (`--budget`, USD):

```sh
cargo run -p studio-cli --bin studio -- agents
cargo run -p studio-cli --bin studio -- run \
  --agent github-researcher \
  --runtime claude-sdk --runtime managed-agents \
  --budget 3 \
  --prompt "Viết báo cáo AI trending hôm nay."
```

Kết quả:

- Báo cáo của mỗi runtime: `work/spike/.worktrees/<agent>-<runtime>/report.md`, đã commit trên nhánh `agent/<agent>-<runtime>`.
- Số đo (token, chi phí, thời gian, số lượt): mỗi lượt một dòng trong `work/spike-results.jsonl`.
- Lần đầu chạy `managed-agents` sẽ tạo một environment và một agent trên tài khoản Anthropic, rồi ghi id vào `.studio/managed-agents.lock.json`. Các lần sau chỉ tạo session; nếu sửa file `.md`, agent được cập nhật chứ không tạo mới.

Chi phí `claude-sdk` là số SDK tự tính theo giá niêm yết. Chi phí `managed-agents` là `list_cost` của session, đã gồm tiền thời gian chạy phiên.

## An toàn ở Giai đoạn 0

- Runner chạy trực tiếp trên máy, chưa có sandbox. Theo kiểu dữ liệu của Agent SDK, sandbox của Claude Code không giữ được lệnh shell trong thư mục trên Windows gốc, nên vai cần Bash nên chạy trên `managed-agents` (hoặc Docker/WSL).
- Hook `PreToolUse` chặn `rm -rf`, `git push --force`, push lên `main/master`, `sudo`, `curl | sh`, và mọi lần ghi ra ngoài worktree.
- `permissionMode: dontAsk`: tool ngoài danh sách của vai bị từ chối, không ai được hỏi.
- Runner không nạp settings Claude Code của người dùng (`settingSources: []`).
- Với Managed Agents, mọi lời gọi tool cần hỏi đều bị từ chối, vì app chưa có cổng duyệt.
