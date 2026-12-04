// Hiển thị sự kiện của lượt chạy, dùng chung cho khung chat và tab Team.

import type { RunEvent } from "./api";

export function describe(ev: RunEvent): string {
  switch (ev.type) {
    case "text": return ev.text;
    case "tool_use": {
      const name = ev.name.replace(/^mcp__studio__/, "studio.");
      return `→ ${name} ${JSON.stringify(ev.input).slice(0, 160)}`;
    }
    case "tool_result": return ev.is_error ? `✗ ${ev.content.slice(0, 160)}` : "";
    case "usage": return "";
    case "done": return `Xong: ${ev.num_turns} lượt · ${(ev.duration_ms / 1000).toFixed(0)}s · ${ev.cost_usd != null ? `$${ev.cost_usd.toFixed(4)}` : "chưa rõ chi phí"}`;
    case "error": return `Lỗi: ${ev.message}`;
  }
}

export const eventKey = (ev: RunEvent) => `${ev.run_id}:${ev.seq}`;

export function mergeEvents(a: RunEvent[], b: RunEvent[]): RunEvent[] {
  const m = new Map<string, RunEvent>();
  for (const ev of [...a, ...b]) m.set(eventKey(ev), ev);
  return [...m.values()];
}
