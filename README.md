# KOOLA_Studio

App desktop chạy **team agent** trên project của bạn: tech lead chia việc, coder sửa code trong nhánh riêng, tester chạy test, reviewer xem diff, và bạn bấm Merge khi hài lòng. Team báo cáo (tra cứu, viết bản tin) cũng chạy được, kể cả khi project không có repo.

Tên cũ là Agent Studio; app chỉ đổi tên hiển thị. Mã định danh `internal.agentstudio.desktop`, mục API key `agent-studio`, biến `STUDIO_*`, thư mục `~/AgentStudio/work` và tên crate giữ nguyên, nên dữ liệu và API key cũ dùng tiếp được. Vỏ app là Tauri 2, lõi Rust chạy ngay trong tiến trình app, giao diện là React trong webview. Dữ liệu lưu SQLite trên máy.

Vòng lặp agent chạy sau trait `AgentRuntime`, hiện có hai adapter:

- `claude-sdk`: tiến trình con `runner-claude/` (TypeScript + Claude Agent SDK), nói chuyện với Rust bằng JSON lines qua stdio: runner ghi dòng bắt tay `{"type":"ready","protocol":2}` ngay khi chạy (hằng `PROTOCOL_VERSION` ở hai phía; Rust không chuyển tiếp dòng này); không thấy dòng đó trong 15 giây (runner cũ vốn đợi stdin đóng) hoặc sai phiên bản thì Rust tắt cây tiến trình và báo lỗi "runner không đúng phiên bản giao thức…" thay vì treo. Sau đó Rust ghi `RunRequest` thành MỘT dòng vào stdin và GIỮ stdin mở, runner ghi `RunEvent` ra stdout (mỗi dòng một JSON). Các dòng sau trên stdin là lệnh điều khiển: `{"type":"cancel"}` bảo runner dừng nhẹ (interrupt SDK) và trả sự kiện `error` kèm chi phí; stdin đóng trước khi có kết quả (Rust chết hoặc bỏ lượt chạy) cũng được hiểu là dừng. Xong lượt, Rust đóng stdin. Dòng điều khiển sai dạng bị runner bỏ qua (ghi chú ra stderr). Sự kiện `error` có thể mang thêm `cost_usd`, `usage`, `num_turns`, `subtype` (tuỳ chọn; runner cũ và Managed Agents không có).
- `managed-agents`: Claude Managed Agents (beta), Rust gọi thẳng REST + SSE. Vòng lặp và container chạy trên cloud của Anthropic.

Kế hoạch đầy đủ nằm trong doc "Kế hoạch dựng KOOLA_Studio cho team (v2 – backend Rust)".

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

API key nhập ở mục **Chung** trong **Cài đặt** (nút ở đáy thanh bên trái), lưu trong Windows Credential Manager (mục `agent-studio`). Không có key thì runner `claude-sdk` dùng phiên đăng nhập Claude Code trên máy; runtime `managed-agents` luôn cần key. Biến môi trường `ANTHROPIC_API_KEY` vẫn được đọc nếu chưa lưu key trong app.

## Project và team

Hai khái niệm tách riêng:

- **Team** là mẫu dùng chung, lưu ở `teams/<mã>.toml`: ai là lead, ai là thành viên, loại team. Mẫu được đóng sẵn trong bản cài. Sửa mẫu trong **Cài đặt > Team** (xem mục "Tuỳ chỉnh team và vai" bên dưới).
- **Project** là nơi làm việc, lưu ở `projects/<mã>.toml`: repo (có thể không có), nhánh gốc, lệnh test, nấc tự động và danh sách team được gắn. Một project gắn được nhiều team.

Nơi lưu project:
- Bản dev: thư mục `projects/` trong repo này (đổi bằng `STUDIO_PROJECTS_DIR`).
- Bản cài: thư mục `projects/` trong thư mục dữ liệu của app, nên cài lại không làm mất.

Team có hai loại (`kind`):
- `code`: làm việc trên repo của project, mỗi việc một nhánh và worktree riêng. Cần project có repo.
- `report`: ghi kết quả vào thư mục `work/<project>` do app quản lý. Chỉ ĐỌC được repo của project (nếu có). Mọi lần ghi ra ngoài thư mục đó bị hook chặn.

Mẫu team (`teams/coding.toml`):

```toml
name = "Coding"
lead = "tech-lead"
members = ["coder", "tester", "reviewer"]
kind = "code"            # hoặc "report"
max_review_rounds = 3
```

Project (`projects/coding.toml`):

```toml
name = "todo-api (mẫu)"
repo = "samples/todo-api"   # tuyệt đối, hoặc tương đối từ thư mục gốc KOOLA_Studio; bỏ đi nếu không có repo
base_branch = "main"
test_command = "npm test"
autonomy = 1
setup_command = "npm ci"    # chạy một lần trong worktree mới của mỗi việc
copy_files = [".env"]       # file ngoài git, chép từ repo chính sang worktree
teams = ["coding"]          # tên file trong teams/; team đầu tiên là mặc định
```

App kiểm tra khi lưu project:
- có ít nhất một team, không trùng, và team phải tồn tại;
- team `code` cần project có repo;
- mã project mới không được trùng một thư mục đã có trong `work/`.

## Tuỳ chỉnh team và vai

Bấm **Cài đặt** ở đáy thanh bên trái để mở màn hình cài đặt (Esc để đóng) với bốn mục:

- **Chung**: API key và cách runner claude-sdk xác thực.
- **Team**: tạo, sửa, nhân bản team. Team gồm một lead và các thành viên chọn từ danh sách vai; loại `code` (làm trong worktree rồi merge) hoặc `báo cáo`. Team code cần lead không có quyền sửa file và ít nhất một thành viên viết code. Từ tab Team ở cột phải, nút **Sửa team này** mở thẳng team đang dùng.
- **Vai**: tạo, sửa, nhân bản vai (mô tả, model, mức suy nghĩ, bộ công cụ, số lượt tối đa, lời dặn). Bộ công cụ chọn theo mẫu có sẵn hoặc tuỳ chỉnh từng công cụ ở mục Nâng cao.
- **MCP**: server MCP ngoài dùng chung cho mọi project (xem mục "MCP ngoài" bên dưới).

Team và vai đóng sẵn sửa được; **Khôi phục mặc định** đưa bản đã sửa về như ban đầu. Mục tự tạo xoá được khi không còn nơi nào dùng (vai không còn trong team nào, team không còn gắn ở project nào). Mã của team/vai không đổi được sau khi tạo. Thay đổi áp dụng từ lượt chạy sau; lượt đang chạy không bị ảnh hưởng.

## Thêm project

Mở menu project ở đầu thanh bên trái. Ở đó bạn chuyển giữa các project và thêm project mới theo bốn cách:

1. **Mở thư mục repo…**: chọn thư mục repo có sẵn. Nếu chọn thư mục con, app vẫn dùng cả repo.
2. **Clone repo…**: nhập URL, thư mục cha và tên thư mục. App không hiện hộp nhập mật khẩu trong terminal, và dừng sau 30 phút.
3. **Tạo repo mới…**: app chạy `git init -b main` và tạo một commit rỗng đầu tiên. Thư mục phải chưa có hoặc đang rỗng. Tên không hợp lệ trên Windows (ký tự cấm, tên dành riêng như `CON`) bị từ chối.
4. **Project không có repo…**: chỉ gắn được team `report`.

Với project có repo, app đọc repo để điền sẵn:
- nhánh gốc;
- lệnh test;
- lệnh cài thư viện, kể cả với monorepo kiểu `backend/` + `frontend/`, ví dụ `npm --prefix backend ci && npm --prefix frontend ci`;
- các file `.env*` mà git không theo dõi.

Bạn sửa lại nếu cần rồi lưu. App cũng cảnh báo khi:
- repo có thay đổi chưa commit, vì agent chỉ thấy code đã commit và app không merge được khi repo còn thay đổi chưa commit;
- repo đang ở nhánh khác nhánh gốc.

Nút **Sửa** đổi được tên, nhánh gốc, lệnh, file cục bộ và nấc tự động, gắn hoặc gỡ team, và chọn team mặc định. Chú thích trong file được giữ nguyên. Không gỡ được một team khi nó còn lượt chạy đang chạy. Repo của một project đã có thì không đổi được.

**Gỡ project** chỉ xoá file cấu hình (`projects/<mã>.toml`) và file bài học (`projects/<mã>.lessons.md`); repo, các nhánh `studio/*` và lịch sử chat vẫn giữ. App không cho gỡ khi project còn việc chưa merge hoặc huỷ.

Sửa tay file TOML cũng được.

## Nhiều team trong một project

- Khi tạo hội thoại mới, bạn chọn team. Ô chọn chỉ hiện khi project có hơn một team; mặc định là team đầu tiên.
- Hội thoại giữ team đã chọn. Tab **Team** hiện team của hội thoại đang mở, và với team `report` thì thêm thư mục báo cáo `work/<project>`.
- Nếu team bị gỡ khỏi project sau đó, hội thoại cũ chuyển sang chỉ đọc.
- Tab **Việc** cho biết team nào tạo việc. Việc của team `report` tạo nhánh và merge ngay trong `work/<project>`, không bao giờ trong repo code.

Dữ liệu cũ: các file `teams/*.toml` kiểu cũ (có repo trong đó) đã được tách thành mẫu và project; hội thoại và việc cũ được gán team mặc định của project khi app khởi động.

Hạn chế hiện tại:
- Hướng dẫn cho lượt thực hiện của team `report` vẫn viết chủ yếu cho team code.
- MCP server khai báo trong `.mcp.json` của repo chưa được nạp.
- Chưa sửa được mẫu team trên giao diện, và chưa ghi đè vai theo từng project.

### Chuẩn bị worktree

Worktree của một việc mới chỉ có các file nằm trong git, nên chưa có `node_modules` và chưa có `.env`. Hai mục trên lo việc chuẩn bị đó:

- `setup_command` chạy ngay sau khi tạo worktree, trước khi agent nào làm việc (trên Windows chạy bằng `cmd`, nơi khác bằng `sh`; tối đa 15 phút). Lệnh lỗi thì việc vẫn được tạo, và `tech-lead` nhận mã lỗi cùng phần cuối log để giao `coder` sửa, hoặc dừng lại báo bạn nếu lỗi do môi trường.
- `copy_files` chép file hoặc thư mục từ repo chính sang worktree, đường dẫn tương đối và không có `..`. Các đường dẫn này **không bao giờ được commit** lên nhánh việc, kể cả khi repo không gitignore chúng hoặc agent đã sửa chúng.

### Chat với lead (cách dùng chính trong app)

Giao diện chia ba cột: danh sách hội thoại, khung chat với `tech-lead`, và bảng bên phải gồm các tab Team, Việc, Lượt chạy.

1. **Trao đổi:** bạn mô tả việc cần làm. Lead đọc repo, hỏi lại nếu chưa rõ, rồi đề xuất **kế hoạch**: các bước, file dự kiến sửa, tiêu chí nghiệm thu và mức rủi ro. Trong lượt chat, lead chỉ được đọc code và đề xuất kế hoạch. Engine cắt hẳn quyền giao việc của lead, không chỉ dặn trong prompt.
2. **Góp ý:** chưa ưng thì gõ góp ý; lead đề xuất bản mới, bản cũ bị thay.
3. **Duyệt & chạy:** engine tạo việc đúng tên trong kế hoạch (và chạy `setup_command`), rồi giao lead thực hiện. Lượt thực hiện nối tiếp đúng phiên hội thoại, nên lead nhớ những gì đã bàn.
4. **Merge:** việc xong thì chờ bạn duyệt ở tab **Việc** như dưới đây. Yêu cầu sửa thêm gõ ở tab Việc cũng đi vào khung chat, để lead đề xuất kế hoạch sửa trên đúng nhánh đó.

Nấc tự động đặt bằng `autonomy` trong `projects/<mã>.toml`:
- `1` (mặc định): bạn duyệt kế hoạch và bấm Merge.
- `2`: kế hoạch tự được duyệt khi lead đề xuất xong; bạn chỉ bấm Merge.
- `3` (tự merge việc rủi ro thấp) bị từ chối cho đến khi có bộ đánh giá.

Mỗi lượt chat của lead có trần $3, lượt thực hiện của lead có trần $5, và mỗi lượt con (coder, tester, reviewer) có trần $2.

**Chi phí.** `total_cost_usd` của Agent SDK là số TÍCH LUỸ theo phiên và đi tiếp qua `resume`, nên engine tách ra chi phí riêng từng lượt: mỗi lượt lead trong hội thoại lưu `runs.session_id`, `runs.session_cost_usd` (tổng SDK báo khi lượt kết thúc) và `runs.cost_usd` = tổng này trừ tổng của lượt trước đó cùng phiên (lượt trước phải biết tổng). Không có lượt trước, hoặc hiệu âm (phiên bị đặt lại) thì `cost_usd` = tổng. Chỉ runtime báo tổng tích luỹ theo phiên (`claude-sdk`) mới lưu `session_id` và tính theo hiệu; Managed Agents báo chi phí của riêng từng session nên giữ nguyên số đã báo. Lượt con và lượt không có phiên cũng giữ `cost_usd` = số runtime báo. Lượt lỗi (hết ngân sách, hết lượt…) và lượt bị dừng cũng ghi chi phí, số lượt và token nếu runner báo được. Mỗi lượt chat trong khung chat hiện tổng của cả team: `team_cost_usd` = chi phí lead (`lead_cost_usd`) + mọi lượt con cháu (`members_cost_usd`, theo `parent_run_id`). Còn lượt đã xong mà không rõ chi phí (`unknown_cost_runs` > 0) thì số hiển thị là cận dưới ("≥ $X"). Giới hạn: lượt bị tắt cứng (runner không phản hồi lệnh dừng trong thời gian chờ) ghi chi phí NULL (không rõ); lượt kế tiếp của cùng phiên CÓ THỂ gánh phần chi phí đó (chỉ khi lượt bị tắt đã tiêu thêm so với lượt trước đó) vì được tính theo hiệu với lượt gần nhất còn biết tổng. Migration `20261205000008_cost_accounting.sql` điền lại lịch sử: các lượt trong hội thoại được gán `session_id` HIỆN TẠI của hội thoại (engine chỉ đổi session_id khi hội thoại chưa có lượt nào xong, mà lượt lỗi/dừng cũ không có chi phí, nên heuristic này đúng với dữ liệu hiện có), rồi `cost_usd` được đổi từ tổng sang hiệu so với lượt có chi phí liền trước trong hội thoại (hiệu âm thì giữ tổng). Backfill chỉ đụng các lượt `runtime = 'claude-sdk'`. Migration 008 cũng đánh dấu lỗi mọi lượt còn `running` sót lại (đúng như engine làm khi mở app) và thêm chỉ mục duy nhất `runs_one_running_turn` (mỗi hội thoại một lượt đang chạy; việc mở lượt còn nằm trong một khoá nên hai lượt đồng thời thì đúng một lượt thành công).

### Các bước của một việc

Một yêu cầu đi qua các bước sau:

1. Bạn giao yêu cầu cho `tech-lead`: qua khung chat như trên, hoặc giao thẳng không qua kế hoạch (`studio team --team coding --prompt "..."`, với `--team` là mã project và dùng team mặc định của nó, hay mục "Giao thẳng" ở tab Team).
2. `tech-lead` đọc repo (chỉ đọc), rồi tạo một **việc**: nhánh `studio/<tên>` và worktree riêng ở `~/AgentStudio/work/.tasks/<project>/<tên>`, nằm ngoài repo của bạn.
3. `coder` sửa code và chạy test trong worktree đó; `tester` chạy test và kiểm hành vi; `reviewer` đọc diff và kết luận DUYỆT hay CẦN SỬA. Lặp tối đa `max_review_rounds` vòng.
4. `tech-lead` gọi `request_merge`: việc chuyển sang "chờ bạn duyệt" ở tab **Việc**, kèm tóm tắt và diff có tô màu.
5. Bạn bấm **Merge**: app merge `--no-ff` vào nhánh gốc ngay trong repo của bạn (phải đang checkout nhánh gốc và không có thay đổi chưa commit), rồi xoá worktree và nhánh việc. Có xung đột thì app huỷ merge và báo file xung đột. App **không push**.
6. Chưa ưng diff: gõ phản hồi vào ô **Yêu cầu sửa thêm** của việc đó. Lead làm tiếp trên đúng nhánh, không tạo việc mới. Từ dòng lệnh: `studio team --team coding --workspace <tên-việc> --prompt "..."`.

Nút **Dừng** ở tab **Việc** (hiện khi việc đang có lượt chạy; `stop_workspace`) dừng mọi lượt đang chạy của việc đó (lead và lượt con) rồi chờ chúng dừng hẳn; việc, worktree và thay đổi giữ nguyên, làm tiếp được bằng "Làm tiếp". Không có lượt nào đang chạy thì báo lỗi. Nút **Dừng** ở tab Chạy dừng lượt đang chạy cùng mọi lượt con của nó (con trước, cha sau). Dừng nhẹ: engine báo runtime dừng, runner interrupt SDK và trả về chi phí đã tiêu, rồi tự thoát (cây tiến trình không bị tắt cưỡng bức trong trường hợp này); với SDK thật thường là đường interrupt: SDK trả kết quả và chi phí được ghi đúng như SDK báo (có thể bằng 0). Đường hiếm hơn: dừng trước khi tin tới SDK thì tin không bao giờ được đưa đi (chi phí 0; cũng là kết quả khi dừng ngay trong lúc bắt tay với runner), dừng sau khi đưa tin mà SDK chưa nhận lượt thì interrupt được gửi lại, interrupt lỗi thì thử lại một lần. Lượt đang bị dừng không giao thêm được việc con (assign_task bị từ chối), và tới hạn chót engine gom lại các lượt con còn chạy. Runner không phản hồi trong `CANCEL_GRACE` (10 giây) thì bị tắt cứng cả cây (chi phí lượt đó thành NULL), và engine còn một hạn chót cứng (thêm 2 giây) để abort. Bấm Dừng nhiều lần không gửi lại tín hiệu và không đặt lại hạn chót. Runtime Managed Agents dừng ngay như trước. Lượt bị dừng có trạng thái `cancelled`; phần đã sửa trong worktree vẫn được commit lên nhánh việc để bạn xem lại.

Ràng buộc an toàn:

- Vai có quyền sửa file hoặc chạy lệnh (`coder`, `tester`) chỉ chạy được trong một việc: worktree của việc, hoặc (chế độ sửa trực tiếp, do bạn chọn khi duyệt) repo của bạn; không chạy tự do trong repo chính ngoài một việc.
- Không có lượt chạy nào commit vào repo của bạn; chỉ commit trên nhánh việc. Việc **sửa trực tiếp** (xem bên dưới) sửa file trong repo của bạn nhưng cũng không tự commit và không chạy được git ghi; chỉ bạn Commit trong app.
- Mỗi việc tối đa một agent có quyền sửa tại một thời điểm; agent chỉ đọc (reviewer) chạy song song được; nhiều việc chạy song song được.
- Hook của runner chặn `git push/merge/rebase/reset --hard/switch/checkout <nhánh>/branch -D/worktree/remote`, `rm -rf`, `sudo`, `curl | sh`, mọi lần ghi (Write/Edit/NotebookEdit) ra ngoài worktree, và riêng Write/Edit/NotebookEdit vào `.git` của thư mục làm việc (hook, config, HEAD, index; kể cả tệp `.git` của worktree) cũng bị chặn; ghi vào `.git` qua Bash thì KHÔNG bị chặn, và các biến thể đường dẫn Windows (`.git.`/`config`, tên ngắn `GIT~1`, luồng dữ liệu phụ) không được xét: hook là hàng rào chống nhầm. Mọi lệnh Bash được tách từ (bỏ thoát `\x`, `$'…'`, dấu nháy) và bóc lớp bọc (`env`, `xargs`, `timeout`, `nice`, `nohup`, `exec`, `command`, `stdbuf`, `time`, `sudo`, `sh -c`, `cmd /c`, `powershell -Command`, `find -exec`) trước khi kiểm, nên các tuỳ chọn toàn cục của git (`--no-pager`, `-c k=v`, `-C dir`, `--git-dir`...) được bỏ qua để tìm đúng lệnh con. Ở chế độ worktree bị chặn: `git push/merge/rebase/worktree/remote/switch/filter-branch/update-ref`, `git reset --hard`, `git checkout <ref>` (chỉ cho `git checkout -- <file>`), `git branch` với `-d/-D/-m/-M/-f/-c`, `git clean -f`; và ngoài git: `rm` đệ quy + ép (`-rf`, `-fr`, `-r -f`...), `sudo`, `mkfs`, `curl|wget ... | sh`. Đây là hàng rào chống nhầm, không phải ranh giới an ninh. Trên Windows chưa có sandbox thật cho Bash.

### Vòng đời của việc (chế độ worktree)

- **Commit điểm kiểm:** sau mỗi lượt của agent có quyền sửa, app commit worktree (`--no-verify`, danh tính dự phòng của app, không chạy hook của bạn). Lượt chỉ đọc không bao giờ commit. File **mới** nằm trong thư mục `node_modules`, `dist`, `build`, `target`, `coverage`, `.next`, `.turbo`, `.cache`, `out`, hoặc lớn hơn 5 MB, bị bỏ qua và được ghi vào kết quả của lượt ("đã bỏ qua khi commit"); file đã được git theo dõi thì không bao giờ bị bỏ. Commit lỗi thì lượt kết thúc ở trạng thái lỗi, không bị nuốt.
- **Cổng trước khi xin merge:** `tester` báo kết quả bằng tool `report_test_result`, `reviewer` bằng `report_review`. Team có vai kiểm thử (chạy được lệnh nhưng không sửa file, như `tester`) thì CHỈ vai đó báo kết quả test: vai viết code gọi sẽ bị từ chối ("team có vai kiểm thử (tester): chỉ vai đó báo kết quả test; vai viết code không tự báo"); team không có vai như vậy thì vai viết code vẫn tự báo. Lead chỉ được báo review khi team không có vai chỉ đọc nào; review chỉ bị từ chối khi đang có agent viết code (có tool Write/Edit/NotebookEdit) chạy trong việc; tester chạy song song với reviewer thì không cản ("đang có <agent> sửa việc ...; review lại sau khi lượt đó xong"). Mỗi kết luận gắn với **dấu vân tay của mã** lúc báo (mã băm cây git của nội dung worktree, không tính file rác và `copy_files`); sửa code sau đó là kết luận cũ hết hiệu lực. `request_merge` và nút Merge chỉ qua khi: có diff, không còn thay đổi chưa commit, không xung đột, không còn lượt chạy, test gần nhất QUA (bỏ qua nếu project không có `test_command`) và review gần nhất DUYỆT, cả hai đúng bản code hiện tại. Nút Merge có tuỳ chọn ép merge (`force`) bỏ qua cổng.
- **Số vòng sửa:** trong một lượt của lead, `assign_task` cho vai viết code bị từ chối sau 1 + `max_review_rounds` lần.
- **Merge và dọn dẹp:** merge `--no-ff` xong, trạng thái `merged` được ghi ngay; xoá worktree và nhánh là việc làm sau, lỗi thì việc vẫn là `merged` kèm cờ `cleanup_pending` (nút "Dọn lại" gọi `cleanup_workspace`; app cũng đánh dấu lại các việc còn sót thư mục khi mở). Nhánh việc đã nằm sẵn trong nhánh gốc thì chỉ ghi `merged`, không tạo commit merge. **Huỷ** việc dừng mọi lượt đang chạy của nó trước khi xoá.
- **Kiểm merge trước:** `check_merge` chạy `git merge-tree` để biết trước có xung đột với nhánh gốc không, không đụng repo.
- **Cập nhật từ nhánh gốc:** `sync_workspace` gộp nhánh gốc vào nhánh việc trong worktree. Gộp sạch thì mở lượt lead "KIỂM LẠI SAU CẬP NHẬT" (tester + reviewer kiểm lại rồi xin merge). Xung đột thì dấu xung đột nằm lại trong worktree và lead mở lượt "GỠ XUNG ĐỘT" giao `coder` gỡ; commit của lượt kế tiếp kết thúc lần merge khi không còn dấu `<<<<<<<`/`>>>>>>>` ở BẤT KỲ file nào trong danh sách file từng xung đột (`conflict_files`), kể cả file agent đã `git add` (còn dấu thì lượt báo lỗi liệt kê file, không commit, danh sách xung đột giữ nguyên). Commit kết thúc merge có tiêu đề "Gộp <nhánh gốc> vào việc '<tên việc>', gỡ xung đột" và thân "Lượt chạy <id> của <agent>"; mọi commit điểm kiểm khác giữ "<agent>: lượt chạy <id>". Giới hạn: file nhị phân bị xung đột không kiểm được dấu, nên không được chặn. Nếu agent tự `git commit` kết thúc lần merge khi file còn dấu, lượt đó kết thúc ở trạng thái lỗi ("lần gộp đã được kết thúc nhưng còn dấu xung đột trong: …; cần gỡ tiếp"), `conflict_files` được giữ cho tới khi một lượt sau để các file sạch dấu, và "Huỷ cập nhật" bị từ chối ("lần gộp đã được kết thúc, không huỷ được; còn dấu xung đột trong: …"); nút chỉ hiện khi lần merge còn đang dở (`merge_in_progress`). Dấu đã sạch thì Huỷ cập nhật chốt và bỏ danh sách xung đột. `abort_sync` huỷ lần cập nhật đang dở.
- **Làm tiếp:** việc đang mở, không ai chạy và có kế hoạch đã duyệt thì `resume_workspace` mở lượt lead "LÀM TIẾP" kèm kế hoạch và những gì cổng còn thiếu.
- **Chế độ kế hoạch:** kế hoạch có trường `mode` (`worktree` mặc định, hoặc `direct` cho thay đổi nhỏ rủi ro thấp); lệnh duyệt nhận `mode` ghi đè (bỏ trống thì theo kế hoạch). Chế độ `direct` mô tả ở mục kế tiếp. Kế hoạch trùng tên một việc đang mở/chờ merge: thẻ kế hoạch hiện "Làm tiếp trên việc có sẵn '<tên>' (Nhánh riêng | Sửa trực tiếp)" và không có lựa chọn chế độ; duyệt không gửi `mode`, engine dùng chế độ của việc.

### Chế độ sửa trực tiếp

Duyệt kế hoạch với `mode = direct` thì team sửa **thẳng trong repo của bạn**, không nhánh `studio/*` và không worktree. Nhanh hơn cho việc nhỏ, nhưng file agent sửa là file thật của bạn: đừng sửa repo lúc việc đang chạy.

- **Điều kiện lúc duyệt** (kiểm một lần, nguyên tử; MỌI lỗi khi duyệt ở chế độ này, kể cả lỗi git hay lỗi đọc repo, đều kết thúc bằng "(có thể duyệt lại với Nhánh riêng)", kế hoạch giữ nguyên): project có repo và team là team code; repo đang ở đúng nhánh gốc của project; file đã theo dõi không có thay đổi chưa commit (liệt kê tối đa 10 file); project chưa có việc sửa trực tiếp nào đang mở (mỗi project tối đa một, có chỉ mục duy nhất trong DB làm chốt chặn). Tự duyệt ở nấc `autonomy = 2` dùng chế độ kế hoạch gợi ý; sửa trực tiếp không dùng được thì tự rơi về nhánh riêng và lead được báo lý do trong bối cảnh.
- **Điểm bắt đầu:** việc ghi `base_commit` = HEAD lúc duyệt và danh sách file **chưa theo dõi, không bị ignore** đã có sẵn trong repo (cột `direct_untracked`). Những file đó là của bạn: không tính là thay đổi của việc, không vào diff, không vào commit, không bao giờ bị xoá; file trong `copy_files` và rác (cùng luật như worktree: `node_modules`, `dist`, `build`..., file mới > 5 MB) cũng không tính.
- **Lượt chạy:** cwd là gốc repo, **không commit tự động** (người dùng mới commit), vẫn một agent sửa mỗi lúc, và lượt mới chỉ chạy khi repo còn ở nhánh gốc. `RunRequest.git_read_only` bật hook của runner chặn các dạng lệnh git ghi thường gặp (kể cả `git -C <thư mục> ...`, `git --git-dir ...`, lệnh lồng trong `sh -c`, `xargs` có tuỳ chọn như `-I %`/`-d`/`-n`/`-P`/`-0`/`-r`, `env [-u X] [-i] [VAR=val] git ...`, `find -exec`, tên lệnh có gạch chéo ngược như `g\it`, và các lệnh bọc `timeout`, `exec`, `nice`, `nohup`, `command`, `stdbuf`, `time`): chỉ cho `status, diff, log, show, ls-files, grep, blame, rev-parse, cat-file, describe` (cùng `ls-tree, rev-list, show-ref, merge-base`) và `branch` khi chỉ liệt kê. Ghi file vẫn giới hạn trong repo, và Write/Edit vào `.git` bị chặn ở mọi chế độ. Đây là **hàng rào chống nhầm, không phải ranh giới an ninh**: hook không chặn biến hay thay thế lệnh (`$G add`, `$(echo git) add`), trình thông dịch (`node -e`, `python -c`), script gói lệnh (`npm version`) hay ghi vào `.git` qua Bash. Bảo đảm thật là app kiểm HEAD/nhánh trước khi Commit ("bạn đã commit/đổi nhánh trong lúc việc chạy").
- **Diff và tập thay đổi:** `workspace_diff` = file đã theo dõi khác `base_commit` cộng file mới (dạng file thêm). `direct_changes` trả `{ modified, created, deleted }`. Dấu vân tay tính trên index tạm của git như chế độ worktree, nhưng bỏ file có sẵn của bạn. **Cổng** như worktree (test + review đúng bản code hiện tại) nhưng "còn thay đổi chưa commit" không phải lý do chặn; cổng đòi tập thay đổi không rỗng, và báo nếu repo đã đổi nhánh hay có commit mới.
- **Commit** (`commit_direct(id, force)`): chỉ khi không còn lượt chạy, repo còn đúng nhánh gốc và HEAD còn bằng `base_commit` ("bạn đã commit/đổi nhánh trong lúc việc chạy; hãy tự xử lý rồi Bỏ hoặc commit tay"), và cổng qua (trừ `force`). Stage đúng tập thay đổi (chỉ stage đúng danh sách file của việc), commit với tiêu đề "<tên kế hoạch> (KOOLA_Studio)" cùng tóm tắt, **chạy hook của repo** (không `--no-verify`; hook từ chối thì lỗi mang đầu ra của hook, file và index giữ nguyên) và danh tính git của bạn (thiếu thì danh tính dự phòng). Thành công: `merged` kèm `merge_commit`. Không push.
- **Bỏ thay đổi** (`revert_direct(id)`): khôi phục file đã sửa/xoá về commit hiện tại của repo (bằng `base_commit` khi bạn chưa commit; nếu bạn đã tự commit thì không bao giờ lùi commit của bạn), xoá file việc tạo ra và các thư mục rỗng sinh ra từ chúng, chuyển `discarded`. Không đụng file có sẵn của bạn hay file bị ignore. Không làm hết được thì báo lỗi kể rõ phần đã làm và phần chưa, việc vẫn mở để thử lại.
- **Vòng đời:** `merge`, `sync`, `abort_sync`, `cleanup` bị từ chối ("việc sửa trực tiếp dùng Commit/Bỏ thay đổi"); `check_merge` không áp dụng; `resume` dùng như worktree. **Huỷ việc** (`discard_workspace`) trên việc sửa trực tiếp dừng mọi lượt đang chạy rồi bỏ thay đổi y như Bỏ thay đổi: "Huỷ" không bao giờ để lại file đã sửa trong repo của bạn. Khi mở app, việc đã xong không bao giờ bị dọn (đường dẫn là repo của bạn). Một khoá chung trong engine (mọi project) tuần tự hoá các thao tác cùng đụng repo của bạn hoặc trạng thái "việc có lượt chạy hay không". Khoá được giữ: khi Commit của việc sửa trực tiếp chạy (kể cả hook của repo, có thể lâu); khi Merge kiểm điều kiện rồi merge; khi Huỷ việc đang dừng các lượt chạy và bỏ thay đổi (việc sửa trực tiếp); khi duyệt kế hoạch làm tiếp, Làm tiếp và Cập nhật từ nhánh gốc kiểm rồi mở lượt lead; và ở đoạn ngắn của mọi lần bắt đầu lượt chạy trong một việc (từ lúc kiểm tới khi ghi dòng lượt chạy). Không bao giờ giữ trong lúc một lượt chạy. Hệ quả: lượt mới trong việc phải chờ Commit/Bỏ/Merge xong rồi bị từ chối vì việc đã đóng, và Merge chờ khoá rồi kiểm lại mọi điều kiện (một lượt vừa bắt đầu làm Merge thất bại, worktree còn nguyên).
- **Đừng sửa repo khi việc còn mở:** từ lúc duyệt tới lúc Commit/Bỏ thay đổi, đừng tự sửa file trong repo. Bỏ thay đổi khôi phục các file của việc về HEAD của repo, nên sửa tay của bạn trong chính các file đó cũng mất.
- **Giới hạn đã biết:** repo git lồng nhau do agent tạo ra, vân tay ghi đối tượng rời vào kho git, một khoá chung cho mọi project, hai project trỏ cùng một repo, thư mục rỗng có sẵn trước đó không bị dọn, và Commit/Bỏ/`--force` chỉ có trong app (chưa có trong dòng lệnh) đều nằm ngoài phạm vi; file nhị phân xung đột không kiểm được dấu (xem trên).

Duyệt việc từ dòng lệnh:

```sh
cargo run -p studio-cli --bin studio -- ws list --team coding
cargo run -p studio-cli --bin studio -- ws diff <id>
cargo run -p studio-cli --bin studio -- ws merge <id>      # hoặc: ws discard <id>
```

## MCP ngoài

Agent dùng được MCP server ngoài (context engine, figma, web-search…) ngoài các tool của studio. Khai báo ở **Cài đặt > MCP** (dùng chung) hoặc **Sửa project > MCP** (riêng project).

**Hai tầng và ghi đè**

- **Dùng chung** (`mcp.toml`, cạnh thư mục vai của người dùng): áp cho mọi project. Mỗi project có công tắc "Dùng trong project này" cho từng server dùng chung.
- **Theo project**: nằm trong `projects/<mã>.toml`. Server của project trùng tên với server dùng chung thì đè lên nó (dòng có huy hiệu "đè server dùng chung").
- Mọi vai trong project nhận tất cả server còn bật của project. Ngoại lệ: server **có ghi** (không tick "chỉ đọc") chỉ được cấp cho vai có Write/Edit.

**Bốn cách thêm**

1. **Nhập từ Claude Code CLI**: giữ nguyên tên server nên dùng lại phiên đăng nhập OAuth mà `claude` đã lưu (phiên gắn với tên server). Đổi tên làm mất phiên đó.
2. **Lấy từ .mcp.json** (tầng project, project có repo): đọc `.mcp.json` ở gốc repo. Khi thêm project mới, app tự nhận ra file này và hỏi có lấy các server sau khi tạo project không.
3. **Dán lệnh hoặc JSON**: dán lệnh `claude mcp add …` hoặc JSON; app đọc ra danh sách để chọn. JSON của một server đơn lẻ cần điền thêm tên.
4. **Thêm thủ công**: form tên, loại (`http`, `sse`, `stdio`), URL hoặc lệnh + tham số, header hoặc biến môi trường.

**Nhập lại** cập nhật các server đã nhập theo nguồn; server không còn trong nguồn được báo "không còn trong <nguồn>" và vẫn giữ nguyên.

**Chỉ đọc và quyền ghi.** App không kiểm được một tool MCP ghi những gì, nên chỉ thêm server bạn tin. Server không tick "chỉ đọc" chỉ đến vai viết code. Context engine không khai báo `readOnly` trong annotation của tool, nên hãy tự tick "chỉ đọc" cho nó nếu muốn mọi vai dùng được. Nút **Kiểm kết nối** tự tick nếu mọi tool của server khai báo `readOnly`.

**Bí mật.** Giá trị header và biến môi trường lưu trong Windows Credential Manager; file TOML chỉ có TÊN khoá, và giá trị không bao giờ quay lại giao diện (ô đã có hiện "đã lưu — để trống để giữ"; gõ giá trị mới để thay). Đừng để token trong URL, hãy dùng header. Server thiếu giá trị bí mật hiện huy hiệu "thiếu bí mật". Trong URL, tham số, giá trị header và giá trị env dùng được `${VAR}` và `${VAR:-mặc định}`, khai triển lúc chạy từ biến môi trường (riêng phần lệnh chạy thì không khai triển). Tên server và tên khoá env/header là duy nhất không phân biệt hoa thường. Giá trị dài quá khoảng 1000 ký tự được tự chia thành nhiều mục trong Credential Manager.

**Kiểm kết nối.** Nút này chạy qua runner, không gọi model, tối đa khoảng 30 giây (server chạy bằng lệnh có thể chậm lần đầu). Kết quả: `connected` (kèm số tool), `needs-auth`, `failed` (kèm lỗi), `pending` (quá 30 giây), `skipped`. Trong form, kiểm dùng nội dung đang gõ (chưa cần lưu); nút **Kiểm** ở danh sách kiểm server đã lưu.

**ToolSearch và "nạp sẵn".** SDK mặc định tải tool MCP theo nhu cầu (ToolSearch/defer) để không phình ngữ cảnh: figma có 52 tool, nạp hết một lần tốn khoảng 53k token. Với server ít tool như context engine, tick **nạp sẵn tool** để tool luôn có trong ngữ cảnh. Kiểm kết nối tự tick khi server có từ 5 tool trở xuống (bấm Lưu để giữ).

**Worktree.** Server khai báo trong `.mcp.json` của repo hoặc dùng đường dẫn tương đối chạy theo thư mục làm việc; với server gắn vào repo (như context engine), kết quả phản ánh repo chính, không phải nhánh đang sửa trong worktree của việc.

**Đăng nhập OAuth.** App chưa đăng nhập OAuth hộ bạn. Khi server báo "Cần đăng nhập", mở `claude` rồi vào `/mcp` > Authenticate; phiên được dùng lại nếu tên server giữ nguyên. Trên Windows, server chạy bằng `npx`/`bun` thường phải khai báo là lệnh `cmd` với tham số `/c`, `npx`, … (form sẽ nhắc bằng một cảnh báo).

**Trạng thái trong lượt chạy.** Đầu mỗi lượt, khung chat hiện một dòng `MCP: tên ✓ N tool · …`; server không kết nối được có dòng cảnh báo riêng và lượt vẫn chạy, chỉ không có tool đó. Tool MCP hiển thị dạng `server › tool`.

**Yêu cầu Claude Code.** `claude.exe` (kèm app hoặc đặt qua `STUDIO_CLAUDE_EXE`) phải từ bản 2.1.326 trở lên, vì MCP server được đưa cho Claude Code qua kênh khởi tạo chứ không qua dòng lệnh (`--mcp-config`), để token không lộ trên danh sách tiến trình. Bản cũ hơn sẽ báo lỗi ngay khi bắt đầu lượt chạy hoặc kiểm kết nối, kèm lời nhắc "cập nhật Claude Code".

**Chưa làm**: đăng nhập OAuth ngay trong app, resources/prompts của MCP, cấp quyền theo từng vai, runtime managed-agents (chưa dùng MCP ngoài).

## Hướng dẫn của repo

Nếu repo có `CLAUDE.md` và/hoặc `AGENTS.md` ở thư mục gốc, app đưa nội dung vào lời dặn của mọi vai. Ô **Tin hướng dẫn của repo (CLAUDE.md, AGENTS.md)** trong form thêm/sửa project quyết định có nạp hay không: mặc định bật khi mở thư mục hoặc tạo repo, tắt khi clone (repo lạ có thể chứa lời dặn độc). Form hiện các file tìm thấy và số ký tự; mỗi file chỉ nạp **8.000 ký tự đầu** (file dài hơn được ghi chú và lượt chạy có cảnh báo). Quy tắc của KOOLA_Studio (không tự merge, không chạy git ghi, vai chỉ đọc…) luôn ưu tiên hơn hướng dẫn của repo.

## Bài học

Bài học là các quy ước chung của repo (ví dụ "Test viết bằng node:test trong thư mục test/") được đưa vào lời dặn của mọi vai. Lưu ở `projects/<mã>.lessons.md`, gồm ba mục: `## Đang dùng` (được đưa vào lời dặn), `## Chờ duyệt` (reviewer đề xuất, chưa dùng) và `## Đã bỏ` (không bao giờ đưa vào lời dặn, tối đa 200).

- Sau mỗi lần review, reviewer **đề xuất** bài học từ các điểm không chặn merge (tên, cấu trúc, phong cách); các điểm này không làm review thành "cần sửa" và lead không giao sửa chúng.
- Bài đề xuất ở trạng thái **chờ duyệt** và chưa được dùng. Số bài chờ hiện cạnh tên project. Vào **Sửa project > Bài học** để Duyệt, Sửa hoặc Bỏ.
- Tối đa 30 bài đang dùng, mỗi bài một dòng, tối đa 300 ký tự. Có thể thêm tay (vào thẳng Đang dùng), sửa hoặc xoá bất cứ lúc nào; mỗi thao tác có hiệu lực ngay, không cần bấm Lưu.
- **Nhớ bài đã bỏ**: Bỏ một bài chờ duyệt hoặc Xoá một bài đang dùng thì bài đó được ghi vào `## Đã bỏ`, reviewer không đề xuất lại. Thêm tay đúng nội dung một bài đã bỏ thì nó được gỡ khỏi `## Đã bỏ`.
- **Sửa tay file**: chỉ các dòng bắt đầu bằng `- ` nằm trong ba mục trên được giữ; một dòng thụt lề ngay sau đó được nối vào bài đó. Mọi chữ khác viết tay trong file sẽ mất khi app ghi lại file.

## Cây tệp

Tab **Tệp** ở bảng bên phải cho xem cây thư mục ngay trong app, chỉ đọc. Chọn gốc ở ô **Gốc**:

- **Repo**: thư mục repo của project; so thư mục làm việc với commit mới nhất (HEAD), tức là thay đổi chưa commit và tệp mới.
- **Việc**: worktree của một việc đang làm (hoặc chờ duyệt), so với commit mà việc đó rẽ nhánh ra. Bấm **Xem cây tệp** ở tab Việc để nhảy tới đúng worktree đó. Việc đã merge hoặc huỷ thì gốc biến mất và cây quay về gốc mặc định (Repo, hoặc Báo cáo với project không có repo) kèm một thông báo.
- **Báo cáo**: thư mục báo cáo của project (không có màu hay số dòng; được tạo khi team báo cáo chạy lần đầu).

Màu và số ở gốc Repo/Việc: xanh lá là tệp mới, vàng là đã sửa, đỏ gạch ngang là đã xoá (vẫn hiện để mở xem bản vá), xám mờ là bị gitignore. `+a` / `-r` là số dòng thêm/xoá so với mốc so sánh của gốc đó (HEAD với Repo, commit rẽ nhánh với Việc); thư mục cộng dồn các tệp bên trong; dấu `•` là tệp nhị phân hoặc quá lớn không đếm được dòng. Bật **Chỉ hiện thay đổi** để chỉ thấy tệp đã đổi cùng thư mục chứa chúng. Cây tự làm mới mỗi 2 giây khi tab đang hiện và cửa sổ có focus; nút ⟳ làm mới ngay. Duyệt bằng phím: mũi tên, Home/End, Enter hoặc Space để mở.

Bấm một tệp để mở thành tab ở cột giữa (Chat vẫn chạy ngầm, bấm tab **Chat** để quay lại; bấm × hoặc chuột giữa vào tab để đóng; với bàn phím, đặt focus vào tab tệp rồi nhấn Delete). Tab tệp chỉ đọc, có hai kiểu xem: **Nội dung** (có số dòng) và **Thay đổi** (bản vá so với mốc so sánh nói trên); tệp tự đọc lại khi đổi trên đĩa. **Hiện trong Explorer** mở thư mục chứa tệp, **Chép đường dẫn** chép đường dẫn tuyệt đối. Cây tệp không bao giờ ghi vào repo.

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

Chạy cả team không cần mở app (dùng đúng engine như app). Cờ `--team` là mã project; thư mục project chọn bằng `--projects-dir` (env `STUDIO_PROJECTS_DIR`, mặc định `projects`), file SQLite bằng `--db` (env `STUDIO_DB`, mặc định `.studio/cli.db`):

```sh
cargo run -p studio-cli --bin studio -- team --agent tech-lead --team coding --budget 3 \
  --prompt "Thêm hàm xoá mọi todo đã hoàn thành, kèm test."
```

## Đóng gói bản cài

`tauri.conf.json` nối sẵn runner vào build: `beforeBuildCommand` chạy `npm --prefix ../runner-claude run package` (đóng gói lại sidecar `runner-claude-<triple>.exe`) trước `npm run build` của giao diện, còn `beforeDevCommand` chạy `npm --prefix ../runner-claude run build` (biên dịch `runner-claude/dist`) trước `npm run dev`, nên bản phát hành và bản dev luôn dùng runner mới. Dùng sidecar cũ thì lượt chạy báo lỗi giao thức ngay thay vì treo.

Điều kiện để `npm run package` chạy được: đã `npm install` trong `runner-claude`, và `rustc` dùng toolchain MSVC (`RUSTUP_TOOLCHAIN=stable-x86_64-pc-windows-msvc`). Tên sidecar lấy từ `TAURI_ENV_TARGET_TRIPLE` khi Tauri đặt (`tauri build --target …`), không có thì từ triple của máy (`rustc -vV`), nên khớp với `externalBin`; lưu ý file được chép từ `node` của máy build, nên đích khác hệ điều hành/kiến trúc phải đóng gói trên đúng đích.

Runner được đóng gói thành một file chạy độc lập (Node SEA, khoảng 87 MB), nên máy người dùng không cần cài Node. Claude Code (`claude.exe` của Agent SDK, khoảng 422 MB) là file riêng; có hai cách phát hành:

```sh
export RUSTUP_TOOLCHAIN=stable-x86_64-pc-windows-msvc
cd runner-claude && npm run package && cd ..      # → app/src-tauri/binaries/runner-claude-<triple>.exe (tauri build tự chạy bước này)

cd app
# Bản nhẹ: không kèm claude.exe. Người dùng đặt STUDIO_CLAUDE_EXE trỏ tới claude.exe, hoặc chỉ dùng managed-agents.
npx tauri build --config src-tauri/tauri.release.conf.json
# Bản đầy đủ: kèm claude.exe, cài xong chạy được ngay.
npx tauri build --config src-tauri/tauri.with-claude.conf.json
```

Bản cài đóng sẵn các mẫu team (`teams/`). Project của bạn lưu trong thư mục dữ liệu của app (`projects/`), nên cài lại hay nâng cấp không làm mất.

Bản cài nằm ở `target/release/bundle/nsis/`. Chưa ký số: Windows SmartScreen sẽ cảnh báo, và việc chèn runner vào `node.exe` làm chữ ký gốc của Node mất hiệu lực, nên bản phát hành cần ký lại bằng chứng thư của công ty.

## Bộ đánh giá

`studio eval` chạy team thật trên các bài có test ẩn (mỗi lượt thử có DB, project và bản clone riêng; chỉ clone `repo/` và worktree `w/` nằm dưới `%TEMP%\ke\<mã ngắn>`, ngoài cây repo này; trên Windows độ dài đường dẫn được kiểm trước khi tốn tiền, xem `eval check --paths-only`, còn DB, project, log và kết quả ở `.studio/evals`) để đo hướng dẫn repo, bài học và lựa chọn model có giúp không. Kiểm bài miễn phí bằng `cargo run -p studio-cli --bin studio -- eval check`; `eval run` tốn tiền nên bắt buộc có `--max-usd`, và nên chạy bằng `target/debug/studio.exe` (hoặc bản release) chứ không qua `cargo run`. Định dạng bài, arm, lệnh và chi phí: xem [evals/README.md](evals/README.md).

## Chạy spike bằng CLI (Giai đoạn 0)

So sánh hai runtime trên cùng một agent và một prompt. Mỗi lượt có trần chi phí riêng (`--budget`, USD):

```sh
cargo run -p studio-cli --bin studio -- agents
cargo run -p studio-cli --bin studio -- run \
  --agent coder \
  --runtime claude-sdk --runtime managed-agents \
  --budget 3 \
  --prompt "Viết file hello.md giới thiệu ngắn về KOOLA_Studio."
```

Kết quả:

- File agent viết ra của mỗi runtime nằm trong `work/spike/.worktrees/<agent>-<runtime>/`, đã commit trên nhánh `agent/<agent>-<runtime>`.
- Số đo (token, chi phí, thời gian, số lượt): mỗi lượt một dòng trong `work/spike-results.jsonl`.
- Lần đầu chạy `managed-agents` sẽ tạo một environment và một agent trên tài khoản Anthropic, rồi ghi id vào `.studio/managed-agents.lock.json`. Các lần sau chỉ tạo session; nếu sửa file `.md`, agent được cập nhật chứ không tạo mới.

Chi phí `claude-sdk` là số SDK tự tính theo giá niêm yết. Chi phí `managed-agents` là `list_cost` của session, đã gồm tiền thời gian chạy phiên.

## An toàn ở Giai đoạn 0

- Runner chạy trực tiếp trên máy, chưa có sandbox. Theo kiểu dữ liệu của Agent SDK, sandbox của Claude Code không giữ được lệnh shell trong thư mục trên Windows gốc, nên vai cần Bash nên chạy trên `managed-agents` (hoặc Docker/WSL).
- Hook `PreToolUse` chặn `rm -rf`, `git push --force`, push lên `main/master`, `sudo`, `curl | sh`, và mọi lần ghi ra ngoài worktree.
- `permissionMode: dontAsk`: tool ngoài danh sách của vai bị từ chối, không ai được hỏi.
- Runner không nạp settings Claude Code của người dùng (`settingSources: []`).
- Với Managed Agents, mọi lời gọi tool cần hỏi đều bị từ chối, vì app chưa có cổng duyệt.
