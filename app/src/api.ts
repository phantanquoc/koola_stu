// Gọi lõi Rust qua lệnh Tauri. Kiểu khớp với studio-engine; sau này sinh tự động bằng ts-rs.

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export interface AgentDef {
  name: string;
  description: string;
  model: string;
  effort: string | null;
  runtime: "claude-sdk" | "managed-agents";
  tools: string[];
  prompt: string;
}

export interface TeamDef {
  slug: string;
  name: string;
  lead: string;
  members: string[];
  repo: string | null;
  base_branch: string;
  test_command: string | null;
  max_review_rounds: number;
}

export interface RunRow {
  id: string;
  team: string;
  agent: string;
  runtime: string;
  model: string;
  status: string;
  input_tokens: number;
  output_tokens: number;
  cost_usd: number | null;
  worktree: string;
  parent_run_id: string | null;
  depth: number;
  workspace_id: string | null;
  started_at: string;
}

export interface WorkspaceRow {
  id: string;
  team: string;
  name: string;
  branch: string;
  path: string;
  base_branch: string;
  base_commit: string;
  status: "open" | "ready" | "merged" | "discarded";
  summary: string | null;
  merge_commit: string | null;
  created_at: string;
  updated_at: string;
}

export interface WorkspaceDiff {
  stat: string;
  patch: string;
  truncated: boolean;
}

type RunEventBody =
  | { type: "text"; text: string }
  | { type: "tool_use"; id: string; name: string; input: unknown }
  | { type: "tool_result"; tool_use_id: string; is_error: boolean; content: string }
  | { type: "usage"; usage: Record<string, number> }
  | { type: "done"; result: string; num_turns: number; cost_usd: number | null; duration_ms: number }
  | { type: "error"; message: string };

export type RunEvent = { run_id: string; agent: string; parent_run_id: string | null; seq: number } & RunEventBody;

export interface RunStatus {
  run_id: string;
  agent: string;
  team: string;
  parent_run_id: string | null;
  status: "running" | "done" | "error" | "cancelled";
}

export type StudioEvent =
  | ({ kind: "run" } & RunEvent)
  | ({ kind: "status" } & RunStatus)
  | ({ kind: "workspace" } & WorkspaceRow);

export interface Settings {
  has_api_key: boolean;
  sdk_uses_api_key: boolean;
  managed_agents_enabled: boolean;
  api_key_source: "keychain" | "env" | null;
}

export interface RunDetail {
  run: RunRow;
  events: RunEvent[];
}

export const api = {
  agents: () => invoke<AgentDef[]>("list_agents"),
  teams: () => invoke<TeamDef[]>("list_teams"),
  runs: () => invoke<RunRow[]>("list_runs"),
  run: (id: string) => invoke<RunDetail | null>("get_run", { id }),
  startRun: (req: { agent: string; prompt: string; team?: string; runtime?: string; max_budget_usd?: number; workspace?: string }) =>
    invoke<{ id: string; worktree: string }>("start_run", { req }),
  workspaces: (team?: string) => invoke<WorkspaceRow[]>("list_workspaces", { team: team ?? null }),
  workspaceDiff: (id: string) => invoke<WorkspaceDiff>("workspace_diff", { id }),
  mergeWorkspace: (id: string) => invoke<WorkspaceRow>("merge_workspace", { id }),
  discardWorkspace: (id: string) => invoke<WorkspaceRow>("discard_workspace", { id }),
  cancelRun: (id: string) => invoke<number>("cancel_run", { id }),
  settings: () => invoke<Settings>("get_settings"),
  saveSettings: (apiKey: string | null, sdkUsesApiKey: boolean) =>
    invoke<Settings>("save_settings", { apiKey, sdkUsesApiKey }),
  clearApiKey: () => invoke<Settings>("clear_api_key"),
  onStudioEvent: (cb: (ev: StudioEvent) => void): Promise<UnlistenFn> =>
    listen<StudioEvent>("studio-event", (e) => cb(e.payload)),
};
