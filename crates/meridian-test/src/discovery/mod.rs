//! Finding a lab's resources by the tags `meridian lab` put on them, for a run
//! whose state directory is gone.
//!
//! `lab sweep` reads `environment.json` under the state directory, so a
//! rescheduled runner, a reset machine or a run whose directory was pruned
//! leaves tagged cloud resources running with nothing to read. Every resource a
//! cell makes carries [`LAB_TAG_RUN`], [`LAB_TAG_CELL`] and [`LAB_TAG_EXPIRES`]
//! (see [decision 0054]), so the tags are the second half of the expiry path:
//! each cloud is asked what carries the run tag, and a resource whose expiry
//! has passed is deleted by its cloud id.
//!
//! Three things this module will not do. It does not run a plugin: the tool's
//! state lived in the lost directory, so a plugin's `Destroy` has nothing to
//! work from ([decision 0072]). It does not query a cloud nobody named: the
//! scope is the providers and regions the command was given, and an empty scope
//! asks nothing. And it does not store a credential: the credential is the one
//! the job already holds in its environment ([decision 0029]), and a cloud
//! whose variables are unset is reported `skipped`, not failed.
//!
//! [decision 0029]: https://github.com/ZanattaMichael/meridian-core/blob/main/docs/decisions/0029-a-cloud-credential-reaches-a-tool-in-its-environment.md
//! [decision 0054]: https://github.com/ZanattaMichael/meridian-core/blob/main/docs/decisions/0054-a-lab-is-a-matrix-over-lifecycle-cases-and-sweep-reads-the-state.md
//! [decision 0072]: https://github.com/ZanattaMichael/meridian-core/blob/main/docs/decisions/0072-a-sweep-by-tag-deletes-by-cloud-id-and-never-runs-a-plugin.md

mod aws;
mod azure;
mod gcp;

use std::time::{Duration, Instant};

use crate::sweep::now;
use meridian_sdk::infra::{LAB_TAG_CELL, LAB_TAG_EXPIRES, LAB_TAG_RUN};

/// The most of a provider's answer this reads.
const MAX_BODY: u64 = 8 * 1024 * 1024;
/// How long one accepted delete is watched before it is reported `pending`.
const DELETE_DEADLINE: Duration = Duration::from_secs(600);
/// The tests shorten [`DELETE_DEADLINE`] with this, in seconds.
const DEADLINE_VARIABLE: &str = "MERIDIAN_LAB_SWEEP_WAIT_SECONDS";
/// The longest wait between two looks at a delete.
const MAX_POLL_INTERVAL: Duration = Duration::from_secs(15);

/// The cloud a sweep asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    /// AWS, through the Resource Groups Tagging API and Cloud Control.
    Aws,
    /// Azure, through Resource Graph and Resource Manager.
    Azure,
    /// Google Cloud, through Cloud Asset Inventory and each service's API.
    Gcp,
}

impl Provider {
    /// Every provider this sweep knows, in the order it asks them.
    pub const ALL: [Provider; 3] = [Provider::Aws, Provider::Azure, Provider::Gcp];

    /// The name the command line takes.
    pub fn name(self) -> &'static str {
        match self {
            Provider::Aws => "aws",
            Provider::Azure => "azure",
            Provider::Gcp => "gcp",
        }
    }

    /// The provider `name` is, or `None`.
    pub fn parse(name: &str) -> Option<Provider> {
        Provider::ALL.into_iter().find(|p| p.name() == name)
    }
}

/// What a sweep was asked to look at. An empty `providers` asks nothing: a
/// local sweep never queries a cloud nobody named.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scope {
    pub providers: Vec<Provider>,
    /// The regions to ask. Empty: the credential's own region.
    pub regions: Vec<String>,
    /// Ask every region the credential's account has enabled, instead of the
    /// one `regions` names. AWS only: Azure is asked by subscription and
    /// Google Cloud by project.
    pub all_regions: bool,
    /// The Google Cloud projects to ask (`--project`). Empty: the
    /// environment's own project.
    pub projects: Vec<String>,
    /// The lab runs to sweep (`--run`). Empty: every run the tags name. A
    /// resource belongs to run `R` when its run tag is `R` or `R-<cell>`.
    pub runs: Vec<String>,
}

/// One resource a provider found carrying the run tag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub provider: Provider,
    /// Its id in the cloud: an ARN, an ARM id.
    pub id: String,
    /// The provider's name for its type, as the answer gave it.
    pub kind: String,
    pub run_id: String,
    pub cell: Option<String>,
    /// The `meridian-lab-expires` tag, in seconds since the Unix epoch.
    pub expires: Option<u64>,
}

/// What a sweep did with one resource it found by its tags.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TagOutcome {
    /// Deleted by its cloud id, and the cloud said the delete finished.
    Destroyed,
    /// The cloud accepted the delete and had not finished it by the deadline,
    /// or could not be asked how it went: it may still be up, so it is not
    /// counted destroyed and the sweep exits `1`.
    Pending(String),
    /// Its expiry has not passed.
    NotDue,
    /// It could not be deleted; its cloud said why.
    Failed(String),
}

impl TagOutcome {
    /// The word the JSON and the text output use.
    pub fn name(&self) -> &'static str {
        match self {
            TagOutcome::Destroyed => "destroyed",
            TagOutcome::NotDue => "not-due",
            TagOutcome::Failed(_) => "failed",
            TagOutcome::Pending(_) => "pending",
        }
    }

    /// Why it is not destroyed, when it should have been.
    pub fn error(&self) -> Option<&str> {
        match self {
            TagOutcome::Failed(why) | TagOutcome::Pending(why) => Some(why),
            _ => None,
        }
    }
}

/// One resource a sweep found by its tags, and what it did with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SweptTag {
    pub found: Found,
    pub outcome: TagOutcome,
}

/// Why a provider was not asked, or was asked and could not answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    /// Its credential or scope is unset: nothing was asked, and nothing is
    /// wrong. The line says which variable is unset.
    Skipped(String),
    /// It was asked and the answer was an error.
    Failed(String),
}

/// A provider's own line in the report, for when there is no resource to name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderNote {
    pub provider: Provider,
    pub note: Note,
}

/// What a sweep by tags found, and could not ask.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Discovery {
    pub found: Vec<SweptTag>,
    pub notes: Vec<ProviderNote>,
    /// Each `--run` no resource in any scope asked carried: a typo, a
    /// cell's run id, or a run already gone.
    pub runs_unmatched: Vec<String>,
}

impl Discovery {
    /// How many resources were destroyed.
    pub fn destroyed(&self) -> usize {
        self.found
            .iter()
            .filter(|s| s.outcome == TagOutcome::Destroyed)
            .count()
    }

    /// How many resources were found and could not be destroyed.
    pub fn failed(&self) -> usize {
        self.found
            .iter()
            .filter(|s| matches!(s.outcome, TagOutcome::Failed(_)))
            .count()
    }

    /// How many deletes were accepted and not seen to finish.
    pub fn pending(&self) -> usize {
        self.found
            .iter()
            .filter(|s| matches!(s.outcome, TagOutcome::Pending(_)))
            .count()
    }

    /// How many providers were asked and errored, so the resources they hold
    /// were never named.
    pub fn provider_failures(&self) -> usize {
        self.notes
            .iter()
            .filter(|n| matches!(n.note, Note::Failed(_)))
            .count()
    }

    /// How many were found and are not due yet.
    pub fn not_due(&self) -> usize {
        self.found.len() - self.destroyed() - self.failed() - self.pending()
    }

    /// Whether anything at all went wrong: a resource that could not be
    /// deleted or was not seen gone, or a provider that was asked and errored.
    pub fn is_ok(&self) -> bool {
        self.failed() == 0 && self.pending() == 0 && self.provider_failures() == 0
    }
}

/// Whether a found resource is due: its expiry has passed, or `--older-than
/// 0s` was given, which destroys every one as the state-directory sweep does.
/// A resource found by tag carries no start time, so a longer `--older-than`
/// does not reach it; its expiry is the tag.
pub(crate) fn due(expires: Option<u64>, older_than: Option<Duration>, now: u64) -> bool {
    expires.is_some_and(|at| at <= now) || older_than.is_some_and(|age| age.is_zero())
}

/// A tag's value in a provider's tag map, when it is a non-empty string.
pub(crate) fn tag_value(tags: Option<&serde_json::Value>, key: &str) -> Option<String> {
    tags.and_then(|tags| tags.get(key))
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

/// Where one accepted delete stands, as its cloud answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Progress {
    /// The resource is gone.
    Gone,
    /// The delete ended and the resource is still there.
    Failed(String),
    /// Still running; the cloud may say how long to wait.
    Running(Option<Duration>),
}

/// How long a delete is watched: [`DELETE_DEADLINE`], or what the tests set.
fn deadline() -> Duration {
    std::env::var(DEADLINE_VARIABLE)
        .ok()
        .and_then(|seconds| seconds.parse().ok())
        .map(Duration::from_secs)
        .unwrap_or(DELETE_DEADLINE)
}

/// Watches one accepted delete until it ends or the deadline passes, asking
/// `look` at once, then after 1, 2, 4 ... seconds (at most
/// [`MAX_POLL_INTERVAL`], or the cloud's own `Retry-After`). Only a delete the
/// cloud says finished is `Destroyed`.
pub(crate) fn wait_for(look: impl FnMut() -> Result<Progress, String>) -> TagOutcome {
    wait_within(deadline(), look)
}

fn wait_within(
    deadline: Duration,
    mut look: impl FnMut() -> Result<Progress, String>,
) -> TagOutcome {
    let started = Instant::now();
    let mut backoff = Duration::from_secs(1);
    loop {
        let wait = match look() {
            Ok(Progress::Gone) => return TagOutcome::Destroyed,
            Ok(Progress::Failed(why)) => return TagOutcome::Failed(why),
            Ok(Progress::Running(asked)) => asked.unwrap_or(backoff).min(MAX_POLL_INTERVAL),
            Err(why) => {
                return TagOutcome::Pending(format!(
                    "the delete was accepted, then its progress could not be read: {why}"
                ))
            }
        };
        let elapsed = started.elapsed();
        if elapsed + wait > deadline {
            return TagOutcome::Pending(format!(
                "the delete was accepted and had not finished after {}s; it may still be up",
                elapsed.as_secs()
            ));
        }
        std::thread::sleep(wait);
        backoff = (backoff * 2).min(MAX_POLL_INTERVAL);
    }
}

/// Sorts found resources so a resource is deleted before what it sits in:
/// lower `rank` first, the providers' listing order kept within a rank.
pub(crate) fn in_delete_order(found: &mut [Found], rank: impl Fn(&Found) -> u8) {
    found.sort_by_key(|f| rank(f));
}

/// Whether a resource's run tag is one of `runs` (`R`, or `R-<cell>` for a
/// lab run `R`). Empty `runs` takes every one.
pub(crate) fn in_runs(run_id: &str, runs: &[String]) -> bool {
    runs.is_empty()
        || runs.iter().any(|run| {
            run_id == run
                || run_id
                    .strip_prefix(run.as_str())
                    .and_then(|rest| rest.strip_prefix('-'))
                    .is_some_and(|cell| {
                        !cell.is_empty() && cell.bytes().all(|b| b.is_ascii_digit())
                    })
        })
}

/// The run and cell a provider's tag map names, as one [`Found`] holds them.
pub(crate) fn tags_to_found(
    provider: Provider,
    id: String,
    kind: String,
    tags: Option<&serde_json::Value>,
) -> Option<Found> {
    let run_id = tag_value(tags, LAB_TAG_RUN)?;
    Some(Found {
        provider,
        id,
        kind,
        run_id,
        cell: tag_value(tags, LAB_TAG_CELL),
        expires: tag_value(tags, LAB_TAG_EXPIRES).and_then(|at| at.parse().ok()),
    })
}

/// Destroys, by its cloud id, every resource carrying the lab's run tag whose
/// expiry has passed. A cloud whose credential is unset is skipped and said
/// so; a cloud that was asked and errored is a failure.
pub fn sweep(scope: &Scope, older_than: Option<Duration>) -> Discovery {
    let at = now();
    let mut discovery = Discovery::default();
    for provider in &scope.providers {
        let swept = match provider {
            Provider::Aws => ask_aws(scope, older_than, at, &mut discovery.notes),
            Provider::Azure => ask_azure(&scope.runs, older_than, at),
            Provider::Gcp => ask_gcp(scope, older_than, at, &mut discovery.notes),
        };
        match swept {
            Ok(mut found) => discovery.found.append(&mut found),
            Err(note) => discovery.notes.push(ProviderNote {
                provider: *provider,
                note,
            }),
        }
    }
    discovery.runs_unmatched = scope
        .runs
        .iter()
        .filter(|run| {
            !discovery
                .found
                .iter()
                .any(|s| in_runs(&s.found.run_id, std::slice::from_ref(*run)))
        })
        .cloned()
        .collect();
    discovery
}

/// Every region asked, keeping what the regions that answered found: one
/// region's error does not hide another's resources.
fn ask_aws(
    scope: &Scope,
    older_than: Option<Duration>,
    at: u64,
    notes: &mut Vec<ProviderNote>,
) -> Result<Vec<SweptTag>, Note> {
    let client = aws::Client::from_env().map_err(Note::Skipped)?;
    let regions = if scope.all_regions {
        client.all_regions().map_err(Note::Failed)?
    } else if scope.regions.is_empty() {
        vec![client.region().to_owned()]
    } else {
        scope.regions.clone()
    };
    let mut swept = Vec::new();
    for region in &regions {
        match client.sweep_region(region, &scope.runs, older_than, at) {
            Ok(mut found) => swept.append(&mut found),
            Err(why) => notes.push(ProviderNote {
                provider: Provider::Aws,
                note: Note::Failed(format!("{region}: {why}")),
            }),
        }
    }
    Ok(swept)
}

fn ask_azure(
    runs: &[String],
    older_than: Option<Duration>,
    at: u64,
) -> Result<Vec<SweptTag>, Note> {
    let client = azure::Client::from_env().map_err(Note::Skipped)?;
    client.sweep(runs, older_than, at).map_err(Note::Failed)
}

/// Every project asked, keeping what the projects that answered found.
fn ask_gcp(
    scope: &Scope,
    older_than: Option<Duration>,
    at: u64,
    notes: &mut Vec<ProviderNote>,
) -> Result<Vec<SweptTag>, Note> {
    let client = gcp::Client::from_env(&scope.projects)?;
    let (swept, errors) = client
        .sweep(&scope.runs, older_than, at)
        .map_err(Note::Failed)?;
    notes.extend(errors.into_iter().map(|why| ProviderNote {
        provider: Provider::Gcp,
        note: Note::Failed(why),
    }));
    Ok(swept)
}

/// A tiny HTTP client over `ureq`, shared by the providers. Each provider's
/// endpoints are constants, and the tests move them with an environment
/// variable of the provider's own, named in that provider's module.
pub(crate) mod http {
    use std::time::Duration;

    const TIMEOUT: Duration = Duration::from_secs(120);

    pub(crate) fn agent() -> ureq::Agent {
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(TIMEOUT))
            .timeout_connect(Some(Duration::from_secs(20)))
            .user_agent(concat!("meridian/", env!("CARGO_PKG_VERSION")))
            .build()
            .into()
    }

    /// Sends one request and returns its status and its body as text, whatever
    /// the status: a provider's error body is part of the answer.
    pub(crate) fn call(
        agent: &ureq::Agent,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<&str>,
    ) -> Result<(u16, String), String> {
        call_with_headers(agent, method, url, headers, body)
            .map(|answer| (answer.status, answer.text))
    }

    /// One answer: its status, its body as text, and its headers, named in
    /// lower case.
    pub(crate) struct Answer {
        pub(crate) status: u16,
        pub(crate) text: String,
        pub(crate) headers: Vec<(String, String)>,
    }

    impl Answer {
        /// A header's value, by its name in any case.
        pub(crate) fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str())
        }
    }

    /// [`call`], keeping the answer's headers.
    pub(crate) fn call_with_headers(
        agent: &ureq::Agent,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<&str>,
    ) -> Result<Answer, String> {
        let response = match (method, body) {
            ("GET", None) => {
                let mut request = agent.get(url);
                for (name, value) in headers {
                    request = request.header(name.as_str(), value.as_str());
                }
                request.call()
            }
            ("DELETE", None) => {
                let mut request = agent.delete(url);
                for (name, value) in headers {
                    request = request.header(name.as_str(), value.as_str());
                }
                request.call()
            }
            ("POST", Some(body)) => {
                let mut request = agent.post(url);
                for (name, value) in headers {
                    request = request.header(name.as_str(), value.as_str());
                }
                request.send(body)
            }
            ("POST", None) => {
                let mut request = agent.post(url);
                for (name, value) in headers {
                    request = request.header(name.as_str(), value.as_str());
                }
                request.send_empty()
            }
            (other, _) => return Err(format!("{other} is not a method this sweep uses")),
        };
        let response = response.map_err(|e| format!("{url}: {e}"))?;
        let status = response.status().as_u16();
        let answer_headers = response
            .headers()
            .iter()
            .filter_map(|(name, value)| {
                Some((
                    name.as_str().to_ascii_lowercase(),
                    value.to_str().ok()?.to_owned(),
                ))
            })
            .collect();
        let text = response
            .into_body()
            .with_config()
            .limit(super::MAX_BODY)
            .read_to_string()
            .map_err(|e| format!("{url}: {e}"))?;
        Ok(Answer {
            status,
            text,
            headers: answer_headers,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_delete_the_cloud_says_finished_is_destroyed() {
        let mut looks = vec![
            Ok(Progress::Gone),
            Ok(Progress::Running(Some(Duration::ZERO))),
            Ok(Progress::Running(Some(Duration::ZERO))),
        ];
        let outcome = wait_within(Duration::from_secs(5), || looks.pop().unwrap());
        assert_eq!(outcome, TagOutcome::Destroyed);
        assert!(looks.is_empty());

        let mut looks = vec![
            Ok(Progress::Failed("the bucket is not empty".to_owned())),
            Ok(Progress::Running(Some(Duration::ZERO))),
        ];
        assert_eq!(
            wait_within(Duration::from_secs(5), || looks.pop().unwrap()),
            TagOutcome::Failed("the bucket is not empty".to_owned())
        );
    }

    #[test]
    fn a_delete_still_running_at_the_deadline_is_pending_and_not_ok() {
        let outcome = wait_within(Duration::ZERO, || Ok(Progress::Running(None)));
        assert_eq!(outcome.name(), "pending");
        assert!(outcome.error().unwrap().contains("had not finished"));
        let outcome = wait_within(Duration::from_secs(5), || Err("timed out".to_owned()));
        assert_eq!(outcome.name(), "pending");
        let discovery = Discovery {
            found: vec![SweptTag {
                found: Found {
                    provider: Provider::Aws,
                    id: "i-1".to_owned(),
                    kind: "AWS::EC2::Instance".to_owned(),
                    run_id: "r".to_owned(),
                    cell: None,
                    expires: Some(1),
                },
                outcome,
            }],
            notes: Vec::new(),
            runs_unmatched: Vec::new(),
        };
        assert_eq!(discovery.destroyed(), 0);
        assert_eq!(discovery.pending(), 1);
        assert_eq!(discovery.not_due(), 0);
        assert!(!discovery.is_ok());
    }

    #[test]
    fn a_run_names_its_own_cells_and_no_other_run() {
        let runs = ["nightly-l0c3".to_owned()];
        assert!(in_runs("nightly-l0c3", &runs));
        assert!(in_runs("nightly-l0c3-12", &runs));
        assert!(!in_runs("nightly-l0c3d-1", &runs));
        assert!(!in_runs("nightly-l0c3-", &runs));
        assert!(!in_runs("nightly-l0c3-x", &runs));
        assert!(!in_runs("other-1", &runs));
        assert!(in_runs("anything", &[]));
    }

    #[test]
    fn a_provider_is_named_the_way_it_is_asked_for() {
        assert_eq!(Provider::parse("aws"), Some(Provider::Aws));
        assert_eq!(Provider::parse("azure"), Some(Provider::Azure));
        assert_eq!(Provider::parse("gcp"), Some(Provider::Gcp));
        assert_eq!(Provider::parse("google"), None);
        assert_eq!(Provider::ALL.map(Provider::name), ["aws", "azure", "gcp"]);
    }

    #[test]
    fn a_resource_is_due_when_its_expiry_has_passed_or_nothing_may_stay() {
        assert!(due(Some(10), None, 10), "expired exactly now");
        assert!(due(Some(9), None, 10));
        assert!(!due(Some(11), None, 10));
        assert!(!due(None, None, 10), "no expiry, no sweep");
        assert!(!due(None, Some(Duration::from_secs(1800)), 10));
        assert!(
            due(None, Some(Duration::ZERO), 10),
            "`--older-than 0s` destroys every one"
        );
        assert!(due(Some(5), Some(Duration::ZERO), 10));
    }

    #[test]
    fn the_tags_become_the_run_the_cell_and_the_expiry() {
        let tags = serde_json::json!({
            "meridian-lab-run": "nightly-3",
            "meridian-lab-cell": "2",
            "meridian-lab-expires": "1800000000",
            "other": "kept out",
        });
        let found = tags_to_found(
            Provider::Azure,
            "id".to_owned(),
            "t".to_owned(),
            Some(&tags),
        )
        .unwrap();
        assert_eq!(found.run_id, "nightly-3");
        assert_eq!(found.cell.as_deref(), Some("2"));
        assert_eq!(found.expires, Some(1_800_000_000));
        assert_eq!(found.provider, Provider::Azure);
    }

    #[test]
    fn a_resource_without_the_run_tag_is_not_a_labs() {
        let tags = serde_json::json!({ "meridian-lab-cell": "2" });
        assert!(
            tags_to_found(Provider::Aws, "id".to_owned(), "t".to_owned(), Some(&tags)).is_none()
        );
        assert!(tags_to_found(Provider::Aws, "id".to_owned(), "t".to_owned(), None).is_none());
        let empty = serde_json::json!({ "meridian-lab-run": "" });
        assert!(
            tags_to_found(Provider::Aws, "id".to_owned(), "t".to_owned(), Some(&empty)).is_none()
        );
    }

    #[test]
    fn a_resource_with_an_unreadable_expiry_is_found_and_not_due() {
        let tags = serde_json::json!({ "meridian-lab-run": "r", "meridian-lab-expires": "soon" });
        let found =
            tags_to_found(Provider::Aws, "id".to_owned(), "t".to_owned(), Some(&tags)).unwrap();
        assert_eq!(found.expires, None);
        assert!(!due(found.expires, None, 10));
    }

    #[test]
    fn an_empty_scope_asks_nothing() {
        let discovery = sweep(&Scope::default(), None);
        assert_eq!(discovery, Discovery::default());
        assert!(discovery.is_ok());
    }

    #[test]
    fn the_counts_add_up() {
        let found = |outcome| SweptTag {
            found: Found {
                provider: Provider::Aws,
                id: "i-1".to_owned(),
                kind: "AWS::EC2::Instance".to_owned(),
                run_id: "r".to_owned(),
                cell: None,
                expires: Some(1),
            },
            outcome,
        };
        let discovery = Discovery {
            found: vec![
                found(TagOutcome::Destroyed),
                found(TagOutcome::NotDue),
                found(TagOutcome::Failed(
                    "no delete for AWS::Ec2::Thing".to_owned(),
                )),
            ],
            notes: vec![ProviderNote {
                provider: Provider::Azure,
                note: Note::Skipped("AZURE_CLIENT_ID is unset".to_owned()),
            }],
            runs_unmatched: Vec::new(),
        };
        assert_eq!(discovery.destroyed(), 1);
        assert_eq!(discovery.failed(), 1);
        assert_eq!(discovery.not_due(), 1);
        assert!(!discovery.is_ok());
        assert_eq!(discovery.found[2].outcome.name(), "failed");
    }

    #[test]
    fn a_provider_that_errored_is_a_failure_and_no_resource_count() {
        let discovery = Discovery {
            found: Vec::new(),
            notes: vec![ProviderNote {
                provider: Provider::Aws,
                note: Note::Failed("eu-west-1: the tagging API answered 403".to_owned()),
            }],
            runs_unmatched: Vec::new(),
        };
        assert_eq!(discovery.failed(), 0, "no resource was found to fail");
        assert_eq!(discovery.not_due(), 0);
        assert_eq!(discovery.provider_failures(), 1);
        assert!(!discovery.is_ok());
    }

    #[test]
    fn a_skipped_provider_is_not_a_failure() {
        let discovery = Discovery {
            found: Vec::new(),
            notes: vec![ProviderNote {
                provider: Provider::Aws,
                note: Note::Skipped("AWS_ACCESS_KEY_ID is unset".to_owned()),
            }],
            runs_unmatched: Vec::new(),
        };
        assert_eq!(discovery.failed(), 0);
        assert!(discovery.is_ok());
    }
}
