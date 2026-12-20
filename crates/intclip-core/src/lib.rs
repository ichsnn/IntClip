use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::time::{SystemTime, UNIX_EPOCH};

pub const JOB_SCHEMA_VERSION: u32 = 1;
pub const CONFIG_SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_MAX_CONCURRENT_JOBS: usize = 2;
pub const MIN_MAX_CONCURRENT_JOBS: usize = 1;
pub const MAX_MAX_CONCURRENT_JOBS: usize = 6;
pub const DEFAULT_SPEED_LIMIT_KBPS: u64 = 0;
pub const MAX_SPEED_LIMIT_KBPS: u64 = 1_000_000;

fn default_max_concurrent_jobs() -> usize {
    DEFAULT_MAX_CONCURRENT_JOBS
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    DownloadingPlaylist,
    DownloadingSegments,
    Merging,
    Remuxing,
    Completed,
    Error,
    Cancelled,
}

impl JobStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Error | Self::Cancelled)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::DownloadingPlaylist => "downloading_playlist",
            Self::DownloadingSegments => "downloading_segments",
            Self::Merging => "merging",
            Self::Remuxing => "remuxing",
            Self::Completed => "completed",
            Self::Error => "error",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NetworkRoute {
    Direct,
    Proxy,
}

#[derive(Clone, PartialEq, Eq)]
pub struct RoutingConfig {
    pub route: NetworkRoute,
    /// In-memory only. Do not serialize this value or include it in job metadata.
    pub proxy_url: Option<String>,
}

impl RoutingConfig {
    pub fn validate(&self) -> Result<(), CoreError> {
        if self.route == NetworkRoute::Proxy && self.proxy_url.as_deref().is_none_or(str::is_empty)
        {
            return Err(CoreError::ProxyUnavailable);
        }
        Ok(())
    }
}

impl std::fmt::Debug for RoutingConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RoutingConfig")
            .field("route", &self.route)
            .field("proxy_url", &self.proxy_url.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    pub schema_version: u32,
    pub concurrency: usize,
    pub output_dir: Option<String>,
    pub route: NetworkRoute,
    #[serde(default = "default_max_concurrent_jobs")]
    pub max_concurrent_jobs: usize,
    #[serde(default)]
    pub speed_limit_kbps: u64,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            concurrency: 8,
            output_dir: None,
            route: NetworkRoute::Direct,
            max_concurrent_jobs: DEFAULT_MAX_CONCURRENT_JOBS,
            speed_limit_kbps: DEFAULT_SPEED_LIMIT_KBPS,
        }
    }
}

/// Deterministic FIFO scheduler enforcing max concurrent active runs
/// while preventing overlapping runs for the same job ID.
#[derive(Debug, Clone)]
pub struct FifoQueue {
    max_concurrent: usize,
    active_runs: HashMap<u64, String>,
    pending: VecDeque<(String, u64)>,
}

impl FifoQueue {
    pub fn new(max_concurrent: usize) -> Self {
        Self {
            max_concurrent: max_concurrent.clamp(MIN_MAX_CONCURRENT_JOBS, MAX_MAX_CONCURRENT_JOBS),
            active_runs: HashMap::new(),
            pending: VecDeque::new(),
        }
    }

    pub fn max_concurrent(&self) -> usize {
        self.max_concurrent
    }

    pub fn set_max_concurrent(&mut self, max_concurrent: usize) {
        self.max_concurrent = max_concurrent.clamp(MIN_MAX_CONCURRENT_JOBS, MAX_MAX_CONCURRENT_JOBS);
    }

    pub fn enqueue(&mut self, job_id: impl Into<String>, run_id: u64) {
        self.pending.push_back((job_id.into(), run_id));
    }

    pub fn next_dispatchable(&mut self) -> Option<(String, u64)> {
        if self.active_runs.len() >= self.max_concurrent {
            return None;
        }
        let pos = self
            .pending
            .iter()
            .position(|(job_id, _)| !self.is_active_job(job_id))?;
        let (job_id, run_id) = self.pending.remove(pos)?;
        self.active_runs.insert(run_id, job_id.clone());
        Some((job_id, run_id))
    }

    pub fn finish(&mut self, run_id: u64) -> Option<String> {
        self.active_runs.remove(&run_id)
    }

    pub fn cancel_queued(&mut self, job_id: &str) -> Vec<u64> {
        let mut removed = Vec::new();
        self.pending.retain(|(id, run_id)| {
            if id == job_id {
                removed.push(*run_id);
                false
            } else {
                true
            }
        });
        removed
    }

    pub fn active_count(&self) -> usize {
        self.active_runs.len()
    }

    pub fn queued_count(&self) -> usize {
        self.pending.len()
    }

    pub fn is_active_job(&self, job_id: &str) -> bool {
        self.active_runs.values().any(|active_id| active_id == job_id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationContext {
    pub routing: RoutingConfig,
    pub concurrency: usize,
}

/// A source-specific implementation behind the shared engine job contract.
pub trait SourceAdapter {
    type Inspection;
    type Preview;
    type DownloadPlan;
    type Error;

    fn source_type(&self) -> &'static str;
    fn inspect(
        &self,
        source: &str,
        context: &OperationContext,
    ) -> Result<Self::Inspection, Self::Error>;
    fn preview(
        &self,
        source: &str,
        context: &OperationContext,
    ) -> Result<Self::Preview, Self::Error>;
    fn download(
        &self,
        source: &str,
        selected_option: Option<&str>,
        context: &OperationContext,
    ) -> Result<Self::DownloadPlan, Self::Error>;
}

impl OperationContext {
    pub fn validate(&self) -> Result<(), CoreError> {
        self.routing.validate()?;
        if !(1..=32).contains(&self.concurrency) {
            return Err(CoreError::InvalidConcurrency(self.concurrency));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputReference {
    pub path: String,
    pub size_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub schema_version: u32,
    pub id: String,
    pub source_type: String,
    pub status: JobStatus,
    pub phase: String,
    pub progress: u8,
    pub file_name: String,
    #[serde(rename = "createdAt")]
    pub created_at_ms: u64,
    #[serde(rename = "updatedAt")]
    pub updated_at_ms: u64,
    #[serde(rename = "startedAt")]
    pub started_at_ms: Option<u64>,
    #[serde(rename = "finishedAt")]
    pub finished_at_ms: Option<u64>,
    pub speed_bytes_per_sec: Option<u64>,
    pub elapsed_ms: Option<u64>,
    pub downloaded_bytes: u64,
    pub error: Option<String>,
    pub output: Option<OutputReference>,
    pub completed_segments: Option<u64>,
    pub total_segments: Option<u64>,
}

impl Job {
    pub fn new(
        id: impl Into<String>,
        source_type: impl Into<String>,
        file_name: impl Into<String>,
    ) -> Self {
        let now = now_ms();
        Self {
            schema_version: JOB_SCHEMA_VERSION,
            id: id.into(),
            source_type: source_type.into(),
            status: JobStatus::Queued,
            phase: "queued".into(),
            progress: 0,
            file_name: file_name.into(),
            created_at_ms: now,
            updated_at_ms: now,
            started_at_ms: None,
            finished_at_ms: None,
            speed_bytes_per_sec: None,
            elapsed_ms: None,
            downloaded_bytes: 0,
            error: None,
            output: None,
            completed_segments: None,
            total_segments: None,
        }
    }

    pub fn transition(&mut self, next: JobStatus) -> Result<(), CoreError> {
        let allowed = matches!(
            (self.status, next),
            (
                JobStatus::Queued,
                JobStatus::DownloadingPlaylist | JobStatus::Cancelled | JobStatus::Error
            ) | (
                JobStatus::DownloadingPlaylist,
                JobStatus::DownloadingSegments | JobStatus::Cancelled | JobStatus::Error
            ) | (
                JobStatus::DownloadingSegments,
                JobStatus::Merging | JobStatus::Cancelled | JobStatus::Error
            ) | (
                JobStatus::Merging,
                JobStatus::Remuxing | JobStatus::Cancelled | JobStatus::Error
            ) | (
                JobStatus::Remuxing,
                JobStatus::Completed | JobStatus::Cancelled | JobStatus::Error
            )
        );
        if !allowed {
            return Err(CoreError::InvalidTransition {
                from: self.status,
                to: next,
            });
        }
        self.status = next;
        self.phase = next.as_str().to_owned();
        let now = now_ms();
        self.updated_at_ms = now;
        if self.started_at_ms.is_none() && next != JobStatus::Cancelled {
            self.started_at_ms = Some(now);
        }
        if next.is_terminal() {
            self.finished_at_ms = Some(now);
        }
        if next == JobStatus::Completed {
            self.progress = 100;
        }
        Ok(())
    }

    pub fn requeue(&mut self) -> Result<(), CoreError> {
        if !matches!(self.status, JobStatus::Error | JobStatus::Cancelled) {
            return Err(CoreError::InvalidTransition {
                from: self.status,
                to: JobStatus::Queued,
            });
        }
        self.status = JobStatus::Queued;
        self.phase = JobStatus::Queued.as_str().to_owned();
        self.progress = 0;
        self.started_at_ms = None;
        self.finished_at_ms = None;
        self.speed_bytes_per_sec = None;
        self.elapsed_ms = None;
        self.downloaded_bytes = 0;
        self.error = None;
        self.output = None;
        self.completed_segments = None;
        self.total_segments = None;
        self.updated_at_ms = now_ms();
        Ok(())
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreError {
    ProxyUnavailable,
    InvalidConcurrency(usize),
    InvalidTransition { from: JobStatus, to: JobStatus },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_transitions_follow_common_lifecycle() {
        let mut job = Job::new("job-1", "hls", "clip.mp4");
        job.transition(JobStatus::DownloadingPlaylist).unwrap();
        job.transition(JobStatus::DownloadingSegments).unwrap();
        job.transition(JobStatus::Merging).unwrap();
        job.transition(JobStatus::Remuxing).unwrap();
        job.transition(JobStatus::Completed).unwrap();
        assert_eq!(job.progress, 100);
        assert!(job.finished_at_ms.is_some());
    }

    #[test]
    fn lifecycle_rejects_invalid_transition() {
        let mut job = Job::new("job-1", "hls", "clip.mp4");
        assert!(matches!(
            job.transition(JobStatus::Completed),
            Err(CoreError::InvalidTransition { .. })
        ));
    }

    #[test]
    fn proxy_selection_fails_closed_without_configuration() {
        let config = RoutingConfig {
            route: NetworkRoute::Proxy,
            proxy_url: None,
        };
        assert_eq!(config.validate(), Err(CoreError::ProxyUnavailable));
    }

    #[test]
    fn job_serializes_with_the_documented_camel_case_contract() {
        let job = Job::new("job-1", "hls", "clip.mp4");
        let value = serde_json::to_value(job).unwrap();
        assert_eq!(value["schemaVersion"], JOB_SCHEMA_VERSION);
        assert_eq!(value["sourceType"], "hls");
        assert_eq!(value["status"], "queued");
        assert_eq!(value["fileName"], "clip.mp4");
        assert!(value.get("createdAt").is_some());
        assert!(value.get("updatedAt").is_some());
        assert_eq!(value["startedAt"], serde_json::Value::Null);
        assert_eq!(value["finishedAt"], serde_json::Value::Null);
        assert!(value.get("createdAtMs").is_none());
        assert!(value.get("created_at_ms").is_none());
        assert_eq!(value["output"], serde_json::Value::Null);
    }

    #[test]
    fn fifo_queue_enforces_order_and_releases_slots_on_finish() {
        let mut q = FifoQueue::new(2);
        q.enqueue("j1", 1);
        q.enqueue("j2", 2);
        q.enqueue("j3", 3);

        assert_eq!(q.next_dispatchable(), Some(("j1".into(), 1)));
        assert_eq!(q.next_dispatchable(), Some(("j2".into(), 2)));
        assert_eq!(q.next_dispatchable(), None);
        assert_eq!(q.active_count(), 2);
        assert_eq!(q.queued_count(), 1);

        assert_eq!(q.finish(1), Some("j1".into()));
        assert_eq!(q.next_dispatchable(), Some(("j3".into(), 3)));
        assert_eq!(q.active_count(), 2);
        assert_eq!(q.queued_count(), 0);
    }

    #[test]
    fn fifo_queue_cancel_queued_removes_job_without_blocking_others() {
        let mut q = FifoQueue::new(1);
        q.enqueue("j1", 1);
        q.enqueue("j2", 2);
        q.enqueue("j3", 3);

        assert_eq!(q.next_dispatchable(), Some(("j1".into(), 1)));
        assert_eq!(q.cancel_queued("j2"), vec![2]);
        assert_eq!(q.queued_count(), 1);

        assert_eq!(q.finish(1), Some("j1".into()));
        assert_eq!(q.next_dispatchable(), Some(("j3".into(), 3)));
        assert_eq!(q.queued_count(), 0);
    }

    #[test]
    fn fifo_queue_prevents_overlapping_runs_for_same_job_id() {
        let mut q = FifoQueue::new(2);
        q.enqueue("j1", 1);
        assert_eq!(q.next_dispatchable(), Some(("j1".into(), 1)));

        // Rapid retry of j1 while run 1 is still unwinding must wait, while j2 may run.
        q.enqueue("j1", 2);
        q.enqueue("j2", 3);
        assert_eq!(q.next_dispatchable(), Some(("j2".into(), 3)));
        assert_eq!(q.next_dispatchable(), None);

        assert_eq!(q.finish(1), Some("j1".into()));
        assert_eq!(q.next_dispatchable(), Some(("j1".into(), 2)));
    }

    #[test]
    fn fifo_queue_dynamic_limit_increase_allows_immediate_dispatch() {
        let mut q = FifoQueue::new(1);
        q.enqueue("j1", 1);
        q.enqueue("j2", 2);
        q.enqueue("j3", 3);

        assert_eq!(q.next_dispatchable(), Some(("j1".into(), 1)));
        assert_eq!(q.next_dispatchable(), None);

        q.set_max_concurrent(3);
        assert_eq!(q.max_concurrent(), 3);
        assert_eq!(q.next_dispatchable(), Some(("j2".into(), 2)));
        assert_eq!(q.next_dispatchable(), Some(("j3".into(), 3)));
        assert_eq!(q.next_dispatchable(), None);

        // Bounds clamped to 1..=6.
        q.set_max_concurrent(0);
        assert_eq!(q.max_concurrent(), MIN_MAX_CONCURRENT_JOBS);
        q.set_max_concurrent(99);
        assert_eq!(q.max_concurrent(), MAX_MAX_CONCURRENT_JOBS);
    }

    #[test]
    fn job_requeue_resets_failed_and_cancelled_jobs_only() {
        let mut failed = Job::new("j-fail", "hls", "clip.mp4");
        failed.transition(JobStatus::DownloadingPlaylist).unwrap();
        failed.error = Some("network failed".into());
        failed.downloaded_bytes = 4096;
        failed.transition(JobStatus::Error).unwrap();
        failed.requeue().unwrap();
        assert_eq!(failed.status, JobStatus::Queued);
        assert_eq!(failed.phase, "queued");
        assert_eq!(failed.progress, 0);
        assert_eq!(failed.downloaded_bytes, 0);
        assert!(failed.started_at_ms.is_none());
        assert!(failed.finished_at_ms.is_none());
        assert!(failed.error.is_none());

        let mut cancelled = Job::new("j-cancel", "hls", "clip.mp4");
        cancelled.transition(JobStatus::Cancelled).unwrap();
        cancelled.requeue().unwrap();
        assert_eq!(cancelled.status, JobStatus::Queued);

        let mut queued = Job::new("j-queued", "hls", "clip.mp4");
        assert!(matches!(
            queued.requeue(),
            Err(CoreError::InvalidTransition {
                from: JobStatus::Queued,
                to: JobStatus::Queued
            })
        ));

        let mut completed = Job::new("j-done", "hls", "clip.mp4");
        completed.transition(JobStatus::DownloadingPlaylist).unwrap();
        completed.transition(JobStatus::DownloadingSegments).unwrap();
        completed.transition(JobStatus::Merging).unwrap();
        completed.transition(JobStatus::Remuxing).unwrap();
        completed.transition(JobStatus::Completed).unwrap();
        assert!(matches!(
            completed.requeue(),
            Err(CoreError::InvalidTransition {
                from: JobStatus::Completed,
                to: JobStatus::Queued
            })
        ));
    }
}
