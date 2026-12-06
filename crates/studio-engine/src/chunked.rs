//! Chia giá trị bí mật dài thành nhiều đoạn để vừa giới hạn của kho thật (Windows Credential Manager chỉ nhận blob tối đa
//! 2560 byte UTF-16, tức khoảng 1280 đơn vị UTF-16). Logic thuần, không đụng keyring nên test được bằng kho giả.
//!
//! Quy ước: giá trị ngắn lưu nguyên văn ở tài khoản chính. Giá trị dài (hoặc bắt đầu bằng ký tự đánh dấu) lưu ở tài khoản
//! chính dưới dạng dấu đánh dấu, còn các đoạn nằm ở tài khoản phụ `<tài khoản>#<ô><i>`:
//! - dạng mới `\u{1}chunks:N:a` hoặc `\u{1}chunks:N:b`: N đoạn ở `<tài khoản>#a1..#aN` (hoặc `#b1..#bN`);
//! - dạng cũ `\u{1}chunks:N`: N đoạn ở `<tài khoản>#1..#N` (vẫn đọc và dọn được).
//!
//! Bất biến: tại mọi thời điểm tài khoản chính trỏ tới một giá trị TRỌN VẸN (cũ hoặc mới). Khi ghi giá trị dài, các đoạn
//! mới nằm ở ô khác ô mà dấu đánh dấu hiện tại đang trỏ; dấu đánh dấu chỉ được lật bằng đúng một lần ghi, sau cùng.
//! Việc dọn đoạn của ô cũ (và đoạn mồ côi do lần ghi hỏng trước) làm sau, cố hết sức.

use anyhow::Result;

/// Số đơn vị UTF-16 tối đa của một đoạn (dưới 1280 để chừa chỗ).
pub(crate) const CHUNK_UNITS: usize = 1000;
const MARKER: &str = "\u{1}chunks:";
/// Ô đoạn: "" là dạng cũ, "a"/"b" là hai ô luân phiên của dạng mới.
const SLOTS: [&str; 3] = ["", "a", "b"];

/// Bí mật dài mất một đoạn: giá trị không thể khôi phục (khác với lỗi đọc tạm thời của kho). Nhận ra bằng `downcast_ref`.
#[derive(Debug)]
pub(crate) struct MissingChunk {
    pub account: String,
    pub index: usize,
    pub total: usize,
}

impl std::fmt::Display for MissingChunk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "thiếu đoạn {}/{} của bí mật {}", self.index, self.total, self.account)
    }
}

impl std::error::Error for MissingChunk {}

/// Kho thô: mỗi tài khoản một chuỗi, không biết gì về đoạn.
pub(crate) trait RawSecrets {
    fn get_raw(&self, account: &str) -> Result<Option<String>>;
    fn set_raw(&self, account: &str, value: &str) -> Result<()>;
    /// Không có tài khoản đó thì vẫn `Ok`.
    fn delete_raw(&self, account: &str) -> Result<()>;
}

/// Cắt giá trị thành các đoạn tối đa `CHUNK_UNITS` đơn vị UTF-16, không bao giờ tách một cặp thay thế (surrogate).
pub(crate) fn split_chunks(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut units = 0usize;
    for c in value.chars() {
        let w = c.len_utf16();
        if units + w > CHUNK_UNITS {
            out.push(std::mem::take(&mut cur));
            units = 0;
        }
        cur.push(c);
        units += w;
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Có cần lưu theo đoạn không: quá dài (tính theo UTF-16), hoặc trông giống dấu đánh dấu (để đọc lại không nhầm).
pub(crate) fn needs_chunks(value: &str) -> bool {
    value.starts_with(MARKER) || value.encode_utf16().count() > CHUNK_UNITS
}

/// Dấu đánh dấu cho `n` đoạn ở ô `slot` ("" = dạng cũ).
pub(crate) fn marker(n: usize, slot: &str) -> String {
    if slot.is_empty() { format!("{MARKER}{n}") } else { format!("{MARKER}{n}:{slot}") }
}

/// `Some((n, ô))` nếu giá trị ở tài khoản chính là dấu đánh dấu (dạng cũ hoặc mới).
pub(crate) fn parse_marker(primary: &str) -> Option<(usize, &'static str)> {
    let rest = primary.strip_prefix(MARKER)?;
    match rest.split_once(':') {
        None => Some((rest.parse().ok()?, "")),
        Some((n, slot)) => {
            let slot = SLOTS[1..].iter().copied().find(|s| *s == slot)?;
            Some((n.parse().ok()?, slot))
        }
    }
}

fn chunk_account(account: &str, slot: &str, i: usize) -> String {
    format!("{account}#{slot}{i}")
}

pub(crate) fn get(raw: &dyn RawSecrets, account: &str) -> Result<Option<String>> {
    let Some(primary) = raw.get_raw(account)? else { return Ok(None) };
    let Some((n, slot)) = parse_marker(&primary) else { return Ok(Some(primary)) };
    let mut out = String::new();
    for i in 1..=n {
        let part = raw
            .get_raw(&chunk_account(account, slot, i))?
            .ok_or_else(|| anyhow::Error::new(MissingChunk { account: account.to_string(), index: i, total: n }))?;
        out.push_str(&part);
    }
    Ok(Some(out))
}

/// Xoá các đoạn `from, from+1, ...` của một ô cho tới đoạn thiếu đầu tiên. Cố hết sức: lỗi chỉ ghi log.
/// Dò hết phạm vi trước, rồi xoá từ đoạn CAO NHẤT xuống thấp: xoá hỏng giữa chừng thì phần còn lại luôn liền mạch từ `from`,
/// lần dọn sau dò thấy và xoá nốt (xoá tăng dần sẽ để lại khoảng trống làm các đoạn đuôi mồ côi vĩnh viễn).
fn sweep(raw: &dyn RawSecrets, account: &str, slot: &str, from: usize) {
    let mut last = from - 1;
    loop {
        let acc = chunk_account(account, slot, last + 1);
        match raw.get_raw(&acc) {
            Ok(Some(_)) => last += 1,
            Ok(None) => break,
            Err(e) => {
                // Không biết đuôi dài tới đâu: không xoá gì để khỏi tạo khoảng trống.
                tracing::warn!("không dọn được đoạn bí mật '{acc}': {e:#}");
                return;
            }
        }
    }
    for i in (from..=last).rev() {
        let acc = chunk_account(account, slot, i);
        if let Err(e) = raw.delete_raw(&acc) {
            tracing::warn!("không xoá được đoạn bí mật '{acc}': {e:#}");
            return;
        }
    }
}

pub(crate) fn set(raw: &dyn RawSecrets, account: &str, value: &str) -> Result<()> {
    let cur = raw.get_raw(account)?;
    let cur_slot = cur.as_deref().and_then(parse_marker).map(|(_, s)| s);
    if needs_chunks(value) {
        // Ghi vào ô khác ô đang được dấu đánh dấu trỏ tới: lỗi giữa chừng thì giá trị cũ vẫn nguyên vẹn.
        let new_slot = if cur_slot == Some("a") { "b" } else { "a" };
        let parts = split_chunks(value);
        for (i, part) in parts.iter().enumerate() {
            raw.set_raw(&chunk_account(account, new_slot, i + 1), part)?;
        }
        raw.set_raw(account, &marker(parts.len(), new_slot))?; // một lần ghi duy nhất lật sang giá trị mới
        sweep(raw, account, new_slot, parts.len() + 1);
        for s in SLOTS.into_iter().filter(|s| *s != new_slot) {
            sweep(raw, account, s, 1);
        }
    } else {
        raw.set_raw(account, value)?;
        for s in SLOTS {
            sweep(raw, account, s, 1);
        }
    }
    Ok(())
}

pub(crate) fn delete(raw: &dyn RawSecrets, account: &str) -> Result<()> {
    // Xoá tài khoản chính trước: giá trị biến mất trọn vẹn rồi mới dọn đoạn.
    let cur = raw.get_raw(account)?;
    raw.delete_raw(account)?;
    if let Some((_, slot)) = cur.as_deref().and_then(parse_marker) {
        sweep(raw, account, slot, 1);
    }
    for s in SLOTS {
        sweep(raw, account, s, 1);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use anyhow::anyhow;

    use super::*;

    #[derive(Clone, Copy)]
    enum Op {
        Get = 0,
        Set = 1,
        Del = 2,
    }

    /// Kho giả có chèn lỗi: lần gọi thứ k (từ 1) của một loại thao tác sẽ lỗi; `fold` mô phỏng tên không phân biệt hoa thường.
    #[derive(Default)]
    struct Fake {
        /// Khoá đã chuẩn hoá -> (tên gốc, giá trị).
        map: Mutex<HashMap<String, (String, String)>>,
        fold: bool,
        fail_at: [AtomicUsize; 3],
        calls: [AtomicUsize; 3],
    }

    impl Fake {
        fn folding() -> Self {
            Fake { fold: true, ..Default::default() }
        }
        fn norm(&self, a: &str) -> String {
            if self.fold { a.to_lowercase() } else { a.to_string() }
        }
        fn hit(&self, op: Op) -> Result<()> {
            let n = self.calls[op as usize].fetch_add(1, Ordering::SeqCst) + 1;
            if n == self.fail_at[op as usize].load(Ordering::SeqCst) {
                return Err(anyhow!("giả lập lỗi ở lần gọi {n}"));
            }
            Ok(())
        }
        /// Chỉ thao tác `op` lỗi ở lần gọi thứ `k` (0 = không lỗi), đếm lại từ đầu.
        fn arm(&self, op: Op, k: usize) {
            for i in 0..3 {
                self.calls[i].store(0, Ordering::SeqCst);
                self.fail_at[i].store(0, Ordering::SeqCst);
            }
            self.fail_at[op as usize].store(k, Ordering::SeqCst);
        }
        fn disarm(&self) {
            self.arm(Op::Set, 0);
        }
        fn keys(&self) -> Vec<String> {
            let mut k: Vec<String> = self.map.lock().unwrap().values().map(|(a, _)| a.clone()).collect();
            k.sort();
            k
        }
    }

    impl RawSecrets for Fake {
        fn get_raw(&self, a: &str) -> Result<Option<String>> {
            self.hit(Op::Get)?;
            Ok(self.map.lock().unwrap().get(&self.norm(a)).map(|(_, v)| v.clone()))
        }
        fn set_raw(&self, a: &str, v: &str) -> Result<()> {
            assert!(v.encode_utf16().count() <= CHUNK_UNITS + 20, "đoạn quá dài: {}", v.len());
            self.hit(Op::Set)?;
            self.map.lock().unwrap().insert(self.norm(a), (a.into(), v.into()));
            Ok(())
        }
        fn delete_raw(&self, a: &str) -> Result<()> {
            self.hit(Op::Del)?;
            self.map.lock().unwrap().remove(&self.norm(a));
            Ok(())
        }
    }

    fn long(n: usize) -> String {
        (0..n).map(|i| char::from_u32('a' as u32 + (i % 26) as u32).unwrap()).collect()
    }

    fn long_with(n: usize, c: char) -> String {
        std::iter::repeat_n(c, n).collect()
    }

    #[test]
    fn short_value_is_stored_verbatim() {
        let f = Fake::default();
        set(&f, "a", "xyz").unwrap();
        assert_eq!(f.keys(), vec!["a"]);
        assert_eq!(get(&f, "a").unwrap().as_deref(), Some("xyz"));
        assert_eq!(get(&f, "none").unwrap(), None);
    }

    #[test]
    fn long_value_round_trips_in_chunks_and_shrinks() {
        let f = Fake::default();
        let v = long(2500);
        set(&f, "a", &v).unwrap();
        assert_eq!(f.keys(), vec!["a", "a#a1", "a#a2", "a#a3"]);
        assert_eq!(parse_marker(&f.get_raw("a").unwrap().unwrap()), Some((3, "a")));
        assert_eq!(get(&f, "a").unwrap().as_deref(), Some(v.as_str()));
        // Ghi đè bằng giá trị ngắn hơn: ô đổi chỗ, đoạn của ô cũ bị xoá.
        let v2 = long(1200);
        set(&f, "a", &v2).unwrap();
        assert_eq!(f.keys(), vec!["a", "a#b1", "a#b2"]);
        assert_eq!(get(&f, "a").unwrap().as_deref(), Some(v2.as_str()));
        // Về giá trị ngắn: không còn đoạn nào.
        set(&f, "a", "ngan").unwrap();
        assert_eq!(f.keys(), vec!["a"]);
        assert_eq!(get(&f, "a").unwrap().as_deref(), Some("ngan"));
        // Xoá giá trị dài xoá hết đoạn.
        set(&f, "a", &v).unwrap();
        delete(&f, "a").unwrap();
        assert!(f.keys().is_empty());
        delete(&f, "a").unwrap();
    }

    #[test]
    fn boundary_and_multibyte_and_marker_lookalike() {
        let f = Fake::default();
        let exact = long(CHUNK_UNITS);
        set(&f, "e", &exact).unwrap();
        assert_eq!(f.keys(), vec!["e"], "đúng ngưỡng thì chưa cần chia");
        let multi: String = "ế".repeat(2001);
        set(&f, "m", &multi).unwrap();
        assert_eq!(get(&f, "m").unwrap().as_deref(), Some(multi.as_str()));
        // Giá trị thật sự bắt đầu bằng dấu đánh dấu vẫn đọc lại nguyên văn.
        let tricky = format!("{}9", marker(1, ""));
        set(&f, "t", &tricky).unwrap();
        assert_eq!(get(&f, "t").unwrap().as_deref(), Some(tricky.as_str()));
        let tricky2 = marker(2, "a");
        set(&f, "t2", &tricky2).unwrap();
        assert_eq!(get(&f, "t2").unwrap().as_deref(), Some(tricky2.as_str()));
        // Mất một đoạn thì báo lỗi rõ, không trả giá trị cụt.
        f.delete_raw("m#a2").unwrap();
        assert!(get(&f, "m").unwrap_err().to_string().contains("thiếu đoạn 2/3"));
    }

    #[test]
    fn chunks_count_utf16_units_and_never_split_surrogates() {
        // 600 emoji = 1200 đơn vị UTF-16 (nhưng chỉ 600 ký tự): phải chia đoạn.
        let emoji = long_with(600, '😀');
        assert!(needs_chunks(&emoji));
        let parts = split_chunks(&emoji);
        assert!(parts.len() >= 2);
        for p in &parts {
            assert!(p.encode_utf16().count() <= CHUNK_UNITS, "đoạn quá dài");
            assert!(p.chars().all(|c| c == '😀'), "đoạn bị cắt giữa cặp thay thế");
        }
        assert_eq!(parts.concat(), emoji);
        // 500 emoji = đúng 1000 đơn vị: chưa cần chia; 501 thì cần.
        assert!(!needs_chunks(&long_with(500, '😀')));
        assert!(needs_chunks(&long_with(501, '😀')));
        // Trộn ký tự đơn vị lẻ để ép ranh giới rơi giữa cặp.
        let mixed = format!("a{}", long_with(700, '😀'));
        let parts = split_chunks(&mixed);
        assert_eq!(parts.concat(), mixed);
        assert!(parts.iter().all(|p| p.encode_utf16().count() <= CHUNK_UNITS));
        // Vòng ghi/đọc qua kho (Fake kiểm độ dài đoạn theo UTF-16).
        let f = Fake::default();
        set(&f, "x", &mixed).unwrap();
        assert_eq!(get(&f, "x").unwrap().as_deref(), Some(mixed.as_str()));
    }

    /// Đặt trạng thái đầu bằng cách ghi thẳng dạng cũ (`#1..#n`).
    fn seed_old_format(f: &Fake, account: &str, value: &str) {
        let parts = split_chunks(value);
        for (i, p) in parts.iter().enumerate() {
            f.set_raw(&chunk_account(account, "", i + 1), p).unwrap();
        }
        f.set_raw(account, &marker(parts.len(), "")).unwrap();
    }

    fn seed(kind: &str, f: &Fake, v: &str) {
        match kind {
            "long" => set(f, "acc", v).unwrap(),
            "short" => set(f, "acc", v).unwrap(),
            "old" => seed_old_format(f, "acc", v),
            _ => unreachable!(),
        }
    }

    fn make(fold: bool) -> Fake {
        if fold { Fake::folding() } else { Fake::default() }
    }

    fn expected_keys(f: &Fake, value: &str) -> Vec<String> {
        if needs_chunks(value) {
            let (n, slot) = parse_marker(&f.get_raw("acc").unwrap().unwrap()).unwrap();
            let mut v: Vec<String> = (1..=n).map(|i| chunk_account("acc", slot, i)).collect();
            v.push("acc".into());
            v.sort();
            v
        } else {
            vec!["acc".into()]
        }
    }

    /// Lỗi ở mọi lần ghi/đọc/xoá của `set`, trên kho phân biệt và không phân biệt hoa thường: giá trị luôn trọn vẹn (cũ hoặc mới),
    /// và sau một lần ghi lại không lỗi thì không còn đoạn mồ côi nào.
    #[test]
    fn failure_at_every_step_never_corrupts() {
        let cases: [(&str, String, String); 5] = [
            ("long", long(2500), long_with(3100, 'z')),
            ("long", long(2500), long_with(1500, 'q')),
            ("short", "cu".into(), long(2500)),
            ("long", long(2500), "moi".into()),
            ("old", long(2500), long_with(2600, 'k')),
        ];
        for fold in [false, true] {
            for op in [Op::Set, Op::Get, Op::Del] {
                for (kind, old, new) in &cases {
                    let mut k = 1;
                    loop {
                        let f = make(fold);
                        seed(kind, &f, old);
                        f.arm(op, k);
                        let r = set(&f, "acc", new);
                        let fired = f.calls[op as usize].load(Ordering::SeqCst) >= k;
                        f.disarm();
                        let ctx = format!("fold={fold} {kind} lỗi ở lần {k}");
                        match &r {
                            Err(_) => assert_eq!(get(&f, "acc").unwrap().as_deref(), Some(old.as_str()), "{ctx}: hỏng giá trị cũ"),
                            Ok(()) => assert_eq!(get(&f, "acc").unwrap().as_deref(), Some(new.as_str()), "{ctx}: sai giá trị mới"),
                        }
                        // Ghi lại không lỗi: thành công và dọn sạch mọi đoạn thừa (kể cả đoạn mồ côi do lần dọn hỏng).
                        set(&f, "acc", new).unwrap();
                        assert_eq!(get(&f, "acc").unwrap().as_deref(), Some(new.as_str()), "{ctx}");
                        assert_eq!(f.keys(), expected_keys(&f, new), "{ctx}: còn sót tài khoản đoạn");
                        if !fired {
                            break; // k vượt quá số lần gọi của `set`: đã thử mọi điểm lỗi
                        }
                        k += 1;
                        assert!(k < 80, "vòng lặp không dừng");
                    }
                }
            }
        }
    }

    #[test]
    fn delete_survives_failures_and_leaves_nothing_after_a_retry() {
        for fold in [false, true] {
            for op in [Op::Get, Op::Del] {
                for kind in ["long", "old"] {
                    let v = long(3500);
                    let mut k = 1;
                    loop {
                        let f = make(fold);
                        seed(kind, &f, &v);
                        f.arm(op, k);
                        let r = delete(&f, "acc");
                        let fired = f.calls[op as usize].load(Ordering::SeqCst) >= k;
                        f.disarm();
                        let ctx = format!("fold={fold} {kind} lỗi ở lần {k}");
                        if r.is_err() {
                            assert_eq!(get(&f, "acc").unwrap().as_deref(), Some(v.as_str()), "{ctx}: delete lỗi phải giữ nguyên giá trị");
                        } else {
                            assert_eq!(get(&f, "acc").unwrap(), None, "{ctx}");
                        }
                        delete(&f, "acc").unwrap();
                        assert!(f.keys().is_empty(), "{ctx}: còn sót {:?}", f.keys());
                        if !fired {
                            break;
                        }
                        k += 1;
                        assert!(k < 80, "vòng lặp không dừng");
                    }
                }
            }
        }
    }

    #[test]
    fn sweep_deletes_from_the_top_so_failures_leave_a_contiguous_prefix() {
        let f = Fake::default();
        for i in 1..=5 {
            f.set_raw(&chunk_account("x", "a", i), "v").unwrap();
        }
        f.arm(Op::Del, 3); // lần xoá thứ 3 (đoạn 3) lỗi: đoạn 5, 4 đã xoá, còn 1..3
        sweep(&f, "x", "a", 1);
        f.disarm();
        assert_eq!(f.keys(), vec!["x#a1", "x#a2", "x#a3"]);
        sweep(&f, "x", "a", 1);
        assert!(f.keys().is_empty());
    }
}
