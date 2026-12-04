// Tuỳ chọn SDK suy ra từ RunRequest (tách riêng để test được, main.ts chạy ngay khi import).

import type { RunRequest } from "./protocol.js";

/** Thư mục đọc thêm: chỉ đặt `additionalDirectories` khi có ít nhất một đường dẫn. */
export function readDirOptions(req: Pick<RunRequest, "read_dirs">): { additionalDirectories?: string[] } {
  const dirs = Array.isArray(req.read_dirs) ? req.read_dirs.filter((d) => typeof d === "string" && d !== "") : [];
  return dirs.length > 0 ? { additionalDirectories: dirs } : {};
}
