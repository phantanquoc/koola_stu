// Biểu tượng tệp tự vẽ (SVG nội tuyến, 16px), không dùng thư viện ngoài.

import type { ReactNode } from "react";

const SIZE = 16;

function Svg({ children }: { children: ReactNode }) {
  return (
    <svg className="ficon" width={SIZE} height={SIZE} viewBox="0 0 16 16" aria-hidden="true" focusable="false">
      {children}
    </svg>
  );
}

function Folder({ open }: { open: boolean }) {
  return open ? (
    <Svg>
      <path d="M1.5 3.5h4l1.2 1.5h6.3v1.5H4L1.5 12.5z" fill="#d4a017" />
      <path d="M4 6.5h11l-2.5 6.5H1.5z" fill="#f0c24b" />
    </Svg>
  ) : (
    <Svg>
      <path d="M1.5 3h4.2l1.3 1.6h7.5v8.4h-13z" fill="#e0b13a" />
      <path d="M1.5 6h13v7h-13z" fill="#f0c24b" />
    </Svg>
  );
}

function Link() {
  return (
    <Svg>
      <path d="M6.5 9.5l3-3M7 4.8l1-1a2.4 2.4 0 013.4 3.4l-1 1M9 11.2l-1 1a2.4 2.4 0 01-3.4-3.4l1-1" fill="none" stroke="#6b7280" strokeWidth="1.5" strokeLinecap="round" />
    </Svg>
  );
}

/** Tệp: nền giấy gấp góc + nhãn chữ màu. */
function Badge({ color, label }: { color: string; label?: string }) {
  return (
    <Svg>
      <path d="M3 1.5h6.5L13 5v9.5H3z" fill="#fff" stroke="#9ca3af" strokeWidth="1" strokeLinejoin="round" />
      <path d="M9.5 1.5V5H13" fill="none" stroke="#9ca3af" strokeWidth="1" strokeLinejoin="round" />
      <rect x="2" y="7.5" width="12" height="6" rx="1" fill={color} />
      {label && (
        <text x="8" y="12.3" textAnchor="middle" fontSize="5.2" fontWeight="700" fontFamily="system-ui, sans-serif" fill="#fff">
          {label}
        </text>
      )}
    </Svg>
  );
}

function Image() {
  return (
    <Svg>
      <rect x="1.5" y="2.5" width="13" height="11" rx="1.5" fill="#fff" stroke="#7c3aed" strokeWidth="1.2" />
      <circle cx="5.3" cy="6" r="1.2" fill="#7c3aed" />
      <path d="M2.5 12l3.5-3.5 2.5 2.5 2-2 3 3z" fill="#a78bfa" />
    </Svg>
  );
}

const BY_EXT: Record<string, [string, string]> = {
  rs: ["#b7410e", "RS"],
  ts: ["#2f74c0", "TS"],
  tsx: ["#2f74c0", "TSX"],
  js: ["#a67c00", "JS"],
  jsx: ["#a67c00", "JSX"],
  mjs: ["#a67c00", "JS"],
  cjs: ["#a67c00", "JS"],
  json: ["#6b7280", "{}"],
  md: ["#0f766e", "MD"],
  toml: ["#8a4b2a", "TOML"],
  yaml: ["#be185d", "YML"],
  yml: ["#be185d", "YML"],
  lock: ["#6b7280", "LOCK"],
  html: ["#c2410c", "HTML"],
  css: ["#1d4ed8", "CSS"],
  sql: ["#0369a1", "SQL"],
  sh: ["#166534", "SH"],
  ps1: ["#1e40af", "PS"],
  txt: ["#6b7280", "TXT"],
  log: ["#6b7280", "LOG"],
};

const IMAGES = new Set(["png", "jpg", "jpeg", "gif", "svg", "ico", "webp"]);

export function FileIcon({ name, kind, open }: { name: string; kind: "dir" | "file" | "link"; open?: boolean }) {
  if (kind === "dir") return <Folder open={!!open} />;
  if (kind === "link") return <Link />;
  const lower = name.toLowerCase();
  if (lower === ".env" || lower.startsWith(".env.")) return <Badge color="#4d7c0f" label="ENV" />;
  if (lower === ".gitignore") return <Badge color="#c2410c" label="GIT" />;
  if (lower === "cargo.lock" || lower === "package-lock.json" || lower.endsWith(".lock")) return <Badge color="#6b7280" label="LOCK" />;
  const dot = lower.lastIndexOf(".");
  const ext = dot > 0 ? lower.slice(dot + 1) : "";
  if (IMAGES.has(ext)) return <Image />;
  const hit = BY_EXT[ext];
  if (hit) return <Badge color={hit[0]} label={hit[1]} />;
  return <Badge color="#9ca3af" />;
}
