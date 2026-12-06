// Hiển thị sự kiện của lượt chạy, dùng chung cho khung chat và tab Team.

import type { McpServerState, RunEvent } from "./api";

/** `mcp__studio__x` -> "studio.x"; `mcp__a__b` -> "a › b"; tên khác giữ nguyên. */
export function toolLabel(name: string): string {
  if (name.startsWith("mcp__studio__")) return name.replace(/^mcp__studio__/, "studio.");
  if (name.startsWith("mcp__")) {
    const rest = name.slice(5);
    const i = rest.indexOf("__");
    if (i > 0 && i + 2 < rest.length) return `${rest.slice(0, i)} › ${rest.slice(i + 2)}`;
  }
  return name;
}

function mcpSummary(s: McpServerState): string {
  switch (s.status) {
    case "connected": return typeof s.tools === "number" ? `${s.name} ✓ ${s.tools} tool` : `${s.name} ✓`;
    case "pending": return `${s.name} … đang kết nối`;
    case "needs-auth": return `${s.name} ✗ cần đăng nhập`;
    case "failed": return `${s.name} ✗ lỗi`;
    case "skipped": return `${s.name} bỏ qua`;
    case "disabled": return `${s.name} tắt`;
  }
}

/** Dòng cảnh báo cho server không dùng được trong lượt này. */
export function mcpWarnings(servers: McpServerState[]): string[] {
  const out: string[] = [];
  for (const s of servers) {
    if (s.status === "failed") out.push(`MCP '${s.name}' không kết nối được: ${s.error ?? "không rõ lỗi"} — lượt vẫn chạy nhưng không có tool này`);
    else if (s.status === "needs-auth") out.push(`MCP '${s.name}' cần đăng nhập: mở \`claude\` → \`/mcp\` → Authenticate`);
    else if (s.status === "skipped") out.push(`MCP '${s.name}' bị bỏ qua: ${s.error ?? "không rõ lý do"}`);
  }
  return out;
}

export function describe(ev: RunEvent): string {
  switch (ev.type) {
    case "text": return ev.text;
    case "tool_use": return `→ ${toolLabel(ev.name)} ${JSON.stringify(ev.input).slice(0, 160)}`;
    case "tool_result": return ev.is_error ? `✗ ${ev.content.slice(0, 160)}` : "";
    case "usage": return "";
    case "done": return `Xong: ${ev.num_turns} lượt · ${(ev.duration_ms / 1000).toFixed(0)}s · ${ev.cost_usd != null ? `$${ev.cost_usd.toFixed(4)}` : "chưa rõ chi phí"}`;
    case "error": return `Lỗi: ${ev.message}`;
    case "mcp_status": return ev.servers.length ? `MCP: ${ev.servers.map(mcpSummary).join(" · ")}` : "";
    case "notice": return ev.message;
  }
}

export const eventKey = (ev: RunEvent) => `${ev.run_id}:${ev.seq}`;

export function mergeEvents(a: RunEvent[], b: RunEvent[]): RunEvent[] {
  const m = new Map<string, RunEvent>();
  for (const ev of [...a, ...b]) m.set(eventKey(ev), ev);
  return [...m.values()];
}

export interface EventLine { key: string; ev: RunEvent; cls: string; text: string }

/**
 * Các dòng hiển thị của một danh sách sự kiện. Mọi `mcp_status` của cùng một lượt chạy gộp thành MỘT dòng
 * (trạng thái mới nhất của từng server, đặt ở vị trí của sự kiện đầu tiên) kèm dòng `.warn` cho server lỗi.
 */
export function eventLines(events: RunEvent[]): EventLine[] {
  const latest = new Map<string, Map<string, McpServerState>>();
  for (const ev of events) {
    if (ev.type !== "mcp_status") continue;
    const m = latest.get(ev.run_id) ?? new Map<string, McpServerState>();
    for (const s of ev.servers) m.set(s.name, s);
    latest.set(ev.run_id, m);
  }
  const shown = new Set<string>();
  const out: EventLine[] = [];
  for (const ev of events) {
    if (ev.type === "mcp_status") {
      if (shown.has(ev.run_id)) continue;
      shown.add(ev.run_id);
      const servers = [...(latest.get(ev.run_id)?.values() ?? [])];
      const merged: RunEvent = { ...ev, servers };
      const text = describe(merged);
      if (text) out.push({ key: eventKey(ev), ev, cls: "mcp_status", text });
      mcpWarnings(servers).forEach((w, i) => out.push({ key: `${eventKey(ev)}:w${i}`, ev, cls: "warn", text: w }));
      continue;
    }
    const text = describe(ev);
    if (text) out.push({ key: eventKey(ev), ev, cls: ev.type === "notice" ? "warn" : ev.type, text });
  }
  return out;
}
