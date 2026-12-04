//! Hàng đợi việc trên SQLite (bảng `jobs`) cho app desktop.
//!
//! App chỉ có một tiến trình nên không cần khoá hàng như Postgres; câu `UPDATE … RETURNING`
//! vẫn đảm bảo một việc chỉ được lấy một lần. Biểu thức cron làm ở Giai đoạn 3.

use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use sqlx::SqlitePool;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Job {
    pub id: String,
    pub kind: String,
    pub payload: String,
    /// Mili-giây Unix.
    pub run_at: i64,
    pub attempts: i64,
}

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

pub async fn enqueue(pool: &SqlitePool, kind: &str, payload: &serde_json::Value, run_at_ms: i64) -> Result<String> {
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO jobs (id, kind, payload, run_at) VALUES (?, ?, ?, ?)")
        .bind(&id)
        .bind(kind)
        .bind(payload.to_string())
        .bind(run_at_ms)
        .execute(pool)
        .await?;
    Ok(id)
}

/// Lấy việc sớm nhất đã đến hạn và đánh dấu đang chạy.
pub async fn claim_due(pool: &SqlitePool, now_ms: i64) -> Result<Option<Job>> {
    let job = sqlx::query_as::<_, Job>(
        "UPDATE jobs SET locked_at = ?1, attempts = attempts + 1
         WHERE id = (SELECT id FROM jobs
                     WHERE done_at IS NULL AND locked_at IS NULL AND run_at <= ?1
                     ORDER BY run_at LIMIT 1)
         RETURNING id, kind, payload, run_at, attempts",
    )
    .bind(now_ms)
    .fetch_optional(pool)
    .await?;
    Ok(job)
}

pub async fn complete(pool: &SqlitePool, id: &str) -> Result<()> {
    sqlx::query("UPDATE jobs SET done_at = ? WHERE id = ?").bind(now_ms()).bind(id).execute(pool).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn claims_due_jobs_once_in_order() {
        let pool = SqlitePool::connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!("../../migrations").run(&pool).await.unwrap();
        let later = enqueue(&pool, "run", &serde_json::json!({"agent": "b"}), 2_000).await.unwrap();
        let first = enqueue(&pool, "run", &serde_json::json!({"agent": "a"}), 1_000).await.unwrap();
        let _future = enqueue(&pool, "run", &serde_json::json!({}), 9_000).await.unwrap();

        assert_eq!(claim_due(&pool, 5_000).await.unwrap().unwrap().id, first);
        assert_eq!(claim_due(&pool, 5_000).await.unwrap().unwrap().id, later);
        assert!(claim_due(&pool, 5_000).await.unwrap().is_none(), "việc chưa đến hạn không được lấy");
        complete(&pool, &first).await.unwrap();
    }
}
