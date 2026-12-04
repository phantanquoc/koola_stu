# KOOLA_Studio

App desktop chạy **team agent** trên project của bạn: tech lead chia việc, coder sửa code trong nhánh riêng, tester chạy test, reviewer xem diff, và bạn bấm Merge khi hài lòng. Team báo cáo (tra cứu, viết bản tin) cũng chạy được, kể cả khi project không có repo.

Tên cũ là Agent Studio; app chỉ đổi tên hiển thị. Mã định danh `internal.agentstudio.desktop`, mục API key `agent-studio`, biến `STUDIO_*`, thư mục `~/AgentStudio/work` và tên crate giữ nguyên, nên dữ liệu và API key cũ dùng tiếp được. Vỏ app là Tauri 2, lõi Rust chạy ngay trong tiến trình app, giao diện là React trong webview. Dữ liệu lưu SQLite trên máy.

Vòng lặp agent chạy sau trait `AgentRuntime`, hiện có hai adapter:

- `claude-sdk`: tiến trình con `runner-claude/` (TypeScript + Claude Agent SDK), nói chuyện với Rust bằng JSON lines qua stdio.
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

Bấm **Cài đặt** ở đáy thanh bên trái để mở màn hình cài đặt (Esc để đóng) với ba mục:

- **Chung**: API key và cách runner claude-sdk xác thực.
- **Team**: tạo, sửa, nhân bản team. Team gồm một lead và các thành viên chọn từ danh sách vai; loại `code` (làm trong worktree rồi merge) hoặc `báo cáo`. Team code cần lead không có quyền sửa file và ít nhất một thành viên viết code. Từ tab Team ở cột phải, nút **Sửa team này** mở thẳng team đang dùng.
- **Vai**: tạo, sửa, nhân bản vai (mô tả, model, mức suy nghĩ, bộ công cụ, số lượt tối đa, lời dặn). Bộ công cụ chọn theo mẫu có sẵn hoặc tuỳ chỉnh từng công cụ ở mục Nâng cao.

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

**Gỡ project** chỉ xoá file cấu hình; repo, các nhánh `studio/*` và lịch sử chat vẫn giữ. App không cho gỡ khi project còn việc chưa merge hoặc huỷ.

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

### Các bước của một việc

Một yêu cầu đi qua các bước sau:

1. Bạn giao yêu cầu cho `tech-lead`: qua khung chat như trên, hoặc giao thẳng không qua kế hoạch (`studio team --team coding --prompt "..."`, với `--team` là mã project và dùng team mặc định của nó, hay mục "Giao thẳng" ở tab Team).
2. `tech-lead` đọc repo (chỉ đọc), rồi tạo một **việc**: nhánh `studio/<tên>` và worktree riêng ở `~/AgentStudio/work/.tasks/<project>/<tên>`, nằm ngoài repo của bạn.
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

Bản cài đóng sẵn các mẫu team (`teams/`). Project của bạn lưu trong thư mục dữ liệu của app (`projects/`), nên cài lại hay nâng cấp không làm mất.

Bản cài nằm ở `target/release/bundle/nsis/`. Chưa ký số: Windows SmartScreen sẽ cảnh báo, và việc chèn runner vào `node.exe` làm chữ ký gốc của Node mất hiệu lực, nên bản phát hành cần ký lại bằng chứng thư của công ty.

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
