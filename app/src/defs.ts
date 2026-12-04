// Phần dùng chung của màn hình cài đặt Team và Vai: nhãn, công cụ, kiểm tra nhanh phía giao diện.
// Backend mới là nơi quyết định; các hàm kiểm tra ở đây chỉ để người dùng thấy vấn đề sớm.

import { useEffect, useRef, type RefObject } from "react";
import type { DefSource } from "./api";

export const SOURCE_LABEL: Record<DefSource, string> = {
  builtin: "mặc định",
  modified: "đã sửa",
  custom: "tự tạo",
};

export const MODELS: { id: string; label: string }[] = [
  { id: "claude-opus-5-5", label: "Opus 5.5" },
  { id: "claude-sonnet-5-5", label: "Sonnet 5.5" },
  { id: "claude-haiku-5-5", label: "Haiku 5.5" },
  { id: "claude-fable-5-2", label: "Fable 5.2" },
];

export const modelLabel = (id: string) => MODELS.find((m) => m.id === id)?.label ?? id;

export const EFFORTS = ["low", "medium", "high", "xhigh", "max"];

/** Nhãn năng lực mà backend trả về; giao diện không tự tính lại. */
export const CAP_WRITE = "viết code";
export const CAP_READONLY = "chỉ đọc";

/** Danh sách công cụ gán được lấy từ backend (api.agentTools); ở đây chỉ giữ lời giải thích tiếng Việt theo tên. */
export const TOOL_NOTES: Record<string, string> = {
  Read: "đọc file",
  Write: "tạo/ghi file — có quyền sửa",
  Edit: "sửa file có sẵn — có quyền sửa",
  Glob: "tìm file theo mẫu tên",
  Grep: "tìm nội dung trong file",
  Bash: "chạy lệnh trong terminal — có quyền chạy lệnh",
  WebSearch: "tìm kiếm trên web",
  WebFetch: "tải và đọc một trang web",
  "studio.list_team": "xem các thành viên trong team (dành cho lead)",
  "studio.create_workspace": "tạo workspace/worktree cho một việc (dành cho lead)",
  "studio.list_workspaces": "liệt kê workspace (dành cho lead)",
  "studio.workspace_diff": "xem thay đổi của workspace (dành cho lead, reviewer)",
  "studio.request_merge": "đề nghị merge workspace (dành cho lead)",
  "studio.assign_task": "giao việc cho thành viên (dành cho lead)",
  "studio.wait_task": "chờ thành viên làm xong (dành cho lead)",
  "studio.send_message": "gửi tin nhắn cho agent khác (dành cho lead)",
  "studio.read_messages": "đọc tin nhắn từ agent khác (dành cho lead)",
};

export const toolNote = (id: string) => TOOL_NOTES[id] ?? "công cụ do studio cung cấp (chưa có mô tả)";

export const TOOL_PRESETS: { id: string; label: string; tools: string[] }[] = [
  { id: "lead-code", label: "Điều phối team code", tools: ["Read", "Glob", "Grep", "studio.list_team", "studio.create_workspace", "studio.list_workspaces", "studio.assign_task", "studio.wait_task", "studio.workspace_diff", "studio.request_merge"] },
  { id: "lead-report", label: "Điều phối team báo cáo", tools: ["Read", "Write", "Glob", "studio.list_team", "studio.assign_task", "studio.wait_task", "studio.send_message", "studio.read_messages"] },
  { id: "coder", label: "Viết code", tools: ["Read", "Write", "Edit", "Glob", "Grep", "Bash"] },
  { id: "tester", label: "Kiểm thử", tools: ["Read", "Glob", "Grep", "Bash"] },
  { id: "reviewer", label: "Review chỉ đọc", tools: ["Read", "Glob", "Grep", "studio.workspace_diff"] },
  { id: "web", label: "Nghiên cứu web", tools: ["WebSearch", "WebFetch", "Read", "Write"] },
];

export const sameSet = (a: string[], b: string[]) => {
  const sa = new Set(a);
  const sb = new Set(b);
  return sa.size === sb.size && [...sa].every((x) => sb.has(x));
};

/** Preset cùng danh sách công cụ thiếu (không có trong danh sách backend); missing rỗng nghĩa là dùng được. */
export const presetAvailability = (allowed: string[]) =>
  TOOL_PRESETS.map((p) => ({ preset: p, missing: p.tools.filter((t) => !allowed.includes(t)) }));

/** Mã của preset dùng được khớp đúng tập công cụ (so sánh theo tập), hoặc "custom". */
export const presetOf = (tools: string[], allowed: string[]) =>
  presetAvailability(allowed).find((x) => x.missing.length === 0 && sameSet(x.preset.tools, tools))?.preset.id ?? "custom";

/** Chuyển các thao tác sau khi lưu/xoá/khôi phục thành đích focus rõ ràng (xem useDeferredFocus). */
export type FocusTarget = "status" | "error" | "heading" | "new" | { item: string };

interface FocusRefs {
  status: RefObject<HTMLElement | null>;
  error: RefObject<HTMLElement | null>;
  heading: RefObject<HTMLElement | null>;
  newBtn: RefObject<HTMLElement | null>;
  list: RefObject<HTMLElement | null>;
}

/**
 * Đặt focus tới một phần tử sẽ chỉ xuất hiện sau lần render kế tiếp (trạng thái, lỗi, mục danh sách…).
 * Gán `want.current = đích`; hiệu ứng chạy sau mỗi render và focus ngay khi phần tử có mặt,
 * để focus không rơi về <body> khi nút vừa bấm bị vô hiệu hoá hoặc biến mất.
 */
export function useDeferredFocus(refs: FocusRefs) {
  const want = useRef<FocusTarget | null>(null);
  useEffect(() => {
    const w = want.current;
    if (!w) return;
    let el: HTMLElement | null | undefined;
    if (w === "status") el = refs.status.current;
    else if (w === "error") el = refs.error.current;
    else if (w === "heading") el = refs.heading.current;
    else if (w === "new") el = refs.newBtn.current;
    else el = Array.from(refs.list.current?.querySelectorAll<HTMLElement>("[data-item]") ?? []).find((x) => x.dataset.item === w.item);
    if (el) {
      want.current = null;
      el.focus();
    }
  });
  return want;
}

/** Mã vai (check_agent_name): chữ thường, số, '-', 1–40 ký tự, bắt đầu bằng chữ cái. */
export const CODE_RE = /^[a-z][a-z0-9-]{0,39}$/;
/** Mã team (check_new_team_slug): chữ thường, số, '-' và '_', 1–40 ký tự, chữ đầu bất kỳ. */
export const TEAM_CODE_RE = /^[a-z0-9_-]{1,40}$/;

export const UNSAVED_MSG = "Bỏ thay đổi chưa lưu?";
export const UNSAVED_OPTS = { okLabel: "Bỏ thay đổi", cancelLabel: "Ở lại" };
