# Bộ đánh giá (`studio eval`)

Mục đích: đo xem hướng dẫn repo (`CLAUDE.md`/`AGENTS.md`), bài học đã duyệt và (sau này) lựa chọn model có giúp team làm đúng hơn không. Mỗi lượt thử chạy team thật theo đúng luồng của app (hội thoại, kế hoạch tự duyệt ở nấc 2, giao việc, `request_merge`) trên một bài có **test ẩn** mà agent không thấy, rồi chấm bằng test ẩn đó.

Code nằm ở `crates/studio-cli/src/eval/`; mọi thứ ở đây (bài, arm, bài học mẫu, agent gán nhãn) là dữ liệu. Kết quả ghi vào `.studio/evals/<vòng>/` (đã nằm trong `.gitignore`).

## An toàn

- Mỗi lượt thử có DB riêng, thư mục `projects/` riêng, `agents/`, `teams/` riêng và một bản clone riêng của repo. Không đụng `.studio/cli.db`, `projects/` hay repo nguồn.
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
- `mcp_toml`: file chép thành `mcp.toml` dùng chung của lượt thử. Mặc định lượt thử KHÔNG có MCP dùng chung nào.

Lưu ý: arm `guidance` chỉ khác `baseline` khi repo ở `commit` có `CLAUDE.md`/`AGENTS.md` (hướng dẫn nằm trong clone, nên phải được commit từ trước `commit`) hoặc có file bài học trong `evals/lessons/`.

## Lệnh

```
studio eval check [--task X]...
```
Kiểm bài ($0): clone ở `commit`, chạy `setup_command`, chép test ẩn và chạy `grade_command` (phải THẤT BẠI), đưa về gốc rồi áp lời giải và chấm lại (phải ĐẠT). In bảng `gốc FAIL✓ / lời giải PASS✓`, cảnh báo nếu lời giải đụng file `forbid`. Thoát khác 0 nếu có bài không hợp lệ.

```
studio eval run --max-usd 20 [--task X]... [--arm Y]... [--attempt-max-usd 4] [--rerun-disagreements 2] [--round tên] [--timeout-min 40] [--keep]
```
Chạy theo thứ tự bài trước, arm xen kẽ (t1/a, t1/b, t2/a...), nên dừng vì chạm trần vẫn còn các cặp cân bằng. Mỗi lượt là một tiến trình con (`studio eval attempt`, ẩn khỏi help); log stderr của nó nằm ở `<vòng>/<bài>/<arm>-<lần>/attempt.log`. Quá hạn + 10 phút thì kill cả cây tiến trình. Chạy lại cùng `--round` thì làm tiếp: lượt nào đã có dòng trong `results.jsonl` được bỏ qua. Sau lượt đầu, bài nào các arm bất đồng về pass/fail sẽ chạy thêm `--rerun-disagreements` lượt cho mỗi arm (vẫn dưới trần). Cuối cùng in báo cáo.

Kết quả mỗi lượt (`result.json`, một dòng trong `results.jsonl`) có `outcome` theo thứ tự ưu tiên: `error` > `timeout` > `over_budget` > `no_plan` > `no_workspace` > `forbidden` > `failed_tests` > `not_ready` (test ẩn đạt nhưng việc chưa `ready`) > `passed`. Chỉ `passed` mới tính là đạt.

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
