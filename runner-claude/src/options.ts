// Tuỳ chọn SDK suy ra từ RunRequest (tách riêng để test được, main.ts chạy ngay khi import).

import type { RunRequest } from "./protocol.js";

/** Thư mục đọc thêm: chỉ đặt `additionalDirectories` khi có ít nhất một đường dẫn. */
export function readDirOptions(req: Pick<RunRequest, "read_dirs">): { additionalDirectories?: string[] } {
  const dirs = Array.isArray(req.read_dirs) ? req.read_dirs.filter((d) => typeof d === "string" && d !== "") : [];
  return dirs.length > 0 ? { additionalDirectories: dirs } : {};
}

/** Tên server nội bộ của Studio: server ngoài không được trùng. */
export const STUDIO_SERVER = "studio";

type SdkMcpServer =
  | { type: "http" | "sse"; url: string; headers?: Record<string, string>; alwaysLoad?: boolean }
  | { type: "stdio"; command: string; args?: string[]; env?: Record<string, string>; alwaysLoad?: boolean };

const nonEmpty = <T extends object>(o: T | undefined | null): o is T => Boolean(o) && Object.keys(o as object).length > 0;

/**
 * Đổi `mcp_servers` của RunRequest thành `mcpServers` của SDK. Chỉ đặt alwaysLoad khi true; bỏ headers/env/args rỗng.
 * Server tên `studio` (không phân biệt hoa thường) bị bỏ và ghi chú, vì tên đó thuộc về server nội bộ.
 */
export function mapExternalMcp(
  servers: RunRequest["mcp_servers"],
  log: (msg: string) => void = () => {},
): Record<string, SdkMcpServer> {
  const out: Record<string, SdkMcpServer> = {};
  for (const [name, s] of Object.entries(servers ?? {})) {
    if (name.toLowerCase() === STUDIO_SERVER) {
      log(`bỏ qua MCP server ngoài tên "${name}": trùng tên server nội bộ`);
      continue;
    }
    if (s.type === "stdio") {
      out[name] = {
        type: "stdio",
        command: s.command,
        ...(s.args && s.args.length > 0 ? { args: s.args } : {}),
        ...(nonEmpty(s.env) ? { env: s.env } : {}),
        ...(s.always_load === true ? { alwaysLoad: true } : {}),
      };
    } else {
      out[name] = {
        type: s.type,
        url: s.url,
        ...(nonEmpty(s.headers) ? { headers: s.headers } : {}),
        ...(s.always_load === true ? { alwaysLoad: true } : {}),
      };
    }
  }
  return out;
}

/** Tool được phép cho các server ngoài: `mcp__<name>` cho phép mọi tool của server đó. */
export function externalAllowedTools(names: string[]): string[] {
  return names.map((n) => `mcp__${n}`);
}

/** Tóm tắt danh sách tool của một server: số tool và cờ chỉ-đọc (xem `tools_read_only` trong protocol.ts). */
export function summarizeTools(
  tools: { annotations?: { readOnly?: boolean } }[] | undefined,
): { tools?: number; tools_read_only?: boolean } {
  if (!Array.isArray(tools)) return {};
  return { tools: tools.length, tools_read_only: tools.length > 0 && tools.every((t) => t.annotations?.readOnly === true) };
}
