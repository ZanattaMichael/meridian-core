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

use std::time::Duration;

use crate::sweep::now;
use meridian_sdk::infra::{LAB_TAG_CELL, LAB_TAG_EXPIRES, LAB_TAG_RUN};

/// The most of a provider's answer this reads.
const MAX_BODY: u64 = 8 * 1024 * 1024;

/// The cloud a sweep asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    /// AWS, through the Resource Groups Tagging API and Cloud Control.
    Aws,
    /// Azure, through Resource Graph and Resource Manager.
    Azure,
}

impl Provider {
    /// Every provider this sweep knows, in the order it asks them.
    pub const ALL: [Provider; 2] = [Provider::Aws, Provider::Azure];

    /// The name the command line takes.
    pub fn name(self) -> &'static str {
        match self {
            Provider::Aws => "aws",
            Provider::Azure => "azure",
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
    /// one `regions` names. AWS only: Azure is asked by subscription.
    pub all_regions: bool,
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
    /// Deleted by its cloud id.
    Destroyed,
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
        self.found.len() - self.destroyed() - self.failed()
    }

    /// Whether anything at all went wrong: a resource that could not be
    /// deleted, or a provider that was asked and errored.
    pub fn is_ok(&self) -> bool {
        self.failed() == 0 && self.provider_failures() == 0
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
            Provider::Azure => ask_azure(older_than, at),
        };
        match swept {
            Ok(mut found) => discovery.found.append(&mut found),
            Err(note) => discovery.notes.push(ProviderNote {
                provider: *provider,
                note,
            }),
        }
    }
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
        match client.sweep_region(region, older_than, at) {
            Ok(mut found) => swept.append(&mut found),
            Err(why) => notes.push(ProviderNote {
                provider: Provider::Aws,
                note: Note::Failed(format!("{region}: {why}")),
            }),
        }
    }
    Ok(swept)
}

fn ask_azure(older_than: Option<Duration>, at: u64) -> Result<Vec<SweptTag>, Note> {
    let client = azure::Client::from_env().map_err(Note::Skipped)?;
    client.sweep(older_than, at).map_err(Note::Failed)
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
        let text = response
            .into_body()
            .with_config()
            .limit(super::MAX_BODY)
            .read_to_string()
            .map_err(|e| format!("{url}: {e}"))?;
        Ok((status, text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_provider_is_named_the_way_it_is_asked_for() {
        assert_eq!(Provider::parse("aws"), Some(Provider::Aws));
        assert_eq!(Provider::parse("azure"), Some(Provider::Azure));
        assert_eq!(Provider::parse("gcp"), None);
        assert_eq!(Provider::ALL.map(Provider::name), ["aws", "azure"]);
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
        };
        assert_eq!(discovery.failed(), 0);
        assert!(discovery.is_ok());
    }
}
