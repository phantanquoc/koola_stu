//! Bộ đọc Server-Sent Events tối giản trên luồng byte của reqwest.

use futures::{Stream, StreamExt};

/// Một sự kiện SSE: phần `data:` đã nối dòng.
pub struct SseEvent {
    pub data: String,
}

pub fn parse(
    bytes: impl Stream<Item = reqwest::Result<bytes::Bytes>> + Unpin,
) -> impl Stream<Item = anyhow::Result<SseEvent>> {
    futures::stream::unfold((bytes, String::new()), |(mut bytes, mut buf)| async move {
        loop {
            if let Some(pos) = buf.find("\n\n") {
                let block: String = buf.drain(..pos + 2).collect();
                let data: Vec<&str> = block
                    .lines()
                    .filter_map(|l| l.strip_prefix("data:"))
                    .map(|l| l.strip_prefix(' ').unwrap_or(l))
                    .collect();
                if data.is_empty() {
                    continue; // dòng chú thích hoặc chỉ có `event:`
                }
                return Some((Ok(SseEvent { data: data.join("\n") }), (bytes, buf)));
            }
            match bytes.next().await {
                Some(Ok(chunk)) => buf.push_str(&String::from_utf8_lossy(&chunk).replace("\r\n", "\n")),
                Some(Err(e)) => return Some((Err(e.into()), (bytes, buf))),
                None => return None,
            }
        }
    })
}
