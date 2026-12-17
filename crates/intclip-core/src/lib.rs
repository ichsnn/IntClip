use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

pub const JOB_SCHEMA_VERSION: u32 = 1;
pub const CONFIG_SCHEMA_VERSION: u32 = 1;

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
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            concurrency: 8,
            output_dir: None,
            route: NetworkRoute::Direct,
        }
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
}
