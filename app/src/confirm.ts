import { confirm } from "@tauri-apps/plugin-dialog";

/**
 * Hộp thoại xác nhận cho các thao tác phá huỷ (merge, huỷ việc, gỡ project).
 *
 * KHÔNG BAO GIỜ dùng window.confirm / window.alert / window.prompt trong app này.
 * tauri-plugin-dialog tự thay window.alert và window.confirm bằng bản BẤT ĐỒNG BỘ
 * (trả về Promise). `if (!window.confirm(...))` luôn đúng vì Promise là truthy, nên
 * thao tác chạy mà không hỏi gì. Luôn dùng hàm này và `await` kết quả.
 *
 * Fail closed: lỗi (vd. thiếu quyền dialog:allow-message) coi như người dùng không đồng ý.
 * Khi một hộp thoại đang mở, lời gọi thứ hai bị từ chối (false) thay vì mở hộp thứ hai.
 */
let open = false;

export async function askConfirm(
  message: string,
  opts: { okLabel?: string; cancelLabel?: string } = {},
): Promise<boolean> {
  if (open) return false;
  open = true;
  try {
    const ok = await confirm(message, {
      title: "KOOLA_Studio",
      kind: "warning",
      okLabel: opts.okLabel ?? "Đồng ý",
      cancelLabel: opts.cancelLabel ?? "Thôi",
    });
    return ok === true;
  } catch (e) {
    console.error("askConfirm: không mở được hộp thoại xác nhận", e);
    return false;
  } finally {
    open = false;
  }
}
