//! How many runs may read a project's code in a day, so that scans of the code never cause a
//! surprise bill. A first scan leaves one item per code folder and one run reads each; every
//! later commit leaves one more item. Beyond the limit that text waits, in the same order and
//! without being dropped, while people's words are still learned.
use super::{dreaming::ready, evidence, settings};
use crate::error::AppResult;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

/// Runs a project may start in 24 hours that read its code.
pub const CODE_RUNS_PER_DAY: i64 = 100;

/// `FROM` clause: the runs of `project` in the last 24 hours that read code.
fn recent(project: &str) -> String {
    format!(
        "FROM vocabulary_runs r WHERE r.project_id={project} AND r.created_at>now()-interval '1 day' \
         AND EXISTS(SELECT 1 FROM vocabulary_evidence c WHERE c.id=ANY(r.evidence_ids) AND c.source='inventory')"
    )
}

/// SQL condition on a settings row `s`: its project has text that a run may read now.
pub(super) fn waits() -> String {
    let (ready, recent) = (ready(), recent("s.project_id"));
    let any = format!(
        "SELECT 1 FROM vocabulary_evidence e WHERE e.project_id=s.project_id AND {ready} AND e.source"
    );
    format!(
        "(EXISTS({any}<>'inventory') OR (EXISTS({any}='inventory') AND (SELECT count(*) {recent})<{CODE_RUNS_PER_DAY}))"
    )
}

/// How many runs of the last 24 hours read the project's code.
pub(super) async fn started(tx: &mut Transaction<'_, Postgres>, project: Uuid) -> AppResult<i64> {
    Ok(
        sqlx::query_scalar(&format!("SELECT count(*) {}", recent("$1")))
            .bind(project)
            .fetch_one(&mut **tx)
            .await?,
    )
}

/// Whether a run over these items reads code.
pub(super) async fn reads(tx: &mut Transaction<'_, Postgres>, leased: &[Uuid]) -> AppResult<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM vocabulary_evidence WHERE id=ANY($1) AND source='inventory')",
    )
    .bind(leased)
    .fetch_one(&mut **tx)
    .await?)
}

/// The project is at its limit: its code waits until the oldest of the counted runs is a day
/// old. The wait is ours, so the retention of that text starts again. Returns how many items
/// wait. Other text keeps its schedule.
pub(super) async fn hold(tx: &mut Transaction<'_, Postgres>, project: Uuid) -> AppResult<u64> {
    let ready = ready();
    let waiting = sqlx::query(&format!("UPDATE vocabulary_evidence SET expires_at=GREATEST(expires_at,now()+make_interval(days=>$2)) WHERE id IN (SELECT id FROM vocabulary_evidence WHERE project_id=$1 AND {ready} AND source='inventory' FOR UPDATE SKIP LOCKED)"))
        .bind(project).bind(evidence::RETENTION_DAYS).execute(&mut **tx).await?.rows_affected();
    let recent = recent("$1");
    sqlx::query(&format!("UPDATE vocabulary_settings SET due_reason='schedule',next_due_at=LEAST(now()+make_interval(hours=>$2),(SELECT r.created_at+interval '1 day' {recent} ORDER BY r.created_at DESC OFFSET $3 LIMIT 1)) WHERE project_id=$1"))
        .bind(project).bind(settings::CADENCE_HOURS).bind(CODE_RUNS_PER_DAY - 1).execute(&mut **tx).await?;
    Ok(waiting)
}
