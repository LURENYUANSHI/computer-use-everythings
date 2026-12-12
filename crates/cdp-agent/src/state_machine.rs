use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Queued,
    Dispatching,
    Generating,
    Stabilizing,
    Completed,
    Failed,
    Cancelled,
}

impl TaskState {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubAgentTask {
    pub task_id: String,
    pub target_id: String,
    pub profile_id: String,
    pub prompt: String,
    pub state: TaskState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_markdown: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub elapsed_ms: u64,
}

/// Snapshot observed from a target AI desktop page via CDP DOM evaluation.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DomObservation {
    pub response_count: usize,
    pub latest_text: String,
    pub is_generating: bool,
}

/// Deterministic state machine tracking `Generating -> Stabilizing -> Completed`.
#[derive(Debug, Clone)]
pub struct StabilityTracker {
    baseline_count: usize,
    baseline_text: String,
    last_seen_text: String,
    stable_since_ms: Option<u64>,
    stability_window_ms: u64,
    seen_new_output: bool,
}

impl StabilityTracker {
    pub fn new(baseline_count: usize, baseline_text: String, stability_window_ms: u64) -> Self {
        Self {
            baseline_count,
            last_seen_text: baseline_text.clone(),
            baseline_text,
            stable_since_ms: None,
            stability_window_ms,
            seen_new_output: false,
        }
    }

    /// Advances the state machine with a new DOM observation at monotonic timestamp `now_ms`.
    pub fn update(&mut self, obs: &DomObservation, now_ms: u64) -> TaskState {
        let has_new_message = obs.response_count > self.baseline_count
            || (!obs.latest_text.trim().is_empty() && obs.latest_text != self.baseline_text);

        if has_new_message {
            self.seen_new_output = true;
        }

        if obs.is_generating {
            self.last_seen_text = obs.latest_text.clone();
            self.stable_since_ms = None;
            return TaskState::Generating;
        }

        if !self.seen_new_output {
            return TaskState::Generating;
        }

        if obs.latest_text != self.last_seen_text {
            self.last_seen_text = obs.latest_text.clone();
            self.stable_since_ms = Some(now_ms);
            return TaskState::Stabilizing;
        }

        match self.stable_since_ms {
            None => {
                self.stable_since_ms = Some(now_ms);
                TaskState::Stabilizing
            }
            Some(since) if now_ms.saturating_sub(since) >= self.stability_window_ms => {
                TaskState::Completed
            }
            Some(_) => TaskState::Stabilizing,
        }
    }

    pub fn latest_text(&self) -> &str {
        &self.last_seen_text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transitions_cleanly_from_generating_to_stabilizing_to_completed() {
        let mut tracker = StabilityTracker::new(1, "old reply".into(), 1000);

        // Still generating, streaming partial tokens
        let s1 = tracker.update(
            &DomObservation {
                response_count: 2,
                latest_text: "Hello".into(),
                is_generating: true,
            },
            100,
        );
        assert_eq!(s1, TaskState::Generating);

        // Generating stopped, text just changed -> enters Stabilizing
        let s2 = tracker.update(
            &DomObservation {
                response_count: 2,
                latest_text: "Hello world!".into(),
                is_generating: false,
            },
            500,
        );
        assert_eq!(s2, TaskState::Stabilizing);

        // Same text, only 400ms elapsed -> still Stabilizing
        let s3 = tracker.update(
            &DomObservation {
                response_count: 2,
                latest_text: "Hello world!".into(),
                is_generating: false,
            },
            900,
        );
        assert_eq!(s3, TaskState::Stabilizing);

        // New token arrives mid-stabilization -> resets stability clock
        let s4 = tracker.update(
            &DomObservation {
                response_count: 2,
                latest_text: "Hello world! Done.".into(),
                is_generating: false,
            },
            1200,
        );
        assert_eq!(s4, TaskState::Stabilizing);

        // Stable for >= 1000ms -> Completed
        let s5 = tracker.update(
            &DomObservation {
                response_count: 2,
                latest_text: "Hello world! Done.".into(),
                is_generating: false,
            },
            2250,
        );
        assert_eq!(s5, TaskState::Completed);
        assert_eq!(tracker.latest_text(), "Hello world! Done.");
    }
}
