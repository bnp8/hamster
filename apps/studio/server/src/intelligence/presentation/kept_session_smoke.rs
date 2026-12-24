//! Chief's open question in a thread survives the sleep of its project's workspace. The workspace
//! wakes with its disk, and with it the agent's sessions, so an answer goes on in the session that
//! asked. Only a machine that says it does not have the session ends it. Real PostgreSQL and
//! owning commands; the harness is a mock.
use super::*;
use crate::integrations::conversations::transcripts::{self, SANDBOX_REPLACED};
use axum::http::StatusCode;

/// Long enough for every step that waits for nothing.
const AT_ONCE: Duration = Duration::from_secs(5);

impl Asked {
    /// Chief asked "date" in a thread whose project has a workspace, now serving its first
    /// generation. As Adam does, the agent gives the session only to the member who opened it.
    async fn in_workspace(pool: sqlx::PgPool) -> anyhow::Result<Self> {
        let asked = Self::ask(pool, &["date"]).await?;
        asked.harness.owned.store(true, Ordering::SeqCst);
        sqlx::query("INSERT INTO team_workspaces(project_id,org_id,phase,generation,sandbox_id,sandbox_name) VALUES($1,$2,'active',0,'test','test')")
            .bind(asked.fixture.project)
            .bind(asked.fixture.org)
            .execute(&asked.fixture.state.pool)
            .await?;
        let first = asked.wakes().await?;
        assert_eq!(asked.open().await?, 1);
        assert_eq!(asked.session().await?, active(first));
        Ok(asked)
    }

    /// The workspace slept and serves again, under its next generation.
    async fn wakes(&self) -> anyhow::Result<Uuid> {
        let (pool, project) = (&self.fixture.state.pool, self.fixture.project);
        let binding = Uuid::new_v4();
        let mut tx = pool.begin().await?;
        sqlx::query("UPDATE team_workspace_bindings SET state='revoked',revoked_at=now(),revoke_reason='superseded' WHERE project_id=$1 AND state='active'")
            .bind(project)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE team_workspaces SET phase='active',generation=generation+1 WHERE project_id=$1",
        )
        .bind(project)
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO team_workspace_bindings(id,project_id,generation,sandbox_id,sandbox_name,route_url) SELECT $1,$2,generation,'test','test',$3 FROM team_workspaces WHERE project_id=$2")
            .bind(binding)
            .bind(project)
            .bind(format!("{}/sandboxes/test/", std::env::var("STUDIO_HARNESS_URL")?))
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(binding)
    }

    /// The workspace has served for a while.
    async fn serves_for_a_while(&self, binding: Uuid) -> anyhow::Result<()> {
        sqlx::query("UPDATE team_workspace_bindings SET created_at=created_at-interval '3 minutes' WHERE id=$1")
            .bind(binding)
            .execute(&self.fixture.state.pool)
            .await?;
        Ok(())
    }

    /// The background copy runs.
    async fn copied(&self) -> anyhow::Result<()> {
        let state = &self.fixture.state;
        sqlx::query("UPDATE conversation_sessions SET synced_at=NULL WHERE conversation_id=$1")
            .bind(self.conversation)
            .execute(&state.pool)
            .await?;
        assert!(transcripts::sync_due(state).await?, "the session is due");
        Ok(())
    }

    /// The first session's state, why it ended, and the binding that serves it.
    async fn session(&self) -> anyhow::Result<(String, Option<String>, Option<Uuid>)> {
        Ok(sqlx::query_as("SELECT state,ended_reason,route_binding FROM conversation_sessions WHERE conversation_id=$1 AND harness_session_id='session-1'")
            .bind(self.conversation)
            .fetch_one(&self.fixture.state.pool)
            .await?)
    }

    fn sessions(&self) -> usize {
        self.harness.created.lock().unwrap().len()
    }

    fn reads(&self) -> usize {
        self.harness.bounded_reads.load(Ordering::SeqCst)
    }

    /// `member` answers "date" as a click in a chat channel does.
    async fn answer_in_channel(&self, member: usize) -> AppResult<Value> {
        channel_reply(
            &self.fixture.state,
            self.fixture.members[member],
            self.conversation,
            "date",
            "answer-date",
            "For the date",
        )
        .await
    }

    /// The answer reached the session that asked, once.
    fn answered_once(&self) {
        let sent = self.sent();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(
            sent[0]["inputResponses"],
            json!([{"requestId":"date","text":"For the date"}])
        );
        assert_eq!(self.last_signed()["actor_id"], json!(self.actor));
        assert_eq!(self.sessions(), 1, "no second session");
    }
}

fn active(binding: Uuid) -> (String, Option<String>, Option<Uuid>) {
    ("active".into(), None, Some(binding))
}

#[tokio::test]
#[ignore = "isolated TEST_DATABASE_URL; real owning commands/Pg, mocked harness; no model calls"]
async fn postgres_an_answer_after_a_sleep_goes_on_in_the_session_that_asked() -> anyhow::Result<()>
{
    studio_db::test_util::isolated("kept_session_page", |pool| async move {
        let _identity = crate::identity_fixture::Fixture::start().await?;
        let asked = Asked::in_workspace(pool).await?;
        let woken = asked.wakes().await?;
        let read = asked.reads();
        asked.answer(0, "date").await?;
        asked.answered_once();
        assert_eq!(asked.session().await?, active(woken));
        assert_eq!(asked.reads(), read + 1, "the copy of its history checks it");
        // The same answer again gets its receipt and is not sent again.
        asked.answer(0, "date").await?;
        asked.answered_once();
        asked.server.abort();
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "isolated TEST_DATABASE_URL; real owning commands/Pg, mocked harness; no model calls"]
async fn postgres_the_background_copy_after_a_sleep_does_not_end_the_question() -> anyhow::Result<()>
{
    studio_db::test_util::isolated("kept_session_copy", |pool| async move {
        let _identity = crate::identity_fixture::Fixture::start().await?;
        let asked = Asked::in_workspace(pool).await?;
        let woken = asked.wakes().await?;
        asked.copied().await?;
        assert_eq!(asked.session().await?, active(woken));
        assert_eq!(asked.opened_by_a_teammate().await?, 1);
        asked.answer_in_channel(0).await?;
        asked.answered_once();
        asked.server.abort();
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "isolated TEST_DATABASE_URL; real owning commands/Pg, mocked harness; no model calls"]
async fn postgres_a_teammate_answers_after_a_sleep_in_a_channel() -> anyhow::Result<()> {
    studio_db::test_util::isolated("kept_session_teammate", |pool| async move {
        let _identity = crate::identity_fixture::Fixture::start().await?;
        let asked = Asked::in_workspace(pool).await?;
        asked.wakes().await?;
        asked.answer_in_channel(1).await?;
        asked.answered_once();
        asked.server.abort();
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "isolated TEST_DATABASE_URL; real owning commands/Pg, mocked harness; no model calls"]
async fn postgres_a_machine_without_the_session_still_ends_it() -> anyhow::Result<()> {
    studio_db::test_util::isolated("kept_session_lost", |pool| async move {
        let _identity = crate::identity_fixture::Fixture::start().await?;
        let asked = Asked::in_workspace(pool).await?;
        let first = asked.session().await?.2;
        asked.wakes().await?;
        asked.harness.replace_sandbox();
        let given = asked.answer(0, "date").await;
        assert!(
            matches!(given, Err(AppError::AnswerSessionEnded)),
            "{given:?}"
        );
        assert_eq!(
            asked.session().await?,
            ("ended".into(), Some(SANDBOX_REPLACED.into()), first)
        );
        assert!(asked.sent().is_empty());

        // The conversation goes on in a new session.
        let state = &asked.fixture.state;
        conversations::send(state, asked.actor, asked.conversation, "on", "On Friday.").await?;
        assert_eq!(asked.sessions(), 2);
        assert_eq!(asked.sent().len(), 1);
        asked.server.abort();
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "isolated TEST_DATABASE_URL; real owning commands/Pg, mocked harness; no model calls"]
async fn postgres_a_machine_that_refuses_the_session_ends_it() -> anyhow::Result<()> {
    studio_db::test_util::isolated("kept_session_refused", |pool| async move {
        let _identity = crate::identity_fixture::Fixture::start().await?;
        let asked = Asked::in_workspace(pool).await?;
        asked.wakes().await?;
        *asked.harness.required_revision.lock().unwrap() = Some("another".into());
        asked.copied().await?;
        let (state, reason, _) = asked.session().await?;
        assert_eq!(state, "ended");
        assert_eq!(reason.as_deref(), Some(SANDBOX_REPLACED));
        asked.server.abort();
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "isolated TEST_DATABASE_URL; real owning commands/Pg, mocked harness; no model calls"]
async fn postgres_a_read_while_a_message_is_sent_neither_waits_nor_ends_the_session()
-> anyhow::Result<()> {
    studio_db::test_util::isolated("kept_session_lock", |pool| async move {
        let _identity = crate::identity_fixture::Fixture::start().await?;
        let asked = Asked::in_workspace(pool.clone()).await?;
        let mut sending = pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
            .bind(format!("agent-send:{}", asked.conversation))
            .execute(&mut *sending)
            .await?;
        // The lock is taken at every read.
        for _ in 0..2 {
            let woken = asked.wakes().await?;
            assert_eq!(tokio::time::timeout(AT_ONCE, asked.open()).await??, 1);
            assert_eq!(asked.session().await?, active(woken));
        }
        // Nor in a private conversation, whose earlier check needs that lock.
        sqlx::query("UPDATE agent_conversations SET thread_id=NULL WHERE id=$1")
            .bind(asked.conversation)
            .execute(&pool)
            .await?;
        let woken = asked.wakes().await?;
        let (state, id) = (&asked.fixture.state, asked.conversation);
        let read = conversations::history_as(state, asked.actor, id);
        tokio::time::timeout(AT_ONCE, read).await??;
        assert_eq!(asked.session().await?, active(woken));
        // Also then a machine without the session ends it.
        asked.wakes().await?;
        asked.harness.replace_sandbox();
        tokio::time::timeout(AT_ONCE, asked.copied()).await??;
        assert_eq!(asked.session().await?.0, "ended");
        sending.rollback().await?;
        asked.server.abort();
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "isolated TEST_DATABASE_URL; real owning commands/Pg, mocked harness; no model calls"]
async fn postgres_a_machine_that_cannot_say_ends_the_session_after_a_while() -> anyhow::Result<()> {
    studio_db::test_util::isolated("kept_session_unclear", |pool| async move {
        let _identity = crate::identity_fixture::Fixture::start().await?;
        let asked = Asked::in_workspace(pool).await?;
        let (state, actor, id) = (&asked.fixture.state, asked.actor, asked.conversation);
        let woken = asked.wakes().await?;
        let answers = |status| *asked.harness.stream_status.lock().unwrap() = status;
        for status in [
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::SERVICE_UNAVAILABLE,
        ] {
            answers(Some(status));
            let read = conversations::history_as(state, actor, id).await;
            assert!(matches!(read, Err(AppError::Unavailable(_))), "{status}");
            assert_eq!(asked.session().await?.0, "active", "{status}");
        }
        // No agent there yet: waiting costs the question nothing.
        asked.serves_for_a_while(woken).await?;
        let read = conversations::history_as(state, actor, id).await;
        assert!(matches!(read, Err(AppError::Unavailable(_))));
        assert_eq!(asked.session().await?.0, "active");
        // An agent that is there and still cannot give the session.
        answers(Some(StatusCode::INTERNAL_SERVER_ERROR));
        conversations::history_as(state, actor, id).await?;
        assert_eq!(asked.session().await?.0, "ended");
        answers(None);
        conversations::send(state, actor, id, "on", "On Friday.").await?;
        assert_eq!(asked.sessions(), 2);
        asked.server.abort();
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "isolated TEST_DATABASE_URL; real owning commands/Pg, mocked harness; no model calls"]
async fn postgres_a_person_without_access_gets_nothing_by_a_kept_session() -> anyhow::Result<()> {
    studio_db::test_util::isolated("kept_session_outsider", |pool| async move {
        let _identity = crate::identity_fixture::Fixture::start().await?;
        let asked = Asked::in_workspace(pool.clone()).await?;
        let before = asked.session().await?;
        asked.wakes().await?;
        let outsider = Uuid::new_v4();
        sqlx::query("INSERT INTO users(id,name) VALUES($1,'Outsider')")
            .bind(outsider)
            .execute(&pool)
            .await?;
        let read = asked.reads();
        let (state, id) = (&asked.fixture.state, asked.conversation);
        assert!(
            conversations::history_as(state, outsider, id)
                .await
                .is_err()
        );
        assert!(channel_requests(state, outsider, id).await.is_err());
        assert!(
            channel_reply(state, outsider, id, "date", "answer-date", "Friday")
                .await
                .is_err()
        );
        assert_eq!(asked.reads(), read, "the agent is not asked");
        assert_eq!(asked.session().await?, before);
        asked.nothing_sent().await;
        asked.server.abort();
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "isolated TEST_DATABASE_URL; real owning commands/Pg, mocked harness; no model calls"]
async fn postgres_the_first_message_after_a_sleep_costs_one_question_to_the_agent()
-> anyhow::Result<()> {
    studio_db::test_util::isolated("kept_session_message", |pool| async move {
        let _identity = crate::identity_fixture::Fixture::start().await?;
        let asked = Asked::in_workspace(pool).await?;
        let (state, id) = (&asked.fixture.state, asked.conversation);
        let woken = asked.wakes().await?;
        let read = asked.reads();
        // A page shows the stored conversation without a question to the agent.
        conversations::stored_history(state, asked.actor, id).await?;
        assert_eq!(asked.reads(), read);

        conversations::send(state, asked.actor, id, "on", "On Friday.").await?;
        assert_eq!(
            asked.reads(),
            read + 1,
            "it takes the place of a new session"
        );
        assert_eq!(asked.sessions(), 1);
        assert_eq!(asked.sent().len(), 1);
        assert_eq!(asked.session().await?, active(woken));
        asked.server.abort();
        Ok(())
    })
    .await
}

/// The agent takes messages only from the member who opened a session, and a sleep always gave
/// the next one who writes a session of their own.
#[tokio::test]
#[ignore = "isolated TEST_DATABASE_URL; real owning commands/Pg, mocked harness; no model calls"]
async fn postgres_a_teammate_who_writes_first_after_a_sleep_is_not_refused() -> anyhow::Result<()> {
    studio_db::test_util::isolated("kept_session_other", |pool| async move {
        let _identity = crate::identity_fixture::Fixture::start().await?;
        let asked = Asked::in_workspace(pool).await?;
        let (state, id) = (&asked.fixture.state, asked.conversation);
        let teammate = asked.fixture.members[1];
        asked.wakes().await?;
        // Also when the background copy has kept the session before.
        asked.copied().await?;
        conversations::send(state, teammate, id, "teammate", "And the text?").await?;
        assert_eq!(asked.sessions(), 2);
        assert_eq!(asked.last_signed()["actor_id"], json!(teammate));
        assert_eq!(asked.session().await?.0, "ended");
        asked.server.abort();
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "isolated TEST_DATABASE_URL; real owning commands/Pg, mocked harness; no model calls"]
async fn postgres_a_teammates_message_does_not_end_a_session_in_use_after_a_sleep()
-> anyhow::Result<()> {
    studio_db::test_util::isolated("kept_session_in_use", |pool| async move {
        let _identity = crate::identity_fixture::Fixture::start().await?;
        let asked = Asked::in_workspace(pool).await?;
        let (state, id) = (&asked.fixture.state, asked.conversation);
        let woken = asked.wakes().await?;
        asked.answer(0, "date").await?;
        let refused =
            conversations::send(state, asked.fixture.members[1], id, "teammate", "And?").await;
        assert!(matches!(refused, Err(AppError::Forbidden)), "{refused:?}");
        assert_eq!(asked.session().await?, active(woken));
        asked.answered_once();
        asked.server.abort();
        Ok(())
    })
    .await
}
