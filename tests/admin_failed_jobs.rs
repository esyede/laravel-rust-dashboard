use app::models::{Admin, FailedJob};
use laravel::db::{self, col};
use laravel::model::create;
use laravel::testing::prelude::*;

async fn root() -> laravel::Result<Admin> {
    create!(Admin {
        name: "Root",
        email: "root@example.com",
        locale: "en",
        totp_confirmed_at: laravel::now()
    })
    .await
}

async fn failed(job_id: &str, connection: &str, job: &str, error: &str) -> laravel::Result<FailedJob> {
    let payload = json!({
        "version": 1, "id": job_id, "job": job, "data": { "to": "taylor@example.com" },
        "dispatched_at": 1_700_000_000, "deduplication_id": "mail-1",
    });
    create!(FailedJob {
        job_id: job_id,
        connection: connection,
        queue: "default",
        payload: payload.to_string(),
        error: error,
        failed_at: laravel::now()
    })
    .await
}

#[laravel::test]
async fn admins_see_failed_jobs_and_put_them_back(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    let mail = failed(
        "0199f3c2-5b8d-7f3e-9a16-2d4b8e0c7f53",
        "database",
        "app.send_mail",
        "SMTP refused\nat line 1",
    )
    .await?;
    let report = failed(
        "0199f3c2-5b8d-7f3e-9a16-2d4b8e0c7f54",
        "database",
        "app.build_report",
        "disk full",
    )
    .await?;

    app.get("/admin/failed-jobs")
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_see("app.send_mail")
        .assert_see("SMTP refused")
        .assert_see(r#"data-stat="failed">2<"#)
        .assert_see("data-retry-all");
    app.get("/admin/failed-jobs?q=disk")
        .acting_as(&admin)
        .await
        .assert_see("app.build_report")
        .assert_dont_see("app.send_mail");

    app.post(format!("/admin/failed-jobs/{}/retry", mail.id))
        .acting_as(&admin)
        .await
        .assert_redirect_to("/admin/failed-jobs")
        .assert_session_has("flash.success", "admin.failed_jobs.retried");
    assert!(FailedJob::find(mail.id).await?.is_none());
    let (queue, payload, attempts): (String, String, i64) = db::table("jobs")
        .select(["queue", "payload", "attempts"])
        .first()
        .await?
        .expect("requeued");
    let payload: serde_json::Value = serde_json::from_str(&payload)?;
    assert_eq!((queue.as_str(), attempts), ("default", 0));
    assert_eq!(payload["job"], "app.send_mail");
    assert!(payload["dispatched_at"].as_i64() > Some(1_700_000_000));
    assert!(payload.get("deduplication_id").is_none());
    app.assert_database_has("activity_logs", json!({ "action": "admin.failed_job_retried" }))
        .await;

    app.post(format!("/admin/failed-jobs/{}/retry", mail.id))
        .acting_as(&admin)
        .await
        .assert_session_has("flash.error", "admin.failed_jobs.gone");

    app.delete(format!("/admin/failed-jobs/{}", report.id))
        .acting_as(&admin)
        .await
        .assert_session_has("flash.success", "admin.failed_jobs.deleted");
    assert!(FailedJob::find(report.id).await?.is_none());
    assert_eq!(db::table("jobs").count().await?, 1);
    Ok(())
}

#[laravel::test]
async fn jobs_of_other_queues_are_retried_from_the_console(app: Application) -> laravel::Result<()> {
    let admin = root().await?;
    let redis = failed(
        "0199f3c2-5b8d-7f3e-9a16-2d4b8e0c7f60",
        "redis",
        "app.send_mail",
        "timeout",
    )
    .await?;
    let database = failed(
        "0199f3c2-5b8d-7f3e-9a16-2d4b8e0c7f61",
        "database",
        "app.send_mail",
        "timeout",
    )
    .await?;

    app.get("/admin/failed-jobs")
        .acting_as(&admin)
        .await
        .assert_see(&format!("laravel queue:retry {}", redis.job_id))
        .assert_dont_see(&format!("laravel queue:retry {}", database.job_id));
    app.post(format!("/admin/failed-jobs/{}/retry", redis.id))
        .acting_as(&admin)
        .await
        .assert_session_has("flash.error", "admin.failed_jobs.not_retryable");

    app.post("/admin/failed-jobs/retry-all")
        .acting_as(&admin)
        .await
        .assert_session_has("flash.success", "admin.failed_jobs.retried_some");
    let left: Vec<String> = FailedJob::query().pluck(FailedJob::job_id).await?;
    assert_eq!(left, [redis.job_id]);
    assert_eq!(db::table("jobs").filter(col("queue").eq("default")).count().await?, 1);
    app.post("/admin/failed-jobs/retry-all")
        .acting_as(&admin)
        .await
        .assert_session_has("flash.error", "admin.failed_jobs.not_retryable");
    Ok(())
}
