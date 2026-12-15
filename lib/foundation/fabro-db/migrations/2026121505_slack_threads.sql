-- Slack threads that belong to runs: the thread under the message that
-- started a run from Slack (question_id NULL), and each question message a
-- freeform answer can reply to (question_id set). Kept in the database so
-- replies still reach their run after a restart.
CREATE TABLE slack_threads (
    channel_id    TEXT NOT NULL,
    thread_ts     TEXT NOT NULL,
    run_id        TEXT NOT NULL,
    question_id   TEXT,
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (channel_id, thread_ts, question_id)
);

CREATE INDEX slack_threads_by_run ON slack_threads(run_id);
