use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use chrono::Utc;
use dashmap::DashMap;
use futures::future::join_all;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, Notify};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::discovery::{discover_targets, parse_ports_env, CdpTargetInfo};
use crate::profiles::AppProfile;
use crate::session::run_cdp_prompt;
use crate::state_machine::{SubAgentTask, TaskState};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DispatchRequest {
    /// Target identifier from `list_cdp_targets` (e.g. `9222:PAGE_ID`) or port/profile hint.
    pub target_id: String,
    pub prompt: String,
    #[serde(default)]
    pub profile_override: Option<String>,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
}

fn default_timeout_ms() -> u64 {
    120_000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DispatchReceipt {
    pub task_id: String,
    pub target_id: String,
    pub profile_id: String,
    pub state: TaskState,
}

const MAX_RETAINED_TASKS: usize = 256;

/// Manages concurrent background CDP Sub-agent tasks across multiple AI desktop windows.
#[derive(Clone, Default)]
pub struct SubAgentOrchestrator {
    tasks: Arc<DashMap<String, SubAgentTask>>,
    notifiers: Arc<DashMap<String, Arc<Notify>>>,
    target_locks: Arc<DashMap<String, Arc<Mutex<()>>>>,
}

impl SubAgentOrchestrator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the shared Tier-2 per-CDP-target mutex so `dispatch_task`, `cdp_observe`,
    /// and `cdp_action` serialize cleanly on the same browser tab while staying parallel across tabs.
    pub fn target_lock(&self, target_id: &str) -> Arc<Mutex<()>> {
        let key = target_id.trim().to_ascii_lowercase();
        let lock = self
            .target_locks
            .entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone();
        if self.target_locks.len() > 256 {
            self.target_locks.retain(|_, v| Arc::strong_count(v) > 1);
        }
        lock
    }

    /// Prunes oldest terminal tasks & notifiers to prevent unbounded memory growth.
    fn prune_terminal_tasks(&self) {
        if self.tasks.len() <= MAX_RETAINED_TASKS {
            return;
        }
        let mut terminal: Vec<(String, chrono::DateTime<Utc>)> = self
            .tasks
            .iter()
            .filter(|e| e.value().state.is_terminal())
            .map(|e| (e.key().clone(), e.value().updated_at))
            .collect();
        terminal.sort_by_key(|(_, ts)| *ts);
        let to_drop = self.tasks.len().saturating_sub(MAX_RETAINED_TASKS / 2);
        for (tid, _) in terminal.into_iter().take(to_drop) {
            self.tasks.remove(&tid);
            self.notifiers.remove(&tid);
        }
    }

    pub async fn discover(&self, custom_ports: Option<&[u16]>) -> Vec<CdpTargetInfo> {
        let ports = match custom_ports {
            Some(p) if !p.is_empty() => p.to_vec(),
            _ => parse_ports_env(),
        };
        discover_targets(&ports).await
    }

    pub async fn resolve_target_info(&self, query: &str) -> Result<CdpTargetInfo> {
        let targets = self.discover(None).await;
        resolve_target(&targets, query).ok_or_else(|| {
            anyhow!(
                "CDP target `{query}` not found. Run `list_cdp_targets` or launch the Electron app with `--remote-debugging-port=9222`."
            )
        })
    }

    /// Dispatches a prompt asynchronously to a CDP-enabled AI desktop target.
    /// Returns immediately with a `task_id`; callers collect results via `wait_tasks`.
    pub async fn dispatch_task(
        &self,
        req: DispatchRequest,
        cancel: CancellationToken,
    ) -> Result<DispatchReceipt> {
        if cancel.is_cancelled() {
            return Err(anyhow!(
                "cannot dispatch task while global kill switch is active"
            ));
        }
        if req.prompt.trim().is_empty() {
            return Err(anyhow!("prompt must not be empty"));
        }
        if req.target_id.trim().is_empty() {
            return Err(anyhow!("target_id must not be empty"));
        }

        let targets = self.discover(None).await;
        let target = resolve_target(&targets, &req.target_id).ok_or_else(|| {
            anyhow!(
                "CDP target `{}` not found. Run `list_cdp_targets` or launch your AI desktop app with `--remote-debugging-port=9222`.",
                req.target_id
            )
        })?;

        let profile = if let Some(ref override_id) = req.profile_override {
            let trimmed = override_id.trim();
            if trimmed.is_empty() {
                AppProfile::by_id(&target.profile_id).unwrap_or_else(AppProfile::generic)
            } else {
                AppProfile::by_id(trimmed).ok_or_else(|| {
                    anyhow!(
                        "unknown profile_override `{trimmed}`; valid profiles: antigravity, claude-desktop, cursor, chatgpt, generic-electron"
                    )
                })?
            }
        } else {
            AppProfile::by_id(&target.profile_id).unwrap_or_else(AppProfile::generic)
        };

        self.prune_terminal_tasks();

        let task_id = format!("task-{}", &Uuid::new_v4().to_string()[..12]);
        let now = Utc::now();
        let task = SubAgentTask {
            task_id: task_id.clone(),
            target_id: target.target_id.clone(),
            profile_id: profile.id.clone(),
            prompt: req.prompt.clone(),
            state: TaskState::Queued,
            response_markdown: None,
            error: None,
            created_at: now,
            updated_at: now,
            elapsed_ms: 0,
        };

        let notify = Arc::new(Notify::new());
        self.tasks.insert(task_id.clone(), task);
        self.notifiers.insert(task_id.clone(), notify.clone());

        let target_lock = self.target_lock(&target.target_id);

        let receipt_target_id = target.target_id.clone();
        let receipt_profile_id = profile.id.clone();

        let tasks_map = self.tasks.clone();
        let notifiers_map = self.notifiers.clone();
        let tid = task_id.clone();
        let prompt = req.prompt;
        let timeout_ms = req.timeout_ms.clamp(5_000, 600_000);

        tokio::spawn(async move {
            let started = Instant::now();
            // Tier-2 Per-Target Lock: serialize prompts aimed at the SAME AI window,
            // while allowing prompts to DIFFERENT windows to execute in true parallel!
            let _guard = tokio::select! {
                _ = cancel.cancelled() => {
                    update_task(&tasks_map, &tid, TaskState::Cancelled, None, Some("cancelled before lock".into()), started);
                    notify.notify_waiters();
                    notifiers_map.remove(&tid);
                    return;
                }
                g = target_lock.lock() => g,
            };

            let outer_limit = Duration::from_millis(timeout_ms.saturating_add(10_000));
            let res = match timeout(
                outer_limit,
                run_cdp_prompt(
                    &target,
                    &profile,
                    &prompt,
                    timeout_ms,
                    cancel.clone(),
                    |state| {
                        update_task(&tasks_map, &tid, state, None, None, started);
                    },
                ),
            )
            .await
            {
                Ok(inner) => inner,
                Err(_) => Err(anyhow!(
                    "CDP task exceeded hard timeout ({}ms)",
                    outer_limit.as_millis()
                )),
            };

            match res {
                Ok(markdown) => {
                    update_task(
                        &tasks_map,
                        &tid,
                        TaskState::Completed,
                        Some(markdown),
                        None,
                        started,
                    );
                }
                Err(err) => {
                    let final_state = if cancel.is_cancelled() {
                        TaskState::Cancelled
                    } else {
                        TaskState::Failed
                    };
                    update_task(
                        &tasks_map,
                        &tid,
                        final_state,
                        None,
                        Some(err.to_string()),
                        started,
                    );
                }
            }
            notify.notify_waiters();
            notifiers_map.remove(&tid);
        });

        Ok(DispatchReceipt {
            task_id,
            target_id: receipt_target_id,
            profile_id: receipt_profile_id,
            state: TaskState::Queued,
        })
    }

    /// Concurrently waits for all specified `task_id`s to reach a terminal state.
    pub async fn wait_tasks(
        &self,
        task_ids: &[String],
        timeout_ms: u64,
        cancel: CancellationToken,
    ) -> Vec<SubAgentTask> {
        let futs = task_ids
            .iter()
            .map(|id| self.wait_single_task(id, timeout_ms, cancel.clone()));
        join_all(futs).await
    }

    async fn wait_single_task(
        &self,
        task_id: &str,
        timeout_ms: u64,
        cancel: CancellationToken,
    ) -> SubAgentTask {
        let wait_loop = async {
            loop {
                // Grab notifier and register waiter BEFORE checking task state to eliminate
                // Tokio Notify::notify_waiters() lost-wakeup races!
                let notify_opt = self.notifiers.get(task_id).map(|n| n.clone());
                let notified_fut = notify_opt.as_ref().map(|n| n.notified());
                tokio::pin!(notified_fut);
                if let Some(mut fut) = notified_fut.as_mut().as_pin_mut() {
                    fut.as_mut().enable();
                }

                if let Some(entry) = self.tasks.get(task_id) {
                    if entry.state.is_terminal() {
                        return entry.clone();
                    }
                } else {
                    return missing_task(task_id);
                }

                let Some(fut) = notified_fut.as_pin_mut() else {
                    return self
                        .tasks
                        .get(task_id)
                        .map(|t| t.clone())
                        .unwrap_or_else(|| missing_task(task_id));
                };

                tokio::select! {
                    _ = cancel.cancelled() => {
                        return self
                            .tasks
                            .get(task_id)
                            .map(|t| t.clone())
                            .unwrap_or_else(|| missing_task(task_id));
                    }
                    _ = fut => {}
                }
            }
        };

        match timeout(Duration::from_millis(timeout_ms), wait_loop).await {
            Ok(task) => task,
            Err(_) => self
                .tasks
                .get(task_id)
                .map(|t| t.clone())
                .unwrap_or_else(|| missing_task(task_id)),
        }
    }

    pub fn list_tasks(&self) -> Vec<SubAgentTask> {
        self.tasks
            .iter()
            .map(|entry| entry.value().clone())
            .collect()
    }

    pub fn active_task_count(&self) -> usize {
        self.tasks
            .iter()
            .filter(|entry| !entry.value().state.is_terminal())
            .count()
    }

    /// Registers a synthetic completed task (used for testing `wait_tasks` orchestration).
    #[cfg(test)]
    pub(crate) fn insert_mock_task(&self, task: SubAgentTask) -> Arc<Notify> {
        let notify = Arc::new(Notify::new());
        self.notifiers.insert(task.task_id.clone(), notify.clone());
        self.tasks.insert(task.task_id.clone(), task);
        notify
    }
}

fn resolve_target(targets: &[CdpTargetInfo], query: &str) -> Option<CdpTargetInfo> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return None;
    }
    targets
        .iter()
        .find(|t| t.target_id.to_lowercase() == q)
        .or_else(|| {
            targets
                .iter()
                .find(|t| t.profile_id.to_lowercase() == q || t.port.to_string() == q)
        })
        .or_else(|| targets.iter().find(|t| t.title.to_lowercase().contains(&q)))
        .cloned()
}

fn update_task(
    tasks: &DashMap<String, SubAgentTask>,
    task_id: &str,
    state: TaskState,
    response: Option<String>,
    error: Option<String>,
    started: Instant,
) {
    if let Some(mut entry) = tasks.get_mut(task_id) {
        entry.state = state;
        if let Some(r) = response {
            entry.response_markdown = Some(r);
        }
        if let Some(e) = error {
            entry.error = Some(e);
        }
        entry.updated_at = Utc::now();
        entry.elapsed_ms = started.elapsed().as_millis() as u64;
    }
}

fn missing_task(task_id: &str) -> SubAgentTask {
    let now = Utc::now();
    SubAgentTask {
        task_id: task_id.to_string(),
        target_id: "unknown".into(),
        profile_id: "unknown".into(),
        prompt: String::new(),
        state: TaskState::Failed,
        response_markdown: None,
        error: Some(format!("task `{task_id}` not found")),
        created_at: now,
        updated_at: now,
        elapsed_ms: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn wait_tasks_collects_multiple_concurrent_tasks() {
        let orch = SubAgentOrchestrator::new();
        let now = Utc::now();

        let n1 = orch.insert_mock_task(SubAgentTask {
            task_id: "task-a".into(),
            target_id: "9222:p1".into(),
            profile_id: "antigravity".into(),
            prompt: "summarize A".into(),
            state: TaskState::Generating,
            response_markdown: None,
            error: None,
            created_at: now,
            updated_at: now,
            elapsed_ms: 0,
        });
        let n2 = orch.insert_mock_task(SubAgentTask {
            task_id: "task-b".into(),
            target_id: "9223:p2".into(),
            profile_id: "claude-desktop".into(),
            prompt: "summarize B".into(),
            state: TaskState::Generating,
            response_markdown: None,
            error: None,
            created_at: now,
            updated_at: now,
            elapsed_ms: 0,
        });

        let orch_clone = orch.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            if let Some(mut t) = orch_clone.tasks.get_mut("task-a") {
                t.state = TaskState::Completed;
                t.response_markdown = Some("Result A".into());
            }
            n1.notify_waiters();

            tokio::time::sleep(Duration::from_millis(30)).await;
            if let Some(mut t) = orch_clone.tasks.get_mut("task-b") {
                t.state = TaskState::Completed;
                t.response_markdown = Some("Result B".into());
            }
            n2.notify_waiters();
        });

        let results = orch
            .wait_tasks(
                &["task-a".into(), "task-b".into()],
                2000,
                CancellationToken::new(),
            )
            .await;

        assert_eq!(results.len(), 2);
        assert_eq!(results[0].state, TaskState::Completed);
        assert_eq!(results[0].response_markdown.as_deref(), Some("Result A"));
        assert_eq!(results[1].state, TaskState::Completed);
        assert_eq!(results[1].response_markdown.as_deref(), Some("Result B"));
    }
}
