import { useEffect, useState } from "react";
import { api, type Settings as S } from "./api";

export function Settings({ onClose }: { onClose: () => void }) {
  const [s, setS] = useState<S | null>(null);
  const [key, setKey] = useState("");
  const [sdkUsesKey, setSdkUsesKey] = useState(false);
  const [msg, setMsg] = useState<string | null>(null);

  useEffect(() => {
    api.settings().then((v) => {
      setS(v);
      setSdkUsesKey(v.sdk_uses_api_key);
    }).catch((e) => setMsg(String(e)));
  }, []);

  async function save() {
    setMsg(null);
    try {
      const v = await api.saveSettings(key.trim() || null, sdkUsesKey);
      setS(v);
      setKey("");
      setMsg("Đã lưu.");
    } catch (e) {
      setMsg(String(e));
    }
  }

  async function clear() {
    setMsg(null);
    try {
      setS(await api.clearApiKey());
      setMsg("Đã xoá key khỏi kho bí mật của Windows.");
    } catch (e) {
      setMsg(String(e));
    }
  }

  const source =
    s?.api_key_source === "keychain" ? "đã lưu trong Windows Credential Manager"
    : s?.api_key_source === "env" ? "lấy từ biến môi trường ANTHROPIC_API_KEY"
    : "chưa có";

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal" onClick={(e) => e.stopPropagation()}>
        <h2>Cài đặt</h2>
        <h3>API key của Anthropic</h3>
        <p className="muted">Trạng thái: {source}. Key không bao giờ được ghi vào file hay gửi cho agent.</p>
        <input
          type="password"
          placeholder={s?.has_api_key ? "Nhập key mới để thay" : "sk-ant-..."}
          value={key}
          onChange={(e) => setKey(e.target.value)}
          autoComplete="off"
        />
        <label className="check">
          <input type="checkbox" checked={sdkUsesKey} onChange={(e) => setSdkUsesKey(e.target.checked)} />
          Runner claude-sdk dùng API key này
        </label>
        <p className="muted">
          Bỏ chọn thì runner claude-sdk dùng phiên đăng nhập Claude Code trên máy (gói claude.ai).
          Runtime managed-agents luôn cần API key: {s?.managed_agents_enabled ? "đang bật" : "đang tắt"}.
        </p>
        <div className="row">
          <button onClick={save}>Lưu</button>
          {s?.api_key_source === "keychain" && <button onClick={clear}>Xoá key</button>}
          <span style={{ flex: 1 }} />
          <button onClick={onClose}>Đóng</button>
        </div>
        {msg && <p className="muted">{msg}</p>}
      </div>
    </div>
  );
}
