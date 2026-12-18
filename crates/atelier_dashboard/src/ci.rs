//! CI job logs, reruns, the agent prompt for a failing job, and local lint. Pure where it can be.

use std::path::Path;

use anyhow::{Context as _, Result, anyhow};
use gpui::BackgroundExecutor;
use serde::Deserialize;

use crate::live::{LiveJob, LiveRun};
use crate::pipeline::Provider;
use crate::probes;

/// Lines kept in the agent prompt: enough to show the failure, small enough for the context.
pub const PROMPT_LOG_LINES: usize = 300;

/// Removes ANSI colors and GitLab's collapsible section markers from a job log.
pub fn clean_log(raw: &str) -> String {
    raw.split('\n')
        .map(|line| strip_ansi(&strip_section_marker(line)))
        .collect::<Vec<_>>()
        .join("\n")
}

// `section_start:<time>:<name>\r<header>`: the marker ends at the carriage return.
fn strip_section_marker(line: &str) -> String {
    let marker = ["section_start:", "section_end:"]
        .iter()
        .filter_map(|marker| line.find(marker))
        .min();
    let Some(start) = marker else {
        return line.to_string();
    };
    let rest = &line[start..];
    let after = rest.find('\r').map_or("", |end| &rest[end + 1..]);
    format!("{}{after}", &line[..start])
}

fn strip_ansi(line: &str) -> String {
    let mut text = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(character) = chars.next() {
        if character == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                // A CSI sequence ends with a letter.
                for next in chars.by_ref() {
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        if character != '\r' {
            text.push(character);
        }
    }
    text
}

const ERROR_MARKERS: [&str; 11] = [
    "error:",
    "fail ",
    "error[",
    "error ",
    "failed",
    "fatal:",
    "panicked at",
    "exception",
    "npm err!",
    "traceback (most recent call last)",
    "exit code 1",
];

/// The first line that reports an error, zero-based. Lines about zero errors do not count.
pub fn first_error_line(log: &str) -> Option<usize> {
    log.lines().position(|line| {
        let line = line.to_lowercase();
        ERROR_MARKERS.iter().any(|marker| line.contains(marker))
            && !line.contains("0 errors")
            && !line.contains("0 failed")
            && !line.contains("allow_failure")
    })
}

/// The last `lines` lines, and whether some were dropped.
pub fn tail_lines(log: &str, lines: usize) -> (String, bool) {
    let all: Vec<&str> = log.lines().collect();
    let start = all.len().saturating_sub(lines);
    (all[start..].join("\n"), start > 0)
}

pub struct JobFailure<'a> {
    pub provider: Provider,
    pub run: &'a LiveRun,
    pub job: &'a LiveJob,
    pub log: &'a str,
}

pub fn failure_prompt(failure: &JobFailure) -> String {
    let (log, truncated) = tail_lines(failure.log, PROMPT_LOG_LINES);
    let skill = match failure.provider {
        Provider::GitLab => "gitlab-ci-guide",
        Provider::GitHub => "github-actions-expert",
    };
    format!(
        "The {provider} job `{job}` failed in pipeline {run} (commit {sha}).\n\n\
         - Pipeline: {run_url}\n\
         - Job: {job_url}\n\n\
         Find why this job fails and propose a fix. If the fix is in the CI configuration, read \
         the Atelier skill `{skill}` first. If it is in the code, show the change. Do not rerun \
         the pipeline yourself.\n\n\
         ## Job log{note}\n\n```\n{log}\n```\n",
        provider = failure.provider.label(),
        job = failure.job.name,
        run = failure.run.id,
        sha = failure.run.sha,
        run_url = failure.run.url,
        job_url = failure.job.url,
        note = if truncated {
            format!(" (last {PROMPT_LOG_LINES} lines)")
        } else {
            String::new()
        },
    )
}

/// The command that prints a job's log.
pub fn log_command(provider: Provider, job: &LiveJob) -> (&'static str, Vec<String>) {
    match provider {
        Provider::GitLab => (
            "glab",
            vec![
                "api".into(),
                format!("projects/:fullpath/jobs/{}/trace", job.id),
            ],
        ),
        // Without a job id (a run row of the CI tab), the failed steps of the whole run.
        Provider::GitHub if job.id.is_empty() => (
            "gh",
            vec![
                "run".into(),
                "view".into(),
                job.run_id.clone(),
                "--log-failed".into(),
            ],
        ),
        Provider::GitHub => (
            "gh",
            vec![
                "run".into(),
                "view".into(),
                "--job".into(),
                job.id.clone(),
                "--log-failed".into(),
            ],
        ),
    }
}

/// Reruns one failed job, or every failed job of the run when `job` is `None`.
pub fn rerun_command(
    provider: Provider,
    run: &LiveRun,
    job: Option<&LiveJob>,
) -> (&'static str, Vec<String>) {
    let run_id = run.id.trim_start_matches('#');
    match (provider, job) {
        (Provider::GitLab, Some(job)) => (
            "glab",
            vec![
                "api".into(),
                "--method".into(),
                "POST".into(),
                format!("projects/:fullpath/jobs/{}/retry", job.id),
            ],
        ),
        (Provider::GitLab, None) => (
            "glab",
            vec![
                "api".into(),
                "--method".into(),
                "POST".into(),
                format!("projects/:fullpath/pipelines/{run_id}/retry"),
            ],
        ),
        (Provider::GitHub, Some(job)) => (
            "gh",
            vec!["run".into(), "rerun".into(), "--job".into(), job.id.clone()],
        ),
        (Provider::GitHub, None) => (
            "gh",
            vec![
                "run".into(),
                "rerun".into(),
                job_run_id(run, run_id),
                "--failed".into(),
            ],
        ),
    }
}

// A GitHub run in Atelier groups the workflows of one commit; rerun the one that failed.
fn job_run_id(run: &LiveRun, fallback: &str) -> String {
    run.jobs
        .iter()
        .find(|job| job.status == crate::live::LiveStatus::Failed)
        .map(|job| job.run_id.clone())
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

pub async fn fetch_log(
    executor: &BackgroundExecutor,
    root: &Path,
    provider: Provider,
    job: &LiveJob,
) -> Result<String> {
    let (program, args) = log_command(provider, job);
    let raw = probes::run_with_timeout(
        executor,
        root,
        program,
        &args,
        std::time::Duration::from_secs(60),
    )
    .await
    .with_context(|| format!("{program} could not read the log of {}", job.name))?;
    Ok(clean_log(&raw))
}

#[derive(Clone, Debug, PartialEq)]
pub struct LintFinding {
    pub file: String,
    pub line: Option<u32>,
    pub message: String,
}

#[derive(Deserialize)]
struct GitLabLint {
    valid: bool,
    #[serde(default)]
    errors: Vec<String>,
    #[serde(default)]
    warnings: Vec<String>,
}

/// Reads the GitLab CI lint API answer. Errors name the job (`jobs:test config …`), which
/// gives the line in the configuration.
pub fn parse_gitlab_lint(output: &str, file: &str, source: &str) -> Result<Vec<LintFinding>> {
    let lint: GitLabLint = serde_json::from_str(output)?;
    if lint.valid && lint.warnings.is_empty() {
        return Ok(Vec::new());
    }
    Ok(lint
        .errors
        .into_iter()
        .chain(
            lint.warnings
                .into_iter()
                .map(|warning| format!("warning: {warning}")),
        )
        .map(|message| {
            let line = job_in_message(&message).and_then(|job| {
                source
                    .lines()
                    .position(|line| line.starts_with(&format!("{job}:")))
                    .map(|index| index as u32 + 1)
            });
            LintFinding {
                file: file.to_string(),
                line,
                message,
            }
        })
        .collect())
}

fn job_in_message(message: &str) -> Option<&str> {
    let rest = message.split("jobs:").nth(1)?;
    let end = rest.find([' ', ':']).unwrap_or(rest.len());
    Some(&rest[..end]).filter(|job| !job.is_empty())
}

#[derive(Deserialize)]
struct ActionlintFinding {
    message: String,
    filepath: String,
    line: u32,
}

/// Reads `actionlint -format '{{json .}}'`.
pub fn parse_actionlint(output: &str) -> Result<Vec<LintFinding>> {
    if output.trim().is_empty() {
        return Ok(Vec::new());
    }
    let findings: Vec<ActionlintFinding> = serde_json::from_str(output)?;
    Ok(findings
        .into_iter()
        .map(|finding| LintFinding {
            file: finding.filepath,
            line: Some(finding.line),
            message: finding.message,
        })
        .collect())
}

/// Lints the configuration without pushing: the GitLab lint API, or actionlint when installed.
/// `None` when no linter applies.
pub async fn lint(
    executor: &BackgroundExecutor,
    root: &Path,
    provider: Provider,
) -> Option<Result<Vec<LintFinding>>> {
    match provider {
        Provider::GitLab => {
            which::which("glab").ok()?;
            let file = ".gitlab-ci.yml";
            Some(
                async {
                    let source = std::fs::read_to_string(root.join(file))?;
                    let output = probes::run(
                        executor,
                        root,
                        "glab",
                        &[
                            "api".to_string(),
                            "--method".into(),
                            "POST".into(),
                            "projects/:fullpath/ci/lint".into(),
                            "--raw-field".into(),
                            format!("content={source}"),
                        ],
                    )
                    .await
                    .context("glab could not lint the configuration")?;
                    parse_gitlab_lint(&output, file, &source)
                }
                .await,
            )
        }
        Provider::GitHub => {
            which::which("actionlint").ok()?;
            // actionlint exits with 1 when it finds problems: read its output either way.
            let output = smol::process::Command::new("actionlint")
                .args(["-format", "{{json .}}"])
                .current_dir(root)
                .output()
                .await;
            Some(
                output
                    .map_err(|error| anyhow!("actionlint could not run: {error}"))
                    .and_then(|output| parse_actionlint(&String::from_utf8_lossy(&output.stdout))),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::LiveStatus;

    const GITLAB_TRACE: &str = "\u{1b}[0KRunning with gitlab-runner 17.5.0\n\
section_start:1734530000:step_script\r\u{1b}[0K\u{1b}[0K\u{1b}[36;1mExecuting \"step_script\" stage\u{1b}[0;m\n\
$ npm test\n\
  ✓ cart total (3 ms)\n\
  ✕ applies discount (5 ms)\n\
FAIL src/cart.test.ts\n\
Error: expect(received).toBe(expected)\n\
section_end:1734530042:step_script\r\u{1b}[0K\n\
\u{1b}[31;1mERROR: Job failed: exit code 1\u{1b}[0;m\n";

    fn job(status: LiveStatus) -> LiveJob {
        LiveJob {
            id: "8812".into(),
            run_id: "4521".into(),
            name: "unit-tests".into(),
            status,
            url: "https://gitlab.example/p/-/jobs/8812".into(),
        }
    }

    fn run() -> LiveRun {
        LiveRun {
            id: "#4521".into(),
            status: LiveStatus::Failed,
            url: "https://gitlab.example/p/-/pipelines/4521".into(),
            sha: "a1b2c3d4".into(),
            jobs: vec![job(LiveStatus::Failed)],
        }
    }

    #[test]
    fn cleans_a_gitlab_trace_and_finds_the_first_error() {
        let log = clean_log(GITLAB_TRACE);
        assert!(!log.contains('\u{1b}'));
        assert!(!log.contains("section_start"));
        assert!(log.contains("Executing \"step_script\" stage"));
        let first = first_error_line(&log).expect("an error line");
        assert_eq!(log.lines().nth(first), Some("FAIL src/cart.test.ts"));
        assert_eq!(first_error_line("Done: 0 errors, 0 failed\nok"), None);
    }

    #[test]
    fn prompt_carries_the_context_and_the_tail_of_the_log() {
        let long_log = (1..=500)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let failed = job(LiveStatus::Failed);
        let current = run();
        let prompt = failure_prompt(&JobFailure {
            provider: Provider::GitLab,
            run: &current,
            job: &failed,
            log: &long_log,
        });
        assert!(
            prompt.contains(
                "The GitLab CI job `unit-tests` failed in pipeline #4521 (commit a1b2c3d4)"
            )
        );
        assert!(prompt.contains("https://gitlab.example/p/-/jobs/8812"));
        assert!(prompt.contains("gitlab-ci-guide"));
        assert!(prompt.contains("(last 300 lines)"));
        assert!(prompt.contains("line 500"));
        assert!(!prompt.contains("line 200\n"));
        let (short, truncated) = tail_lines("a\nb", 300);
        assert_eq!((short.as_str(), truncated), ("a\nb", false));
    }

    #[test]
    fn builds_log_and_rerun_commands() {
        let failed = job(LiveStatus::Failed);
        assert_eq!(
            log_command(Provider::GitLab, &failed).1,
            ["api", "projects/:fullpath/jobs/8812/trace"]
        );
        assert_eq!(
            log_command(Provider::GitHub, &failed).1,
            ["run", "view", "--job", "8812", "--log-failed"]
        );
        assert_eq!(
            rerun_command(Provider::GitLab, &run(), None).1,
            [
                "api",
                "--method",
                "POST",
                "projects/:fullpath/pipelines/4521/retry"
            ]
        );
        assert_eq!(
            rerun_command(Provider::GitHub, &run(), None).1,
            ["run", "rerun", "4521", "--failed"]
        );
        assert_eq!(
            rerun_command(Provider::GitHub, &run(), Some(&failed)).1,
            ["run", "rerun", "--job", "8812"]
        );
    }

    #[test]
    fn reads_lint_results() {
        let source = "stages: [test]\nunit-tests:\n  stage: test\n  scriptx: npm test\n";
        let output = r#"{"valid":false,"errors":["jobs:unit-tests config contains unknown keys: scriptx"],"warnings":[],"merged_yaml":"","includes":[]}"#;
        let findings = parse_gitlab_lint(output, ".gitlab-ci.yml", source).expect("parsed");
        assert_eq!(
            findings,
            [LintFinding {
                file: ".gitlab-ci.yml".into(),
                line: Some(2),
                message: "jobs:unit-tests config contains unknown keys: scriptx".into(),
            }]
        );
        assert!(
            parse_gitlab_lint(r#"{"valid":true,"errors":[],"warnings":[]}"#, "f", "")
                .expect("parsed")
                .is_empty()
        );

        let actionlint = r#"[{"message":"property \"node\" is not defined in object type {}","filepath":".github/workflows/ci.yml","line":14,"column":23,"kind":"expression","snippet":"","end_column":32}]"#;
        let findings = parse_actionlint(actionlint).expect("parsed");
        assert_eq!(findings[0].line, Some(14));
        assert_eq!(findings[0].file, ".github/workflows/ci.yml");
        assert!(parse_actionlint("").expect("empty is fine").is_empty());
    }
}
