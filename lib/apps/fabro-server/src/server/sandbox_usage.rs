//! What each of a run's sandboxes used, kept by the server.
//!
//! A provider that bills machine time (Boat) reports it per sandbox, and may
//! forget a deleted sandbox (Boat after 30 days). A supervisor here reads
//! each Boat run's sandboxes every [`TICK`] while the run is live, once more
//! after each sandbox stops, and keeps the answer in `run_sandbox_usage`; a
//! row is *settled* once it was read after its sandbox stopped. Waking a
//! finished run's sandbox from the Sandbox tab unsettles its rows, so the
//! extra time is counted. The run's usage endpoint serves these rows.
//!
//! A run's sandboxes are the ones its `scope.acquired` records name (the
//! record outlives the sandbox), the ones the provider lists under the
//! run's `petri.run` label, and the ones already stored. When a finished
//! run settles, the provider's own per-label total is compared with the sum
//! of its rows, and a difference is logged: it would mean a sandbox none of
//! those knew.
//!
//! It runs in the server, not the worker, so it survives worker restarts
//! and needs no record kind in the run's event stream.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use fabro_db::DbPool;
use fabro_types::{RunId, RunStatusKind, SandboxProviderKind, SandboxUsage};
use lithos_llm::types::{Cost, CostSource};
use sandbox_driver_boat::BoatClient;
use sandbox_driver_boat::client::{LONGEST_USAGE_WINDOW, SandboxUsageReport};
use sqlx::Row as _;
use sqlx::sqlite::SqliteRow;
use tokio::task::JoinHandle;
use tokio::time;

use super::AppState;

/// How often live runs' sandboxes are read.
const TICK: Duration = Duration::from_mins(2);

/// How many stream items one page of the `scope.acquired` scan reads.
const STREAM_PAGE: usize = 500;

/// The run statuses whose sandboxes may be up and billing.
const LIVE_STATUSES: &[RunStatusKind] = &[
    RunStatusKind::Submitted,
    RunStatusKind::Pending,
    RunStatusKind::Runnable,
    RunStatusKind::Starting,
    RunStatusKind::Running,
    RunStatusKind::Blocked,
    RunStatusKind::Paused,
];

/// One stored row: the usage as last read, and whether it was read after
/// the sandbox stopped.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StoredSandboxUsage {
    pub(crate) usage:   SandboxUsage,
    pub(crate) settled: bool,
}

/// `run_sandbox_usage` over the server's database.
#[derive(Clone)]
pub(crate) struct SandboxUsageStore {
    pool: DbPool,
}

impl SandboxUsageStore {
    pub(crate) fn new(pool: DbPool) -> Self {
        Self { pool }
    }

    pub(crate) async fn upsert(
        &self,
        run_id: RunId,
        usage: &SandboxUsage,
        settled: bool,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO run_sandbox_usage (run_id, sandbox_id, provider, size, billed_seconds, \
             machine_seconds, cost_usd_micros, peak_cpu, peak_memory_bytes, oom_kills, running, \
             captured_at_ms, settled) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT (run_id, sandbox_id) DO UPDATE SET provider = excluded.provider, \
             size = excluded.size, billed_seconds = excluded.billed_seconds, \
             machine_seconds = excluded.machine_seconds, \
             cost_usd_micros = excluded.cost_usd_micros, peak_cpu = excluded.peak_cpu, \
             peak_memory_bytes = excluded.peak_memory_bytes, oom_kills = excluded.oom_kills, \
             running = excluded.running, captured_at_ms = excluded.captured_at_ms, \
             settled = excluded.settled",
        )
        .bind(run_id.to_string())
        .bind(&usage.sandbox_id)
        .bind(usage.provider.as_str())
        .bind(usage.size.as_deref())
        .bind(sql_int(usage.billed_seconds))
        .bind(usage.machine_seconds.map(sql_int))
        .bind(usage.cost.map(|cost| sql_int(cost.usd_micros)))
        .bind(usage.peak_cpu)
        .bind(usage.peak_memory_bytes.map(sql_int))
        .bind(usage.oom_kills)
        .bind(usage.running)
        .bind(usage.captured_at.timestamp_millis())
        .bind(settled)
        .execute(&self.pool)
        .await
        .context("storing a sandbox's usage")?;
        Ok(())
    }

    /// Mark a stored row settled without reading it again: the provider no
    /// longer knows the sandbox, so the stored copy is final.
    pub(crate) async fn settle(&self, run_id: RunId, sandbox_id: &str) -> Result<()> {
        sqlx::query(
            "UPDATE run_sandbox_usage SET settled = 1, running = 0 \
             WHERE run_id = ? AND sandbox_id = ?",
        )
        .bind(run_id.to_string())
        .bind(sandbox_id)
        .execute(&self.pool)
        .await
        .context("settling a sandbox's usage")?;
        Ok(())
    }

    /// The run's rows, oldest capture first.
    pub(crate) async fn for_run(&self, run_id: RunId) -> Result<Vec<StoredSandboxUsage>> {
        let rows = sqlx::query(
            "SELECT sandbox_id, provider, size, billed_seconds, machine_seconds, \
             cost_usd_micros, peak_cpu, peak_memory_bytes, oom_kills, running, captured_at_ms, \
             settled FROM run_sandbox_usage WHERE run_id = ? ORDER BY captured_at_ms, sandbox_id",
        )
        .bind(run_id.to_string())
        .fetch_all(&self.pool)
        .await
        .context("reading a run's sandbox usage")?;
        rows.iter().map(stored_row).collect()
    }

    /// A woken sandbox runs again: its run's rows are read on later ticks.
    pub(crate) async fn unsettle_run(&self, run_id: RunId) -> Result<()> {
        sqlx::query("UPDATE run_sandbox_usage SET settled = 0 WHERE run_id = ?")
            .bind(run_id.to_string())
            .execute(&self.pool)
            .await
            .context("unsettling a run's sandbox usage")?;
        Ok(())
    }

    pub(crate) async fn unsettled_runs(&self) -> Result<Vec<RunId>> {
        let rows = sqlx::query("SELECT DISTINCT run_id FROM run_sandbox_usage WHERE settled = 0")
            .fetch_all(&self.pool)
            .await
            .context("listing runs with unsettled sandbox usage")?;
        rows.iter()
            .map(|row| {
                let id: String = row.try_get("run_id")?;
                id.parse::<RunId>()
                    .map_err(|err| anyhow::anyhow!("invalid run id {id:?}: {err}"))
            })
            .collect()
    }

    pub(crate) async fn delete_for_run(&self, run_id: RunId) -> Result<()> {
        sqlx::query("DELETE FROM run_sandbox_usage WHERE run_id = ?")
            .bind(run_id.to_string())
            .execute(&self.pool)
            .await
            .context("deleting a run's sandbox usage")?;
        Ok(())
    }
}

fn sql_int(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn sql_uint(value: Option<i64>) -> Option<u64> {
    value.and_then(|value| u64::try_from(value).ok())
}

fn stored_row(row: &SqliteRow) -> Result<StoredSandboxUsage> {
    let provider: String = row.try_get("provider")?;
    let captured_at_ms: i64 = row.try_get("captured_at_ms")?;
    Ok(StoredSandboxUsage {
        usage:   SandboxUsage {
            provider:          provider
                .parse()
                .map_err(|err| anyhow::anyhow!("invalid sandbox provider {provider:?}: {err}"))?,
            sandbox_id:        row.try_get("sandbox_id")?,
            size:              row.try_get("size")?,
            billed_seconds:    sql_uint(Some(row.try_get("billed_seconds")?)).unwrap_or_default(),
            machine_seconds:   sql_uint(row.try_get("machine_seconds")?),
            cost:              sql_uint(row.try_get("cost_usd_micros")?).map(|usd_micros| Cost {
                usd_micros,
                source: CostSource::Provider,
            }),
            peak_cpu:          row.try_get("peak_cpu")?,
            peak_memory_bytes: sql_uint(row.try_get("peak_memory_bytes")?),
            oom_kills:         row.try_get("oom_kills")?,
            running:           row.try_get("running")?,
            captured_at:       DateTime::from_timestamp_millis(captured_at_ms)
                .context("invalid capture time")?,
        },
        settled: row.try_get("settled")?,
    })
}

/// The sum of the rows' costs, when every row has one.
pub(crate) fn total_cost(rows: &[SandboxUsage]) -> Option<Cost> {
    if rows.is_empty() {
        return None;
    }
    rows.iter()
        .map(|row| row.cost)
        .try_fold(0_u64, |sum, cost| {
            Some(sum.saturating_add(cost?.usd_micros))
        })
        .map(|usd_micros| Cost {
            usd_micros,
            source: CostSource::Provider,
        })
}

/// Where a provider's per-sandbox usage comes from.
#[async_trait]
pub(crate) trait UsageSource: Send + Sync {
    /// One sandbox's usage, or `None` when the provider no longer knows it.
    async fn usage(&self, sandbox_id: &str) -> Result<Option<SandboxUsage>>;
    /// The ids the provider lists under the run's `petri.run` label.
    async fn labelled(&self, run_id: RunId) -> Result<Vec<String>>;
    /// The provider's own billed seconds for the run's label, when it has
    /// a per-label total.
    async fn label_total(&self, run_id: RunId) -> Result<Option<u64>>;
}

/// Boat's usage, read with the server's key.
pub(crate) struct BoatUsageSource {
    client: BoatClient,
}

impl BoatUsageSource {
    pub(crate) fn new(client: BoatClient) -> Self {
        Self { client }
    }
}

#[async_trait]
impl UsageSource for BoatUsageSource {
    async fn usage(&self, sandbox_id: &str) -> Result<Option<SandboxUsage>> {
        match self.client.usage(sandbox_id, None).await {
            Ok(report) => Ok(Some(boat_usage(&report, Utc::now()))),
            Err(err) if err.is_not_found() => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    async fn labelled(&self, run_id: RunId) -> Result<Vec<String>> {
        let labels = BTreeMap::from([("petri.run".to_owned(), run_id.to_string())]);
        let sandboxes = self.client.list(&labels).await?;
        Ok(sandboxes.into_iter().map(|sandbox| sandbox.id).collect())
    }

    async fn label_total(&self, run_id: RunId) -> Result<Option<u64>> {
        // Boat's window is 31 days at most; a run's sandboxes are older only
        // when the run is, and the comparison is a log line.
        let since = std::time::SystemTime::now() - LONGEST_USAGE_WINDOW;
        let usage = self.client.usage_by_label("petri.run", Some(since)).await?;
        let run = run_id.to_string();
        Ok(usage
            .groups
            .iter()
            .find(|group| group.value.as_deref() == Some(run.as_str()))
            .map(|group| group.seconds))
    }
}

/// Boat's report as Fabro's provider-neutral usage. The cost is Boat's own
/// list-price figure; the machine time is the billed time over the size's
/// multiplier.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "seconds and micro-dollars are far inside f64's exact range and non-negative"
)]
pub(crate) fn boat_usage(report: &SandboxUsageReport, captured_at: DateTime<Utc>) -> SandboxUsage {
    let machine_seconds = report
        .billing_multiplier
        .filter(|multiplier| *multiplier > 0.0)
        .map(|multiplier| (report.seconds as f64 / multiplier).round() as u64);
    SandboxUsage {
        provider: SandboxProviderKind::BOAT,
        sandbox_id: report.sandbox_id.clone(),
        size: report.sandbox_type.clone(),
        billed_seconds: report.seconds,
        machine_seconds,
        cost: Some(Cost {
            usd_micros: (report.dollars.max(0.0) * 1_000_000.0).round() as u64,
            source:     CostSource::Provider,
        }),
        peak_cpu: report.peak_cpu,
        peak_memory_bytes: report.peak_memory_bytes,
        oom_kills: report.oom_kills,
        running: report.running && report.deleted_at.is_none(),
        captured_at,
    }
}

/// What one pass over a run found.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct RunPass {
    /// Every stored row of the run is settled after the pass.
    pub(crate) settled: bool,
    /// Rows the pass read and stored.
    pub(crate) read:    usize,
}

/// Read and store the usage of a run's sandboxes. A live run's sandboxes
/// are all read; a finished run's settled rows are not read again.
pub(crate) async fn collect_run(
    store: &SandboxUsageStore,
    source: &dyn UsageSource,
    run_id: RunId,
    acquired: &BTreeSet<String>,
    live: bool,
) -> Result<RunPass> {
    let stored: HashMap<String, StoredSandboxUsage> = store
        .for_run(run_id)
        .await?
        .into_iter()
        .map(|row| (row.usage.sandbox_id.clone(), row))
        .collect();
    let mut ids: BTreeSet<String> = acquired.clone();
    ids.extend(stored.keys().cloned());
    match source.labelled(run_id).await {
        Ok(labelled) => ids.extend(labelled),
        Err(err) => tracing::warn!(
            run_id = %run_id,
            error = %format!("{err:#}"),
            "Could not list a run's sandboxes by label"
        ),
    }

    let mut pass = RunPass::default();
    for id in &ids {
        if !live && stored.get(id).is_some_and(|row| row.settled) {
            continue;
        }
        match source.usage(id).await {
            Ok(Some(usage)) => {
                let settled = !usage.running;
                store.upsert(run_id, &usage, settled).await?;
                pass.read += 1;
            }
            Ok(None) => {
                if stored.contains_key(id) {
                    store.settle(run_id, id).await?;
                }
            }
            Err(err) => tracing::warn!(
                run_id = %run_id,
                sandbox_id = %id,
                error = %format!("{err:#}"),
                "Could not read a sandbox's usage"
            ),
        }
    }
    pass.settled = store.for_run(run_id).await?.iter().all(|row| row.settled);
    Ok(pass)
}

/// Log when the provider's own total for the run differs from the sum of
/// its stored rows.
pub(crate) async fn reconcile_run(
    store: &SandboxUsageStore,
    source: &dyn UsageSource,
    run_id: RunId,
) -> Result<Option<i128>> {
    let Some(provider_total) = source.label_total(run_id).await? else {
        return Ok(None);
    };
    let stored_total: u64 = store
        .for_run(run_id)
        .await?
        .iter()
        .map(|row| row.usage.billed_seconds)
        .sum();
    let difference = i128::from(provider_total) - i128::from(stored_total);
    if difference != 0 {
        tracing::warn!(
            run_id = %run_id,
            provider_seconds = provider_total,
            stored_seconds = stored_total,
            "A run's sandbox usage differs from the provider's total for its label"
        );
    }
    Ok(Some(difference))
}

/// The sandbox ids a run's `scope.acquired` records name for `provider`,
/// read from the stream after `after`. Returns the ids and the last
/// sequence read.
async fn acquired_after(
    state: &AppState,
    run_id: RunId,
    provider: &SandboxProviderKind,
    mut after: u64,
) -> Result<(BTreeSet<String>, u64)> {
    let mut ids = BTreeSet::new();
    loop {
        let items = state
            .petri_projector
            .stream_after(run_id, after, STREAM_PAGE)
            .await
            .context("reading the run's stream")?;
        for item in &items {
            if item.name() != Some("scope.acquired") {
                continue;
            }
            let body = item.item.pointer("/record/body");
            let named = body
                .and_then(|body| body.get("provider"))
                .and_then(serde_json::Value::as_str);
            let instance = body
                .and_then(|body| body.get("instance"))
                .and_then(serde_json::Value::as_str);
            if let (Some(named), Some(instance)) = (named, instance) {
                if named == provider.as_str() {
                    ids.insert(instance.to_owned());
                }
            }
        }
        let Some(last) = items.last() else {
            return Ok((ids, after));
        };
        after = last.stream_seq;
        if items.len() < STREAM_PAGE {
            return Ok((ids, after));
        }
    }
}

/// What the supervisor remembers between ticks: each run's acquired ids
/// and how far its stream was read, and the runs seen live last tick.
#[derive(Default)]
struct SupervisorMemory {
    acquired:  HashMap<RunId, (BTreeSet<String>, u64)>,
    live_last: HashSet<RunId>,
}

pub(crate) fn spawn_sandbox_usage_supervisor(state: Arc<AppState>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut memory = SupervisorMemory::default();
        let mut interval = time::interval(TICK);
        interval.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            if let Err(err) = Box::pin(tick(&state, &mut memory)).await {
                tracing::warn!(error = %format!("{err:#}"), "Sandbox usage pass failed");
            }
        }
    })
}

async fn tick(state: &AppState, memory: &mut SupervisorMemory) -> Result<()> {
    let access = state
        .provider_access()
        .await
        .context("reading the sandbox providers' credentials")?;
    let Some(credentials) = access.boat.as_ref() else {
        return Ok(());
    };
    let source = BoatUsageSource::new(credentials.client().context("connecting to Boat")?);
    let store = SandboxUsageStore::new(state.db_pool.clone());

    let live: HashSet<RunId> = state
        .stores
        .run_summaries
        .list_by_statuses(LIVE_STATUSES, Utc::now())
        .await
        .context("listing live runs")?
        .into_iter()
        .filter(|run| {
            run.sandbox
                .as_ref()
                .is_some_and(|sandbox| sandbox.plan().provider == SandboxProviderKind::BOAT)
        })
        .map(|run| run.id)
        .collect();
    let unsettled: HashSet<RunId> = store.unsettled_runs().await?.into_iter().collect();
    // A run that ended since the last tick gets one full pass as finished,
    // so a sandbox it made and stopped between ticks is still counted.
    let ended: HashSet<RunId> = memory.live_last.difference(&live).copied().collect();

    let candidates: BTreeSet<RunId> = live
        .iter()
        .chain(&unsettled)
        .chain(&ended)
        .copied()
        .collect();
    for run_id in candidates {
        let (known, after) = memory.acquired.remove(&run_id).unwrap_or_default();
        let (mut ids, after) = match acquired_after(
            state,
            run_id,
            &SandboxProviderKind::BOAT,
            after,
        )
        .await
        {
            Ok((found, after)) => (found, after),
            Err(err) => {
                tracing::warn!(run_id = %run_id, error = %format!("{err:#}"), "Could not read a run's acquired sandboxes");
                (BTreeSet::new(), after)
            }
        };
        ids.extend(known);
        let is_live = live.contains(&run_id);
        let pass = collect_run(&store, &source, run_id, &ids, is_live).await;
        match pass {
            Ok(pass) if !is_live && pass.settled => {
                if pass.read > 0 {
                    if let Err(err) = reconcile_run(&store, &source, run_id).await {
                        tracing::warn!(run_id = %run_id, error = %format!("{err:#}"), "Could not compare a run's sandbox usage with the provider's total");
                    }
                }
            }
            Ok(_) => {
                memory.acquired.insert(run_id, (ids, after));
            }
            Err(err) => {
                tracing::warn!(run_id = %run_id, error = %format!("{err:#}"), "Could not collect a run's sandbox usage");
                memory.acquired.insert(run_id, (ids, after));
            }
        }
    }
    memory.live_last = live;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use fabro_db::Database;

    use super::*;

    struct FakeSource {
        usage:    Mutex<HashMap<String, Option<SandboxUsage>>>,
        labelled: Vec<String>,
        total:    Option<u64>,
        reads:    Mutex<Vec<String>>,
    }

    impl FakeSource {
        fn new(labelled: &[&str]) -> Self {
            Self {
                usage:    Mutex::new(HashMap::new()),
                labelled: labelled.iter().map(|id| (*id).to_owned()).collect(),
                total:    None,
                reads:    Mutex::new(Vec::new()),
            }
        }

        fn set(&self, id: &str, billed: u64, running: bool) {
            self.usage
                .lock()
                .unwrap()
                .insert(id.to_owned(), Some(usage(id, billed, running)));
        }

        fn forget(&self, id: &str) {
            self.usage.lock().unwrap().insert(id.to_owned(), None);
        }

        fn take_reads(&self) -> Vec<String> {
            std::mem::take(&mut *self.reads.lock().unwrap())
        }
    }

    #[async_trait]
    impl UsageSource for FakeSource {
        async fn usage(&self, sandbox_id: &str) -> Result<Option<SandboxUsage>> {
            self.reads.lock().unwrap().push(sandbox_id.to_owned());
            Ok(self
                .usage
                .lock()
                .unwrap()
                .get(sandbox_id)
                .cloned()
                .flatten())
        }

        async fn labelled(&self, _run_id: RunId) -> Result<Vec<String>> {
            Ok(self.labelled.clone())
        }

        async fn label_total(&self, _run_id: RunId) -> Result<Option<u64>> {
            Ok(self.total)
        }
    }

    fn usage(id: &str, billed: u64, running: bool) -> SandboxUsage {
        SandboxUsage {
            provider: SandboxProviderKind::BOAT,
            sandbox_id: id.to_owned(),
            size: Some("default".to_owned()),
            billed_seconds: billed,
            machine_seconds: Some(billed),
            cost: Some(Cost {
                usd_micros: billed * 10,
                source:     CostSource::Provider,
            }),
            peak_cpu: Some(50.0),
            peak_memory_bytes: Some(1024),
            oom_kills: Some(0),
            running,
            captured_at: DateTime::from_timestamp_millis(1_796_558_400_000).unwrap(),
        }
    }

    async fn store() -> (tempfile::TempDir, SandboxUsageStore) {
        let dir = tempfile::tempdir().unwrap();
        let database = Database::connect(dir.path().join("fabro.sqlite3"))
            .await
            .unwrap();
        database.migrate().await.unwrap();
        (dir, SandboxUsageStore::new(database.clone_pool()))
    }

    fn run() -> RunId {
        "01JZ0000000000000000000000".parse().unwrap()
    }

    fn ids(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    #[tokio::test]
    async fn a_live_runs_two_sandboxes_each_get_a_row_on_every_tick() {
        let (_dir, store) = store().await;
        // One sandbox the run's records name, one only the label lists.
        let source = FakeSource::new(&["bx_labelled"]);
        source.set("bx_acquired", 60, true);
        source.set("bx_labelled", 30, true);

        let pass = collect_run(&store, &source, run(), &ids(&["bx_acquired"]), true)
            .await
            .unwrap();
        assert_eq!(pass, RunPass {
            settled: false,
            read:    2,
        });
        source.set("bx_acquired", 180, true);
        collect_run(&store, &source, run(), &ids(&["bx_acquired"]), true)
            .await
            .unwrap();
        let rows = store.for_run(run()).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].usage.sandbox_id, "bx_acquired");
        assert_eq!(rows[0].usage.billed_seconds, 180);
        assert_eq!(rows[0].usage, usage("bx_acquired", 180, true));
        assert!(rows.iter().all(|row| !row.settled));
    }

    #[tokio::test]
    async fn a_stopped_sandbox_gets_one_more_read_and_settles() {
        let (_dir, store) = store().await;
        let source = FakeSource::new(&[]);
        source.set("bx_1", 60, true);
        collect_run(&store, &source, run(), &ids(&["bx_1"]), true)
            .await
            .unwrap();
        // The run ends and the sandbox stops: the next pass reads it once
        // more and settles it; later passes do not read it.
        source.set("bx_1", 90, false);
        source.take_reads();
        let pass = collect_run(&store, &source, run(), &BTreeSet::new(), false)
            .await
            .unwrap();
        assert!(pass.settled);
        assert_eq!(source.take_reads(), vec!["bx_1"]);
        collect_run(&store, &source, run(), &BTreeSet::new(), false)
            .await
            .unwrap();
        assert!(source.take_reads().is_empty());
        assert!(store.unsettled_runs().await.unwrap().is_empty());
        assert_eq!(
            store.for_run(run()).await.unwrap()[0].usage.billed_seconds,
            90
        );
    }

    #[tokio::test]
    async fn a_woken_sandbox_is_unsettled_and_counted_again() {
        let (_dir, store) = store().await;
        let source = FakeSource::new(&[]);
        source.set("bx_1", 90, false);
        collect_run(&store, &source, run(), &ids(&["bx_1"]), false)
            .await
            .unwrap();
        assert!(store.unsettled_runs().await.unwrap().is_empty());

        store.unsettle_run(run()).await.unwrap();
        assert_eq!(store.unsettled_runs().await.unwrap(), vec![run()]);
        source.set("bx_1", 150, true);
        let pass = collect_run(&store, &source, run(), &BTreeSet::new(), false)
            .await
            .unwrap();
        assert!(!pass.settled);
        assert_eq!(
            store.for_run(run()).await.unwrap()[0].usage.billed_seconds,
            150
        );
    }

    #[tokio::test]
    async fn a_sandbox_deleted_between_ticks_is_found_through_its_record() {
        let (_dir, store) = store().await;
        // Deleted: no longer listed under the label, but Boat still answers
        // for its usage and the run's `scope.acquired` names it.
        let source = FakeSource::new(&[]);
        source.set("bx_gone", 45, false);
        let pass = collect_run(&store, &source, run(), &ids(&["bx_gone"]), false)
            .await
            .unwrap();
        assert_eq!(pass.read, 1);
        assert_eq!(
            store.for_run(run()).await.unwrap()[0].usage.billed_seconds,
            45
        );
    }

    #[tokio::test]
    async fn a_forgotten_sandbox_keeps_its_stored_copy() {
        let (_dir, store) = store().await;
        let source = FakeSource::new(&[]);
        source.set("bx_1", 60, true);
        collect_run(&store, &source, run(), &ids(&["bx_1"]), true)
            .await
            .unwrap();
        source.forget("bx_1");
        let pass = collect_run(&store, &source, run(), &BTreeSet::new(), false)
            .await
            .unwrap();
        assert!(pass.settled);
        let rows = store.for_run(run()).await.unwrap();
        assert_eq!(rows[0].usage.billed_seconds, 60);
        assert!(!rows[0].usage.running);
    }

    #[tokio::test]
    async fn the_providers_label_total_is_compared_with_the_rows() {
        let (_dir, store) = store().await;
        let mut source = FakeSource::new(&[]);
        source.total = Some(100);
        source.set("bx_1", 60, false);
        collect_run(&store, &source, run(), &ids(&["bx_1"]), false)
            .await
            .unwrap();
        assert_eq!(
            reconcile_run(&store, &source, run()).await.unwrap(),
            Some(40)
        );
        store.delete_for_run(run()).await.unwrap();
        assert!(store.for_run(run()).await.unwrap().is_empty());
    }

    #[test]
    fn boat_usage_derives_machine_time_and_cost() {
        let report = SandboxUsageReport {
            sandbox_id:         "bx_1".to_owned(),
            sandbox_type:       Some("small".to_owned()),
            billing_multiplier: Some(0.5),
            seconds:            4980,
            dollars:            0.0498,
            running:            true,
            deleted_at:         None,
            peak_memory_bytes:  Some(3_221_225_472),
            peak_cpu:           Some(97.4),
            oom_kills:          Some(0),
        };
        let usage = boat_usage(&report, Utc::now());
        assert_eq!(usage.machine_seconds, Some(9960));
        assert_eq!(usage.cost.map(|cost| cost.usd_micros), Some(49_800));
        assert!(usage.running);
        let deleted = boat_usage(
            &SandboxUsageReport {
                deleted_at: Some("2026-12-22T00:00:00Z".to_owned()),
                ..report
            },
            Utc::now(),
        );
        assert!(!deleted.running);
    }

    #[test]
    fn a_total_cost_needs_every_rows_cost() {
        let rows = vec![usage("bx_1", 10, false), usage("bx_2", 20, false)];
        assert_eq!(total_cost(&rows).map(|cost| cost.usd_micros), Some(300));
        let mut unpriced = rows;
        unpriced[1].cost = None;
        assert_eq!(total_cost(&unpriced), None);
        assert_eq!(total_cost(&[]), None);
    }
}
