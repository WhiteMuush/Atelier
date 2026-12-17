//! On-demand security scan with trivy: vulnerable dependencies, exposed secrets and IaC
//! misconfigurations. Never runs on its own: trivy downloads its vulnerability database.

use std::{path::Path, time::Duration};

use anyhow::{Context as _, Result};
use gpui::{BackgroundExecutor, SharedString};
use serde::Deserialize;

pub const SCAN_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Unknown,
    Low,
    Medium,
    High,
    Critical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Vulnerability,
    Secret,
    Misconfiguration,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub severity: Severity,
    pub kind: Kind,
    pub id: SharedString,
    pub title: SharedString,
    /// Path relative to the scanned folder.
    pub target: SharedString,
    pub line: Option<u32>,
}

/// Findings sorted from the most to the least severe.
pub fn parse_trivy(output: &str) -> Result<Vec<Finding>> {
    let report: Report = serde_json::from_str(output).context("trivy did not return a report")?;
    let mut findings = Vec::new();
    for result in report.results.unwrap_or_default() {
        let target: SharedString = result.target.into();
        for vulnerability in result.vulnerabilities.unwrap_or_default() {
            let upgrade = match vulnerability.fixed_version.as_deref() {
                Some(fixed) if !fixed.is_empty() => format!(" → {fixed}"),
                _ => String::new(),
            };
            findings.push(Finding {
                severity: severity(&vulnerability.severity),
                kind: Kind::Vulnerability,
                id: vulnerability.vulnerability_id.into(),
                title: format!(
                    "{} {}{upgrade}: {}",
                    vulnerability.pkg_name,
                    vulnerability.installed_version,
                    vulnerability.title.unwrap_or_default()
                )
                .into(),
                target: target.clone(),
                line: None,
            });
        }
        for misconfiguration in result.misconfigurations.unwrap_or_default() {
            findings.push(Finding {
                severity: severity(&misconfiguration.severity),
                kind: Kind::Misconfiguration,
                id: misconfiguration.id.into(),
                title: misconfiguration.title.into(),
                target: target.clone(),
                line: misconfiguration
                    .cause_metadata
                    .and_then(|cause| cause.start_line)
                    .filter(|line| *line > 0),
            });
        }
        for secret in result.secrets.unwrap_or_default() {
            findings.push(Finding {
                severity: severity(&secret.severity),
                kind: Kind::Secret,
                id: secret.rule_id.into(),
                title: secret.title.into(),
                target: target.clone(),
                line: secret.start_line.filter(|line| *line > 0),
            });
        }
    }
    findings.sort_by_key(|finding| std::cmp::Reverse(finding.severity));
    Ok(findings)
}

pub async fn scan(executor: &BackgroundExecutor, root: &Path) -> Result<Vec<Finding>> {
    let output = crate::probes::run_with_timeout(
        executor,
        root,
        "trivy",
        &[
            "fs",
            "--quiet",
            "--format",
            "json",
            "--scanners",
            "vuln,secret,misconfig",
            ".",
        ],
        SCAN_TIMEOUT,
    )
    .await?;
    parse_trivy(&output)
}

fn severity(value: &str) -> Severity {
    match value {
        "CRITICAL" => Severity::Critical,
        "HIGH" => Severity::High,
        "MEDIUM" => Severity::Medium,
        "LOW" => Severity::Low,
        _ => Severity::Unknown,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Report {
    results: Option<Vec<ScanResult>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ScanResult {
    target: String,
    vulnerabilities: Option<Vec<Vulnerability>>,
    misconfigurations: Option<Vec<Misconfiguration>>,
    secrets: Option<Vec<Secret>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Vulnerability {
    #[serde(rename = "VulnerabilityID")]
    vulnerability_id: String,
    pkg_name: String,
    installed_version: String,
    fixed_version: Option<String>,
    severity: String,
    title: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Misconfiguration {
    #[serde(rename = "ID")]
    id: String,
    title: String,
    severity: String,
    cause_metadata: Option<CauseMetadata>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct CauseMetadata {
    start_line: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Secret {
    #[serde(rename = "RuleID")]
    rule_id: String,
    title: String,
    severity: String,
    start_line: Option<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPORT: &str = r#"{
      "Results": [
        {
          "Target": "requirements.txt",
          "Vulnerabilities": [
            {"VulnerabilityID": "CVE-2024-1", "PkgName": "requests", "InstalledVersion": "2.0",
             "FixedVersion": "2.32", "Severity": "MEDIUM", "Title": "Leak of headers"}
          ]
        },
        {
          "Target": "deploy/deployment.yaml",
          "Misconfigurations": [
            {"ID": "KSV001", "Title": "Process can elevate its privileges", "Severity": "HIGH",
             "CauseMetadata": {"StartLine": 11}}
          ]
        },
        {
          "Target": ".env",
          "Secrets": [
            {"RuleID": "aws-access-key-id", "Title": "AWS Access Key ID", "Severity": "CRITICAL",
             "StartLine": 3}
          ]
        },
        {"Target": "go.sum"}
      ]
    }"#;

    #[test]
    fn reads_every_kind_of_finding_most_severe_first() {
        let findings = parse_trivy(REPORT).unwrap();
        assert_eq!(
            findings
                .iter()
                .map(|finding| (finding.severity, finding.kind, finding.line))
                .collect::<Vec<_>>(),
            vec![
                (Severity::Critical, Kind::Secret, Some(3)),
                (Severity::High, Kind::Misconfiguration, Some(11)),
                (Severity::Medium, Kind::Vulnerability, None),
            ]
        );
        assert_eq!(findings[1].target.as_ref(), "deploy/deployment.yaml");
        assert_eq!(findings[1].id.as_ref(), "KSV001");
        assert_eq!(
            findings[2].title.as_ref(),
            "requests 2.0 → 2.32: Leak of headers"
        );
    }

    #[test]
    fn an_empty_report_has_no_findings() {
        assert!(parse_trivy(r#"{"Results": null}"#).unwrap().is_empty());
        assert!(parse_trivy("{}").unwrap().is_empty());
    }

    #[test]
    fn rejects_output_that_is_not_a_report() {
        assert!(parse_trivy("2024-01-01 FATAL nope").is_err());
    }
}
