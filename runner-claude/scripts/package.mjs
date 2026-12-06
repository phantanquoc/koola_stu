// Đóng gói runner thành một file chạy độc lập (Node Single Executable Application),
// để máy người dùng không cần cài Node. Kết quả đặt đúng tên sidecar mà Tauri yêu cầu:
//   app/src-tauri/binaries/runner-claude-<target-triple>[.exe]
//
// Claude Code (claude.exe của Agent SDK) KHÔNG nằm trong file này; app chỉ đường tới nó
// qua biến STUDIO_CLAUDE_EXE.
//
// Phiên bản claude.exe: SDK 0.3.x đưa `mcpServers` cho Claude Code qua `initialize` (stdin, mặc định của SDK), cần Claude Code >= 2.1.326.
// Bản kèm app (tauri.with-claude.conf.json) là claude.exe lấy từ chính gói SDK này nên luôn đạt. Bản nhẹ để người dùng tự đặt
// STUDIO_CLAUDE_EXE có thể cũ hơn: phía Rust kiểm bản claude.exe >= 2.1.326 trước khi chạy runner và báo "cập nhật Claude Code"
// nếu không đạt, nên runner không đọc phiên bản và không có đường dự phòng `--mcp-config`.

import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync, writeFileSync, statSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { build as esbuild } from "esbuild";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const build = path.join(root, "build");
const run = (cmd, args) => execFileSync(cmd, args, { cwd: root, stdio: "inherit", shell: process.platform === "win32" });

// Tên sidecar phải khớp `externalBin` của Tauri theo ĐÍCH build. `tauri build --target …` đặt TAURI_ENV_TARGET_TRIPLE cho
// beforeBuildCommand; không có thì dùng triple của máy chạy (`rustc -vV`). Lưu ý: file chép từ node của máy này, nên đích
// khác hệ điều hành/kiến trúc với máy build thì phải chạy bước này trên đúng đích đó.
const triple = process.env.TAURI_ENV_TARGET_TRIPLE || execFileSync("rustc", ["-vV"], { encoding: "utf8" }).match(/^host: (.+)$/m)?.[1];
if (!triple) throw new Error("không đọc được target triple (TAURI_ENV_TARGET_TRIPLE hoặc `rustc -vV`)");
const exe = process.platform === "win32" ? ".exe" : "";

mkdirSync(build, { recursive: true });
run("npx", ["tsc", "-p", "."]);
await esbuild({
  entryPoints: [path.join(root, "dist", "main.js")],
  bundle: true,
  platform: "node",
  target: "node22",
  format: "cjs",
  outfile: path.join(build, "runner.cjs"),
  logLevel: "warning",
  // SDK gọi createRequire(import.meta.url) lúc nạp; bản CJS không có import.meta.
  define: { "import.meta.url": "__import_meta_url" },
  banner: { js: "const __import_meta_url = require('node:url').pathToFileURL(__filename).href;" },
});

const seaConfig = path.join(build, "sea-config.json");
writeFileSync(seaConfig, JSON.stringify({
  main: path.join(build, "runner.cjs"),
  output: path.join(build, "sea-prep.blob"),
  disableExperimentalSEAWarning: true,
  useCodeCache: false,
}));
execFileSync(process.execPath, ["--experimental-sea-config", seaConfig], { stdio: "inherit" });

const outDir = path.join(root, "..", "app", "src-tauri", "binaries");
mkdirSync(outDir, { recursive: true });
const out = path.join(outDir, `runner-claude-${triple}${exe}`);
copyFileSync(process.execPath, out);
run("npx", [
  "postject", out, "NODE_SEA_BLOB", path.join(build, "sea-prep.blob"),
  "--sentinel-fuse", "NODE_SEA_FUSE_fce680ab2cc467b6e072b8b5df1996b2",
  ...(process.platform === "darwin" ? ["--macho-segment-name", "NODE_SEA"] : []),
]);
console.log(`runner đóng gói: ${out} (${(statSync(out).size / 1e6).toFixed(1)} MB)`);
