// Runner: đọc RunRequest (dòng đầu stdin) và lệnh điều khiển (các dòng sau), chạy Claude Agent SDK,
// ghi RunEvent ra stdout. Lõi nằm ở run.ts (tiêm được query/stdin/stdout để test).

import { query } from "@anthropic-ai/claude-agent-sdk";
import type { RunEvent, RunnerHello } from "./protocol.js";
import { runOnce } from "./run.js";

function emit(ev: RunEvent | RunnerHello): void {
  process.stdout.write(JSON.stringify(ev) + "\n");
}

runOnce({
  query,
  stdin: process.stdin,
  emit,
  log: (msg) => process.stderr.write(`${msg}\n`),
  env: process.env,
})
  .then((code) => {
    process.exitCode = code;
  })
  .catch((err: unknown) => {
    emit({ type: "error", message: err instanceof Error ? err.message : String(err) });
    process.exitCode = 1;
  })
  .finally(() => {
    // Rust giữ stdin mở tới khi nhận sự kiện kết thúc: đóng phía mình để tiến trình thoát được,
    // và đặt hạn chót phòng khi còn handle nào đó giữ vòng lặp sự kiện.
    process.stdin.destroy();
    setTimeout(() => process.exit(), 5000).unref();
  });
