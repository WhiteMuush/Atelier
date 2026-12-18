//! The latest pipeline run of the current branch, from `glab` (GitLab) or `gh` (GitHub).

use std::path::Path;

use anyhow::{Context as _, Result, anyhow};
use gpui::BackgroundExecutor;
use serde::Deserialize;

use crate::pipeline::Provider;
use crate::probes;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveStatus {
    Pending,
    Running,
    Success,
    Failed,
    Canceled,
    Skipped,
    Manual,
}

impl LiveStatus {
    pub fn label(self) -> &'static str {
        match self {
            LiveStatus::Pending => "pending",
            LiveStatus::Running => "running",
            LiveStatus::Success => "passed",
            LiveStatus::Failed => "failed",
            LiveStatus::Canceled => "canceled",
            LiveStatus::Skipped => "skipped",
            LiveStatus::Manual => "manual",
        }
    }

    fn from_gitlab(status: &str) -> Self {
        match status {
            "running" => LiveStatus::Running,
            "success" => LiveStatus::Success,
            "failed" => LiveStatus::Failed,
            "canceled" | "canceling" => LiveStatus::Canceled,
            "skipped" => LiveStatus::Skipped,
            "manual" => LiveStatus::Manual,
            _ => LiveStatus::Pending,
        }
    }

    fn from_github(status: &str, conclusion: &str) -> Self {
        match (status, conclusion) {
            ("completed", "success") => LiveStatus::Success,
            ("completed", "failure" | "timed_out" | "startup_failure") => LiveStatus::Failed,
            ("completed", "cancelled") => LiveStatus::Canceled,
            ("completed", "skipped" | "neutral") => LiveStatus::Skipped,
            ("completed", _) => LiveStatus::Success,
            ("in_progress", _) => LiveStatus::Running,
            ("waiting", _) => LiveStatus::Manual,
            _ => LiveStatus::Pending,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LiveJob {
    /// GitLab job id, or GitHub job database id.
    pub id: String,
    /// The pipeline (GitLab) or workflow run (GitHub) the job belongs to.
    pub run_id: String,
    pub name: String,
    pub status: LiveStatus,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LiveRun {
    pub id: String,
    pub status: LiveStatus,
    pub url: String,
    pub sha: String,
    pub jobs: Vec<LiveJob>,
}

impl LiveRun {
    /// The live state of a job of the configuration. GitHub adds the matrix values to the name.
    pub fn job(&self, name: &str) -> Option<&LiveJob> {
        self.jobs.iter().find(|job| job.name == name).or_else(|| {
            self.jobs
                .iter()
                .find(|job| job.name.starts_with(&format!("{name} (")))
        })
    }
}

#[derive(Deserialize)]
struct GitLabPipeline {
    id: u64,
    status: String,
    #[serde(default)]
    web_url: String,
    #[serde(default)]
    sha: String,
}

#[derive(Deserialize)]
struct GitLabJob {
    #[serde(default)]
    id: u64,
    name: String,
    status: String,
    #[serde(default)]
    web_url: String,
}

pub fn parse_gitlab(pipelines: &str, jobs: &str) -> Result<Option<LiveRun>> {
    let pipelines: Vec<GitLabPipeline> = serde_json::from_str(pipelines)?;
    let Some(pipeline) = pipelines.into_iter().next() else {
        return Ok(None);
    };
    let jobs: Vec<GitLabJob> = serde_json::from_str(jobs)?;
    Ok(Some(LiveRun {
        id: format!("#{}", pipeline.id),
        status: LiveStatus::from_gitlab(&pipeline.status),
        url: pipeline.web_url,
        sha: pipeline.sha.chars().take(8).collect(),
        // Retried jobs appear twice; the API lists the newest first.
        jobs: dedup(
            jobs.into_iter()
                .map(|job| LiveJob {
                    id: job.id.to_string(),
                    run_id: pipeline.id.to_string(),
                    status: LiveStatus::from_gitlab(&job.status),
                    name: job.name,
                    url: job.web_url,
                })
                .collect(),
        ),
    }))
}

fn dedup(jobs: Vec<LiveJob>) -> Vec<LiveJob> {
    let mut seen = std::collections::HashSet::new();
    jobs.into_iter()
        .filter(|job| seen.insert(job.name.clone()))
        .collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GhRun {
    database_id: u64,
    #[serde(default)]
    status: String,
    #[serde(default)]
    conclusion: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    head_sha: String,
    #[serde(default)]
    workflow_name: String,
}

#[derive(Deserialize)]
struct GhJobs {
    jobs: Vec<GhJob>,
}

#[derive(Deserialize)]
struct GhJob {
    #[serde(rename = "databaseId", default)]
    database_id: u64,
    name: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    conclusion: String,
    #[serde(default)]
    url: String,
}

/// The newest run of each workflow, for the same commit as the newest run of all.
fn latest_runs(runs: &str) -> Result<Vec<GhRunSummary>> {
    let runs: Vec<GhRun> = serde_json::from_str(runs)?;
    let Some(sha) = runs.first().map(|run| run.head_sha.clone()) else {
        return Ok(Vec::new());
    };
    let mut seen = std::collections::HashSet::new();
    Ok(runs
        .into_iter()
        .filter(|run| run.head_sha == sha && seen.insert(run.workflow_name.clone()))
        .map(|run| GhRunSummary {
            id: run.database_id,
            status: LiveStatus::from_github(&run.status, &run.conclusion),
            url: run.url,
            sha: run.head_sha,
        })
        .collect())
}

struct GhRunSummary {
    id: u64,
    status: LiveStatus,
    url: String,
    sha: String,
}

pub fn parse_gh_jobs(jobs: &str, run_id: &str) -> Result<Vec<LiveJob>> {
    let jobs: GhJobs = serde_json::from_str(jobs)?;
    Ok(jobs
        .jobs
        .into_iter()
        .map(|job| LiveJob {
            id: job.database_id.to_string(),
            run_id: run_id.to_string(),
            status: LiveStatus::from_github(&job.status, &job.conclusion),
            name: job.name,
            url: job.url,
        })
        .collect())
}

fn overall(statuses: impl IntoIterator<Item = LiveStatus>) -> LiveStatus {
    let statuses: Vec<LiveStatus> = statuses.into_iter().collect();
    for status in [
        LiveStatus::Failed,
        LiveStatus::Running,
        LiveStatus::Pending,
        LiveStatus::Manual,
        LiveStatus::Canceled,
    ] {
        if statuses.contains(&status) {
            return status;
        }
    }
    LiveStatus::Success
}

async fn branch(executor: &BackgroundExecutor, root: &Path) -> Result<String> {
    let branch = probes::run(
        executor,
        root,
        "git",
        &["rev-parse", "--abbrev-ref", "HEAD"],
    )
    .await?;
    Ok(branch.trim().to_string())
}

/// `None` when the branch has no run yet.
pub async fn fetch(
    executor: &BackgroundExecutor,
    root: &Path,
    provider: Provider,
) -> Result<Option<LiveRun>> {
    let branch = branch(executor, root).await?;
    match provider {
        Provider::GitLab => {
            if which::which("glab").is_err() {
                return Err(anyhow!(
                    "Install glab and run `glab auth login` to see live jobs"
                ));
            }
            let branch_query: String = url_encode(&branch);
            let pipelines = probes::run(
                executor,
                root,
                "glab",
                &[
                    "api".to_string(),
                    format!("projects/:fullpath/pipelines?ref={branch_query}&per_page=1"),
                ],
            )
            .await
            .context("glab could not list the pipelines")?;
            let id = serde_json::from_str::<Vec<GitLabPipeline>>(&pipelines)?
                .first()
                .map(|pipeline| pipeline.id);
            let Some(id) = id else {
                return Ok(None);
            };
            let jobs = probes::run(
                executor,
                root,
                "glab",
                &[
                    "api".to_string(),
                    format!(
                        "projects/:fullpath/pipelines/{id}/jobs?per_page=100&include_retried=false"
                    ),
                ],
            )
            .await
            .context("glab could not list the jobs")?;
            parse_gitlab(&pipelines, &jobs)
        }
        Provider::GitHub => {
            if which::which("gh").is_err() {
                return Err(anyhow!(
                    "Install gh and run `gh auth login` to see live jobs"
                ));
            }
            let runs = probes::run(
                executor,
                root,
                "gh",
                &[
                    "run",
                    "list",
                    "--branch",
                    branch.as_str(),
                    "--limit",
                    "20",
                    "--json",
                    "databaseId,status,conclusion,url,headSha,workflowName",
                ],
            )
            .await
            .context("gh could not list the runs")?;
            let runs = latest_runs(&runs)?;
            let Some(first) = runs.first() else {
                return Ok(None);
            };
            let (url, sha) = (first.url.clone(), first.sha.chars().take(8).collect());
            let id = format!("#{}", first.id);
            let mut jobs = Vec::new();
            for run in &runs {
                let output = probes::run(
                    executor,
                    root,
                    "gh",
                    &[
                        "run".to_string(),
                        "view".to_string(),
                        run.id.to_string(),
                        "--json".to_string(),
                        "jobs".to_string(),
                    ],
                )
                .await
                .context("gh could not read the jobs")?;
                jobs.extend(parse_gh_jobs(&output, &run.id.to_string())?);
            }
            Ok(Some(LiveRun {
                id,
                status: overall(runs.iter().map(|run| run.status)),
                url,
                sha,
                jobs,
            }))
        }
    }
}

fn url_encode(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_gitlab_pipeline_and_its_jobs() {
        let pipelines = r#"[{"id":4521,"status":"running","web_url":"https://gitlab.example/p/-/pipelines/4521","sha":"a1b2c3d4e5f6"}]"#;
        let jobs = r#"[
            {"name":"deploy-prod","status":"manual","web_url":"u3"},
            {"name":"unit-tests","status":"running","web_url":"u2"},
            {"name":"lint","status":"success","web_url":"u1"},
            {"name":"lint","status":"failed","web_url":"u0"}
        ]"#;
        let run = parse_gitlab(pipelines, jobs)
            .expect("parsed")
            .expect("a run");
        assert_eq!(run.id, "#4521");
        assert_eq!(run.status, LiveStatus::Running);
        assert_eq!(run.sha, "a1b2c3d4");
        assert_eq!(run.jobs.len(), 3);
        assert_eq!(
            run.job("lint").map(|job| job.status),
            Some(LiveStatus::Success)
        );
        assert_eq!(
            run.job("deploy-prod").map(|job| job.status),
            Some(LiveStatus::Manual)
        );
        assert_eq!(parse_gitlab("[]", "[]").expect("parsed"), None);
    }

    #[test]
    fn reads_github_runs_and_matrix_jobs() {
        let runs = r#"[
            {"databaseId":2,"status":"in_progress","conclusion":"","url":"u2","headSha":"bbb","workflowName":"CI"},
            {"databaseId":1,"status":"completed","conclusion":"failure","url":"u1","headSha":"aaa","workflowName":"CI"}
        ]"#;
        let latest = latest_runs(runs).expect("parsed");
        assert_eq!(latest.len(), 1);
        assert_eq!(latest[0].id, 2);
        let jobs = parse_gh_jobs(r#"{"jobs":[{"databaseId":31,"name":"test (node 22)","status":"completed","conclusion":"success","url":"j"}]}"#, "2")
            .expect("parsed");
        let run = LiveRun {
            id: "#2".into(),
            status: LiveStatus::Running,
            url: String::new(),
            sha: String::new(),
            jobs,
        };
        assert_eq!(
            run.job("test").map(|job| job.status),
            Some(LiveStatus::Success)
        );
        assert_eq!(
            overall([LiveStatus::Success, LiveStatus::Running]),
            LiveStatus::Running
        );
        assert_eq!(url_encode("feat/live jobs"), "feat%2Flive%20jobs");
    }
}
