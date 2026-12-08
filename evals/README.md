# Bộ đánh giá (`studio eval`)

Mục đích: đo xem hướng dẫn repo (`CLAUDE.md`/`AGENTS.md`), bài học đã duyệt và (sau này) lựa chọn model có giúp team làm đúng hơn không. Mỗi lượt thử chạy team thật theo đúng luồng của app (hội thoại, kế hoạch tự duyệt ở nấc 2, giao việc, `request_merge`) trên một bài có **test ẩn** mà agent không thấy, rồi chấm bằng test ẩn đó.

Code nằm ở `crates/studio-cli/src/eval/`; mọi thứ ở đây (bài, arm, bài học mẫu, agent gán nhãn) là dữ liệu. Kết quả ghi vào `.studio/evals/<vòng>/` (đã nằm trong `.gitignore`).

## An toàn

- Mỗi lượt thử có DB riêng, thư mục `projects/` riêng, `agents/`, `teams/` riêng và một bản clone riêng của repo. Không đụng `.studio/cli.db`, `projects/` hay repo nguồn (repo nguồn chỉ bị ĐỌC: không ghi ref, cấu hình hay đối tượng nào vào đó).
- **Agent không được thấy đáp án.** Bản clone của lượt thử được dựng bằng `git init` rồi chỉ `git fetch` đúng `commit` (kèm tổ tiên): không có tag, nhánh, reflog, stash hay commit tương lai nào, và `git cat-file -e <solution>` thất bại. Object được sao chép (không hardlink) nên repo nguồn không bị đổi gì. Chỉ bản clone của `eval check` (không có agent nào chạy) mới được lấy thêm commit lời giải sau khi chấm gốc.
- **Chỗ agent làm việc nằm ngoài cây KOOLA_Studio**: clone `repo/` và worktree `w/` ở `%TEMP%\ke\<mã>\`, `<mã>` là 8 ký tự hex xác định từ (vòng, bài, arm, lần) nên cùng khoá luôn ra cùng thư mục (tên ngắn vì Windows giới hạn đường dẫn; thư mục đã có khi lượt bắt đầu bị xoá trước) (nếu TEMP nằm trong cây KOOLA_Studio thì lượt thử báo lỗi). Kết quả, log, `studio.db`, `projects/`, `user/` vẫn ở `.studio/evals/<vòng>/<bài>/<arm>-<lần>/`. Dọn xong là xoá thư mục tạm, trừ khi có `--keep` (khi đó đường dẫn được ghi trong `attempt.log` và trường `work_root` của `result.json`). `eval run` kiểm một lần trước mọi lượt rằng thư mục tạm nằm ngoài cây này và dừng ngay nếu không. Đây không phải sandbox hệ điều hành: agent biết đường dẫn tuyệt đối vẫn đọc được file ngoài thư mục làm việc.
- **Phát hiện (không chặn) lộ lời giải**: sau mỗi lượt, `eval attempt` quét đầu vào các lần gọi tool trong `events.jsonl` tìm đường dẫn tuyệt đối của repo nguồn bài, của cây KOOLA_Studio và chuỗi `evals/tasks` (không phân biệt hoa/thường, `\` hay `/`, cả dạng Git Bash `/d/...`). Có thì ghi tối đa 10 đoạn trích ngắn vào `leak_suspects` của `result.json`; `report` hiện cột `⚠ lộ` theo arm, dấu `⚠` trong ma trận bài × arm và liệt kê các lượt bị cờ. Cờ KHÔNG đổi `outcome`: hãy xem các lượt bị cờ và loại chúng khỏi kết luận. Để môi trường không tự lộ cây KOOLA_Studio, tiến trình lượt thử bị bỏ các biến `CARGO_*` (trừ `CARGO_HOME`); vẫn nên chạy `eval run` bằng `target/debug/studio.exe` (hoặc bản release) chứ không qua `cargo run`.
- Lượt thử KHÔNG nạp MCP server nào ngoài MCP của chính studio, trừ khi arm khai `mcp_toml`. `.mcp.json` hay `.claude/settings*.json` nằm trong clone không được nạp (runner dùng `settingSources: []`).
- `forbid` so khớp trên tên file thật (kể cả tên không-ASCII), không phải tên bị git escape.
- `eval check` và `eval report` không gọi model ($0). `eval run` và `eval label` TỐN TIỀN; `eval run` buộc phải có `--max-usd`.

## Bài (`evals/tasks/<mã>/`)

`<mã>` là tên thư mục, chỉ gồm `[a-z0-9-]`. Chỉ bài mẫu `todo-*` được commit; mọi bài khác (và `evals/lessons/*`, `evals/candidates.md`) nằm trong `.gitignore` vì test ẩn lấy từ repo thật là code riêng.

```
evals/tasks/todo-reopen/
  task.toml
  hidden/test/eval-hidden.test.js   # test ẩn; chép đè lên gốc worktree lúc chấm, giữ nguyên đường dẫn tương đối
  solution.patch                    # lời giải tham chiếu (bài tổng hợp)
```

`task.toml`:

| khoá | ý nghĩa |
|---|---|
| `title`, `prompt` | tiêu đề; `prompt` được gửi nguyên văn làm tin nhắn của người dùng |
| `repo` | repo nguồn (tương đối thì tính từ thư mục gốc KOOLA_Studio, nơi chạy CLI) |
| `repo_key` | tuỳ chọn; mặc định là tên thư mục repo viết thường. Dùng để tìm `evals/lessons/<repo_key>.lessons.md` |
| `commit`, `base_branch` | commit xuất phát; nhánh `base_branch` được tạo tại `commit` trong bản clone |
| `test_command` | lệnh test của project (agent thấy) |
| `setup_command`, `copy_files` | tuỳ chọn, như trong `projects/<mã>.toml` |
| `grade_command`, `grade_timeout_secs` | lệnh chấm chạy sau khi chép `hidden/` vào worktree (mặc định hạn 600 giây) |
| `forbid` | glob (`*`, `**`, `?`, đường dẫn tính từ gốc repo); đụng file nào khớp thì outcome là `forbidden` |
| `solution` hoặc `solution_patch` | đúng một trong hai để `eval check` chạy: commit-ish có cây là lời giải (repo thật), hoặc file patch trong thư mục bài áp lên `commit` (bài tổng hợp) |
| `difficulty`, `tags` | tuỳ chọn; `--task` nhận mã bài hoặc thẻ (ví dụ `smoke`) |

Thư mục `hidden/` bắt buộc và không được rỗng.

### Quy tắc viết prompt

**Prompt phải nêu mọi hợp đồng mà test ẩn kiểm**: tên hàm, tham số, giá trị trả về, regex của thông báo lỗi, thứ tự sắp xếp, trường hợp biên, điều gì KHÔNG được xuất hiện. Test ẩn chỉ được kiểm điều prompt đã nói; nếu không, một lượt thất bại chỉ cho thấy agent đoán sai đề chứ không cho thấy hướng dẫn hay bài học có tác dụng. Viết prompt đúng giọng người dùng (tiếng Việt, nói điều muốn chứ không mô tả cách cài) và kết thúc bằng lời nhờ thêm test. Đừng nhắc đường dẫn file test ẩn (CLI sẽ cảnh báo).

## Arm (`evals/arms.toml`)

Mỗi `[arms.<tên>]` là một cách cấu hình team:

- `trust_repo_guidance`: nạp `CLAUDE.md`/`AGENTS.md` của repo vào prompt agent (mặc định `true`).
- `lessons`: chép `evals/lessons/<repo_key>.lessons.md` thành bài học của project eval nếu file có (mặc định `true`). Định dạng file như `projects/<mã>.lessons.md` của app (mục "Đang dùng" được nạp).
- `team` (mặc định `coding`).
- `agents_overlay`: thư mục các file agent `.md` chép đè lên agent của người dùng, ví dụ để đổi model của một vai. Đường dẫn tương đối tính từ thư mục `evals/`.
- `mcp_toml`: file chép thành `mcp.toml` dùng chung của lượt thử. Mặc định lượt thử KHÔNG có MCP dùng chung nào. **Cảnh báo:** đừng bao giờ cho một arm MCP `codebase-retrieval` (context engine) trỏ vào repo nguồn: nó lập chỉ mục HEAD của repo nguồn, tức là chứa luôn lời giải, và phá hỏng việc giấu đáp án.

Lưu ý: arm `guidance` chỉ khác `baseline` khi repo ở `commit` có `CLAUDE.md`/`AGENTS.md` (hướng dẫn nằm trong clone, nên phải được commit từ trước `commit`) hoặc có file bài học trong `evals/lessons/`.

## Lệnh

```
studio eval check [--task X]... [--paths-only]
```
`--paths-only` chỉ in bảng độ dài đường dẫn (không clone, không chạy test, vài giây): xem đoạn "Đường dẫn dài trên Windows" bên dưới.

Kiểm bài ($0): clone ở `commit`, chạy `setup_command`, chép test ẩn và chạy `grade_command` (phải THẤT BẠI), đưa về gốc rồi áp lời giải và chấm lại (phải ĐẠT). In bảng `gốc FAIL✓ / lời giải PASS✓`, cảnh báo nếu lời giải đụng file `forbid`. Thoát khác 0 nếu có bài không hợp lệ.

```
studio eval run --max-usd 20 [--task X]... [--arm Y]... [--attempt-max-usd 4] [--rerun-disagreements 2] [--round tên] [--timeout-min 40] [--keep]
```
Chạy theo thứ tự bài trước, arm xen kẽ (t1/a, t1/b, t2/a...), nên dừng vì chạm trần vẫn còn các cặp cân bằng. Mỗi lượt là một tiến trình con (`studio eval attempt`, ẩn khỏi help); log stderr của nó nằm ở `<vòng>/<bài>/<arm>-<lần>/attempt.log`. Quá hạn thì dừng; nếu vẫn treo thì kill cả cây tiến trình sau hạn cứng = `--timeout-min` + 90 giây chờ dừng + 60 giây chốt + `grade_timeout_secs` của bài + 5 phút đệm (thông báo `bị kill sau N phút` ghi số thật). Chạy lại cùng `--round` thì làm tiếp: lượt nào đã có dòng trong `results.jsonl` được bỏ qua. Thư mục lượt dở (chưa có dòng): TRƯỚC khi quyết định lượt nào được bắt đầu, mọi thư mục dở của các lượt đã lên kế hoạch được xử lý: nếu có `result.json` đọc được thì dùng nó, KHÔNG chạy lại; nếu không thì chi phí trong `studio.db` của nó (đọc cả phần còn nằm trong file `-wal` sau khi bị kill) được ghi vào `<vòng>/aborted.jsonl` (bài, arm, lượt, `cost_usd` đã ghi, `cost_for_cap`, `unrecorded_runs`, lý do), rồi thư mục bị xoá và lượt chạy lại. Chi phí này luôn được ghi, kể cả khi lượt đó sau đó bị bỏ qua vì chạm trần; nó tính vào trần vòng và hiện trong `report` ("Chi phí lượt bị gián đoạn"). Sau lượt đầu, bài nào các arm bất đồng về pass/fail sẽ chạy thêm `--rerun-disagreements` lượt cho mỗi arm (vẫn dưới trần). Cuối cùng in báo cáo.

Kết quả mỗi lượt (`result.json`, một dòng trong `results.jsonl`) có `outcome` theo thứ tự ưu tiên: `error` > `timeout` > `over_budget` > `no_plan` > `no_workspace` > `forbidden` > `failed_tests` > `not_ready` (test ẩn đạt nhưng việc chưa `ready`) > `passed`. Chỉ `passed` mới tính là đạt.

Lỗi của engine/harness là `error`, không đổ cho agent: nếu lead đã đề xuất kế hoạch mà engine không bao giờ khởi chạy lượt thực hiện (ví dụ `git worktree add` lỗi lúc tự duyệt), lượt thử là `error` với `error` = "kế hoạch không khởi chạy được (engine): <chi tiết>". `eval attempt` chỉ quan sát, không bao giờ tự duyệt hay thử lại (giống app ở nấc 2): nó chờ trong khi lượt chat của lead còn chạy, khi đã có dòng việc cho kế hoạch (đang tạo việc/chạy `setup_command` như `npm ci`, trần của engine 15 phút + 2 phút đệm) và khi kế hoạch đã `approved` mà chưa có `execution_run`; tất cả đều giới hạn bởi hạn chót của lượt thử (hết hạn khi đang setup là `timeout`, không phải `error`). Engine duyệt kế hoạch nguyên tử (`proposed` → `approving` → `approved` kèm `execution_run`); duyệt thất bại thì kế hoạch quay về `proposed` và lý do được ghi vào `plans.approve_error` (cột trong DB của lượt thử). Khi lượt chat đã xong và kế hoạch mới nhất đang `proposed` mà có `approve_error` thì kết luận không khởi chạy NGAY; không có `approve_error` thì chỉ kết luận sau 60 giây ân hạn (engine chưa bắt đầu duyệt). `<chi tiết>` là `approve_error` của kế hoạch mới nhất (tối đa 400 ký tự cuối); trống thì ghi "không ghi nhận lỗi duyệt nào (approve_error trống)". Không còn đọc `attempt.log` hay cảnh báo của engine. `no_workspace` chỉ còn dành cho trường hợp lượt thực hiện đã chạy nhưng không có thư mục việc.

### Đường dẫn dài trên Windows

Worktree của agent nằm ở `<gốc>\w\.tasks\e\<tên việc>\<file>` (tên việc do lead đặt, tối đa 60 ký tự). Git trong clone bật `core.longpaths=true` (chỉ cấu hình cục bộ của clone, không đụng cấu hình toàn cục), nhưng ta vẫn áp giới hạn cổ điển (file ≤ 259, thư mục ≤ 247 ký tự) vì Git Bash, npm, script node có thể không chịu đường dẫn dài. Trước khi tốn tiền, `eval run` (mọi bài × arm được chọn) và `eval check` (từng bài, báo như lỗi của bài) tính: đường dẫn dài nhất trong cây ở `commit` và test ẩn (`git ls-tree`, chỉ đọc) + tiền tố worktree trường hợp xấu nhất (độ dài `%TEMP%\ke\<mã>` + `\w\.tasks\e\` + 60 + 1). Bài nào vượt thì `eval run` dừng ngay với thông báo từng bài (đường dẫn dài nhất, độ dài, tiền tố, tổng, giới hạn) và chưa lượt nào chạy. Cách sửa: rút ngắn `TEMP`/`TMP`. Chỉ áp dụng trên Windows.

```
studio eval report <vòng>
```
Bảng theo arm (số lượt, % đạt, $ trung bình, phút trung vị, vòng coder, review từ chối, test lỗi, phân bố outcome), ma trận bài × arm (`2/3 ✓ $1.20`; ✓ khi đạt quá nửa số lượt), danh sách bài các arm bất đồng, tổng chi phí và đếm nhãn MAST nếu có `labels.jsonl`. In ra stdout và ghi `<vòng>/report.md`.

```
studio eval label <vòng> [--max-usd 1.0]
```
Với mỗi lượt không đạt chưa có nhãn, dựng bản tóm tắt (≤ 12k ký tự) rồi nhờ agent `evals/agents/eval-labeler.md` (không tool, model khai trong chính file đó (Haiku), trần 0,2 USD mỗi lượt) chọn một mode lỗi MAST (FM-1.1 ... FM-3.3, cộng `ENV` cho lỗi môi trường/harness và `OTHER`). Ghi vào `<vòng>/labels.jsonl`. Agent này cố ý nằm ở `evals/agents/`, không nằm trong `agents/`, để không hiện trong danh sách vai của app.

## Chi phí

Một lượt thử là cả một phiên làm việc của team (lead + coder + tester + reviewer, nhiều vòng sửa), cỡ vài USD với model mặc định; trần mỗi lượt là `--attempt-max-usd`. Số lượt của một vòng là `bài × arm` cộng các lượt chạy lại khi arm bất đồng, nên luôn đặt `--max-usd` vừa đủ và bắt đầu bằng `--task smoke` với ít bài. `eval check` luôn miễn phí; hãy chạy nó mỗi khi thêm hoặc sửa bài.

### Trần chi phí: chính xác nó đảm bảo gì

- Chi phí của một lượt chạy chỉ biết khi lượt đó KẾT THÚC. Vì vậy một lượt thử có thể vượt `--attempt-max-usd` nhiều nhất bằng ngân sách của các lượt chạy đang chạy lúc nó vượt trần (trần của engine: lead chat $3, lead thực hiện $5, mỗi lượt con $2). Đây không phải trần cứng.
- Lượt thử kiểm chi phí trong DB riêng sau MỖI lượt chạy xong ở mọi giai đoạn (sau chat đầu, sau lượt nhắc, trước khi chờ thực hiện, và liên tục khi chờ). Vượt trần thì dừng mọi lượt đang chạy và outcome là `over_budget`; một lượt đã xong mà tổng vẫn vượt trần cũng chấm là `over_budget`.
- Trần cả vòng: một lượt chỉ được bắt đầu khi `đã tính + --attempt-max-usd ≤ --max-usd`. "Đã tính" = phần chi phí ĐÃ GHI cộng, cho MỖI lượt chạy chưa ghi chi phí (`runs.cost_usd` rỗng: bị hủy cứng, bị kill giữa chừng, còn `running` trong DB của lượt đã chết), ngân sách tối đa của loại lượt đó: chat của lead $3, thực hiện của lead $5, lượt con $2 (loại xác định từ `parent_run_id` và `turn` trong `studio.db`; không xác định được thì $5). Cách tính này áp dụng cho kết quả `cost_incomplete`, kết quả lượt bị kill và các lượt bị gián đoạn trong `aborted.jsonl`. Kết quả cũ chưa có `cost_for_cap` thì tính `max(cost_usd, --attempt-max-usd)`. Với giả định mỗi lượt chạy không vượt ngân sách của engine, tổng chi phí thật của vòng không vượt `--max-usd` quá phần các lượt chạy đang chạy lúc lượt thử CUỐI vượt trần của nó (chi phí vượt của các lượt thử trước đã nằm trong "đã tính"). `--max-usd` và `--attempt-max-usd` phải là số hữu hạn > 0 và `--attempt-max-usd ≤ --max-usd`.
- Trần có tính cộng dồn qua các lần chạy lại cùng `--round` (kết quả cũ trong vòng đó được tính).
- `cost_incomplete = true` khi có lượt chạy chưa báo chi phí (bị hủy hoặc kill) hoặc lượt thử bị kill hẳn: khi đó `cost_usd` là phần ĐÃ GHI (cận dưới, giữ nguyên số thật), `runs_without_cost` là số lượt chạy chưa ghi và `cost_for_cap` là số tính vào trần (đã ghi + ngân sách tối đa của các lượt chưa ghi). `report` hiện "chi phí thật ≥ $x (y lượt chạy chưa ghi chi phí)" và tổng `cost_for_cap`. Đọc DB sau khi bị kill dùng chế độ mở đọc-ghi bình thường để lấy cả dòng còn trong `-wal`.
- `result.json` của lượt là nguồn kết quả chính; dòng JSON cuối của stdout chỉ là dự phòng. Mỗi lượt thử chạy trong một Job Object của Windows (`KILL_ON_JOB_CLOSE`): nếu `eval run` bị kill thì cả cây tiến trình của lượt (kể cả cháu mồ côi như `claude.exe`) chết theo, nên không còn tiêu tiền ngầm.
- `eval label` cộng cả chi phí của lượt gán nhãn kết thúc bằng lỗi vào `--max-usd` của nó.
