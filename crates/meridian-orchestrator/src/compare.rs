//! Comparing a failed run with the last one in which the same step succeeded:
//! what changed in the artifact, in the values the tool was handed, in the
//! plugin, or in the tool's own version.
//!
//! It reads records and the snapshots `history/` keeps. It runs no tool, loads
//! no plugin and takes no lock: a comparison is made after the fact, from what
//! was already recorded ([decision 0051](../../docs/decisions/0051-diagnose-reads-the-record-and-runs-nothing.md),
//! [0070](../../docs/decisions/0070-diagnose-against-compares-with-the-last-good-run.md)).

use std::path::Path;

use crate::backend::Backend;
use crate::history;
use crate::record::{RunRecord, RunStatus, StepRecord, StepStatus};
use crate::StageId;

/// How one file of an artifact differs between the two runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileChange {
    /// The newer run's artifact has it and the older one's has not.
    Added,
    /// The older one has it and the newer one's has not.
    Removed,
    /// Both have it, with different content.
    Changed,
}

impl FileChange {
    pub fn as_str(self) -> &'static str {
        match self {
            FileChange::Added => "added",
            FileChange::Removed => "removed",
            FileChange::Changed => "changed",
        }
    }
}

/// One file that differs, with the change, never its content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDiff {
    pub path: String,
    pub change: FileChange,
}

/// One step of the failed run against the same step of the run it is
/// compared with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepDiff {
    pub step: StageId,
    pub target: String,
    /// The machine this run used.
    pub endpoint: String,
    /// The machine the earlier run used.
    pub good_endpoint: String,
    /// The artifact hash of (the earlier run, this one).
    pub artifact: (String, String),
    /// The hash of the values handed to the tool, of (earlier, this one);
    /// empty when there were none.
    pub inputs: (String, String),
    /// The files that differ, when both snapshots are still on this machine.
    pub files: Vec<FileDiff>,
    /// True when an artifact could not be loaded from `history/`, because it
    /// was pruned or the run happened elsewhere: the comparison is by hash.
    pub snapshot_missing: bool,
}

impl StepDiff {
    /// Whether the step's artifact, its values and its machine are all the
    /// same.
    pub fn same_artifact(&self) -> bool {
        self.artifact.0 == self.artifact.1
            && self.inputs.0 == self.inputs.1
            && self.endpoint == self.good_endpoint
    }
}

/// One plugin whose identity or tool version differs between the two runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolDiff {
    /// The plugin's short name, as documents select it.
    pub target: String,
    /// The SDK release the plugin was built against, of (earlier, this one).
    pub plugin: (String, String),
    /// The tool's own version, of (earlier, this one); empty when the plugin
    /// did not report one.
    pub tool: (String, String),
}

impl ToolDiff {
    /// Whether only the plugin binary's build identity differs.
    pub fn plugin_changed(&self) -> bool {
        self.plugin.0 != self.plugin.1
    }

    /// Whether the tool's own version differs.
    pub fn tool_changed(&self) -> bool {
        !self.tool.0.is_empty() && !self.tool.1.is_empty() && self.tool.0 != self.tool.1
    }
}

/// What the failed run differs in from the one it is compared with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comparison {
    /// The run compared against.
    pub against: RunRecord,
    /// One entry per compared step, in the order they ran.
    pub steps: Vec<StepDiff>,
    /// One entry per plugin a compared step used, when it differs at all.
    pub tools: Vec<ToolDiff>,
}

impl Comparison {
    /// True when every compared step has the same artifact, the same values
    /// and the same machine, and no tool version differs: the cause is
    /// outside the document.
    pub fn outside_the_document(&self) -> bool {
        self.steps.iter().all(StepDiff::same_artifact) && self.tools.is_empty()
    }

    /// True when a tool or plugin version differs, which alone can explain a
    /// failing run and is said before the diff.
    pub fn version_changed(&self) -> bool {
        self.tools
            .iter()
            .any(|t| t.tool_changed() || t.plugin_changed())
    }
}

/// Whether two runs are runs of the same documents: the same set of
/// `metadata.name`s. The paths typed are not compared, so `site.yaml`,
/// `./site.yaml` and another checkout's absolute path are the same documents.
/// A record written before the names were kept matches nothing.
pub fn same_documents(left: &RunRecord, right: &RunRecord) -> bool {
    !left.documents.is_empty() && left.documents == right.documents
}

/// The newest successful apply, earlier than the failed run, in which every
/// step of the failed run that `wanted` selects succeeded against the same
/// target.
///
/// It is never the failed run itself, never a later one (run ids sort in time
/// order, decision 0053), and never a run of another document: comparing
/// across documents would name every line as a difference.
pub fn last_good(
    backend: &dyn Backend,
    failed: &RunRecord,
    wanted: &dyn Fn(&StepRecord) -> bool,
) -> Result<Option<RunRecord>, String> {
    let steps: Vec<&StepRecord> = failed.steps.iter().filter(|s| wanted(s)).collect();
    if steps.is_empty() {
        return Ok(None);
    }
    for id in crate::record::list_runs(backend)?.iter().rev() {
        if id.as_str() >= failed.id.as_str() {
            continue;
        }
        let Some(record) = crate::record::load_run(backend, id)? else {
            continue;
        };
        // Only an apply is a baseline: a plan's artifact is not kept in
        // `history/`, so comparing with one could only ever be by hash.
        if record.status != RunStatus::Succeeded
            || record.mode != crate::Mode::Apply.as_str()
            || !same_documents(&record, failed)
        {
            continue;
        }
        let answered = steps.iter().all(|step| {
            record
                .steps
                .iter()
                .find(|s| s.id == step.id && s.target == step.target)
                .is_some_and(|s| s.status == StepStatus::Succeeded)
        });
        if answered {
            return Ok(Some(record));
        }
    }
    Ok(None)
}

/// Compares `failed` with `good`, step by step, for the steps in `steps`.
///
/// A step the earlier run never reached is left out; the caller can see which
/// by comparing the lengths.
pub fn compare(
    state_dir: &Path,
    failed: &RunRecord,
    good: &RunRecord,
    steps: &[&StepRecord],
) -> Comparison {
    let mut compared = Vec::new();
    for step in steps {
        let earlier = good
            .steps
            .iter()
            .find(|s| s.id == step.id && s.target == step.target);
        let Some(earlier) = earlier else { continue };
        let artifact = (earlier.artifact.clone(), step.artifact.clone());
        let inputs = (earlier.inputs.clone(), step.inputs.clone());
        let mut files = Vec::new();
        let mut snapshot_missing = false;
        if artifact.0 != artifact.1 {
            match (
                history::load(state_dir, &earlier.id, &artifact.0),
                history::load(state_dir, &step.id, &artifact.1),
            ) {
                (Ok(Some(before)), Ok(Some(after))) => files = diff_files(&before, &after),
                _ => snapshot_missing = true,
            }
        }
        compared.push(StepDiff {
            step: step.id.clone(),
            target: step.target.clone(),
            endpoint: step.endpoint.clone(),
            good_endpoint: earlier.endpoint.clone(),
            artifact,
            inputs,
            files,
            snapshot_missing,
        });
    }
    let mut tools: Vec<ToolDiff> = Vec::new();
    for step in &compared {
        if tools.iter().any(|t| t.target == step.target) {
            continue;
        }
        let (Some(now), Some(before)) =
            (failed.tools.get(&step.target), good.tools.get(&step.target))
        else {
            continue;
        };
        let diff = ToolDiff {
            target: step.target.clone(),
            plugin: (before.sdk.clone(), now.sdk.clone()),
            tool: (before.version.clone(), now.version.clone()),
        };
        // An empty version is unknown, not different: a plugin that reads no
        // version must not read as a tool that changed.
        if diff.plugin_changed() || diff.tool_changed() {
            tools.push(diff);
        }
    }
    Comparison {
        against: good.clone(),
        steps: compared,
        tools,
    }
}

/// The files that differ between two artifacts, by path.
fn diff_files(before: &meridian_sdk::Artifact, after: &meridian_sdk::Artifact) -> Vec<FileDiff> {
    let mut out = Vec::new();
    for (path, content) in &after.files {
        match before.files.get(path) {
            None => out.push(FileDiff {
                path: path.clone(),
                change: FileChange::Added,
            }),
            Some(old) if old != content => out.push(FileDiff {
                path: path.clone(),
                change: FileChange::Changed,
            }),
            Some(_) => {}
        }
    }
    for path in before.files.keys() {
        if !after.files.contains_key(path) {
            out.push(FileDiff {
                path: path.clone(),
                change: FileChange::Removed,
            });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// A step's id, in the shape `diagnose` prints.
pub fn name_of(step: &StageId) -> String {
    format!("{} / {}", step.kind.as_str(), step.name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::MemoryBackend;
    use crate::record::ToolRecord;
    use crate::StageKind;
    use std::collections::BTreeMap;

    fn step(name: &str, status: StepStatus, artifact: &str, inputs: &str) -> StepRecord {
        StepRecord {
            id: StageId {
                kind: StageKind::ResourceSet,
                name: name.to_owned(),
            },
            target: "fake".to_owned(),
            endpoint: "10.0.0.5".to_owned(),
            status,
            artifact: artifact.to_owned(),
            inputs: inputs.to_owned(),
            changes: 0,
            reason: String::new(),
            previous: String::new(),
        }
    }

    fn run(id: &str, status: RunStatus, steps: Vec<StepRecord>, version: &str) -> RunRecord {
        let mut tools = BTreeMap::new();
        tools.insert(
            "fake".to_owned(),
            ToolRecord {
                binary: "/usr/lib/meridian/meridian-target-fake".to_owned(),
                sdk: "0.1.0".to_owned(),
                version: version.to_owned(),
                artifact: String::new(),
            },
        );
        RunRecord {
            id: id.to_owned(),
            mode: "apply".to_owned(),
            command: "apply site.yaml".to_owned(),
            user: String::new(),
            host: String::new(),
            selector: String::new(),
            documents: vec!["web".to_owned()],
            started: String::new(),
            finished: String::new(),
            status,
            resumes: String::new(),
            tools,
            steps,
        }
    }

    #[test]
    fn the_last_run_in_which_the_failed_step_succeeded_is_the_one_chosen() {
        let backend = MemoryBackend::new();
        let failed = run(
            "2026-11-18T10-00-00Z-0003",
            RunStatus::Failed,
            vec![step("web", StepStatus::Failed, "sha256:now", "")],
            "1.0.0",
        );
        for (id, status, artifact) in [
            (
                "2026-11-17T09-00-00Z-0001",
                RunStatus::Succeeded,
                "sha256:old",
            ),
            (
                "2026-11-17T11-00-00Z-0002",
                RunStatus::Failed,
                "sha256:older",
            ),
        ] {
            let record = run(
                id,
                status,
                vec![step("web", StepStatus::Succeeded, artifact, "")],
                "1.0.0",
            );
            backend
                .put(&crate::record::run_key(id), record.to_json().as_bytes())
                .unwrap();
        }
        backend
            .put(
                &crate::record::run_key(&failed.id),
                failed.to_json().as_bytes(),
            )
            .unwrap();
        let found = last_good(&backend, &failed, &|s| s.status == StepStatus::Failed)
            .unwrap()
            .expect("a good run is recorded");
        assert_eq!(found.id, "2026-11-17T09-00-00Z-0001");
    }

    #[test]
    fn a_run_newer_than_the_failed_one_is_never_the_one_compared() {
        let backend = MemoryBackend::new();
        let failed = run(
            "2026-11-18T10-00-00Z-0003",
            RunStatus::Failed,
            vec![step("web", StepStatus::Failed, "sha256:now", "")],
            "1.0.0",
        );
        for (id, artifact) in [
            ("2026-11-17T09-00-00Z-0001", "sha256:old"),
            ("2026-11-19T09-00-00Z-0004", "sha256:fixed"),
        ] {
            let record = run(
                id,
                RunStatus::Succeeded,
                vec![step("web", StepStatus::Succeeded, artifact, "")],
                "1.0.0",
            );
            backend
                .put(&crate::record::run_key(id), record.to_json().as_bytes())
                .unwrap();
        }
        backend
            .put(
                &crate::record::run_key(&failed.id),
                failed.to_json().as_bytes(),
            )
            .unwrap();
        let found = last_good(&backend, &failed, &|_| true).unwrap().unwrap();
        assert_eq!(found.id, "2026-11-17T09-00-00Z-0001");
    }

    #[test]
    fn a_run_of_another_document_is_never_the_one_compared() {
        let backend = MemoryBackend::new();
        let failed = run(
            "2026-11-18T10-00-00Z-0003",
            RunStatus::Failed,
            vec![step("web", StepStatus::Failed, "sha256:now", "")],
            "1.0.0",
        );
        let mut other = run(
            "2026-11-17T09-00-00Z-0001",
            RunStatus::Succeeded,
            vec![step("web", StepStatus::Succeeded, "sha256:old", "")],
            "1.0.0",
        );
        other.documents = vec!["other".to_owned()];
        backend
            .put(
                &crate::record::run_key(&other.id),
                other.to_json().as_bytes(),
            )
            .unwrap();
        backend
            .put(
                &crate::record::run_key(&failed.id),
                failed.to_json().as_bytes(),
            )
            .unwrap();
        assert!(last_good(&backend, &failed, &|_| true).unwrap().is_none());
    }

    #[test]
    fn a_plan_is_never_the_run_compared_with() {
        let backend = MemoryBackend::new();
        let failed = run(
            "2026-11-18T10-00-00Z-0003",
            RunStatus::Failed,
            vec![step("web", StepStatus::Failed, "sha256:now", "")],
            "1.0.0",
        );
        // A plan that succeeded, newer than the apply that succeeded before
        // it: its artifact is not kept in history/, so it is not the baseline.
        let mut plan = run(
            "2026-11-17T11-00-00Z-0002",
            RunStatus::Succeeded,
            vec![step("web", StepStatus::Succeeded, "sha256:now", "")],
            "1.0.0",
        );
        plan.mode = "plan".to_owned();
        backend
            .put(&crate::record::run_key(&plan.id), plan.to_json().as_bytes())
            .unwrap();
        let apply = run(
            "2026-11-17T09-00-00Z-0001",
            RunStatus::Succeeded,
            vec![step("web", StepStatus::Succeeded, "sha256:old", "")],
            "1.0.0",
        );
        backend
            .put(
                &crate::record::run_key(&apply.id),
                apply.to_json().as_bytes(),
            )
            .unwrap();
        backend
            .put(
                &crate::record::run_key(&failed.id),
                failed.to_json().as_bytes(),
            )
            .unwrap();
        let found = last_good(&backend, &failed, &|_| true).unwrap().unwrap();
        assert_eq!(found.id, "2026-11-17T09-00-00Z-0001");
    }

    #[test]
    fn a_tool_version_change_is_named_alone_and_said_first() {
        let failed = run(
            "2026-11-18T10-00-00Z-0003",
            RunStatus::Failed,
            vec![step("web", StepStatus::Failed, "sha256:aa", "")],
            "2.0.0",
        );
        let good = run(
            "2026-11-17T09-00-00Z-0001",
            RunStatus::Succeeded,
            vec![step("web", StepStatus::Succeeded, "sha256:aa", "")],
            "1.0.0",
        );
        let steps: Vec<&StepRecord> = failed.steps.iter().collect();
        let found = compare(std::path::Path::new("/nonexistent"), &failed, &good, &steps);
        assert_eq!(found.steps.len(), 1);
        assert!(
            found.steps[0].same_artifact(),
            "the artifact did not change"
        );
        assert!(found.steps[0].files.is_empty());
        assert_eq!(found.tools.len(), 1);
        assert_eq!(
            found.tools[0].tool,
            ("1.0.0".to_owned(), "2.0.0".to_owned())
        );
        assert!(found.tools[0].tool_changed());
        assert!(found.version_changed());
        assert!(!found.outside_the_document());
    }

    #[test]
    fn the_same_artifact_and_versions_leave_the_cause_outside_the_document() {
        let failed = run(
            "2026-11-18T10-00-00Z-0003",
            RunStatus::Failed,
            vec![step("web", StepStatus::Failed, "sha256:aa", "sha256:in")],
            "1.0.0",
        );
        let good = run(
            "2026-11-17T09-00-00Z-0001",
            RunStatus::Succeeded,
            vec![step("web", StepStatus::Succeeded, "sha256:aa", "sha256:in")],
            "1.0.0",
        );
        let steps: Vec<&StepRecord> = failed.steps.iter().collect();
        let found = compare(std::path::Path::new("/nonexistent"), &failed, &good, &steps);
        assert!(found.tools.is_empty());
        assert!(found.outside_the_document());
    }

    #[test]
    fn a_changed_input_is_reported_without_its_value() {
        let failed = run(
            "2026-11-18T10-00-00Z-0003",
            RunStatus::Failed,
            vec![step("web", StepStatus::Failed, "sha256:bb", "sha256:new")],
            "1.0.0",
        );
        let good = run(
            "2026-11-17T09-00-00Z-0001",
            RunStatus::Succeeded,
            vec![step(
                "web",
                StepStatus::Succeeded,
                "sha256:aa",
                "sha256:old",
            )],
            "1.0.0",
        );
        let steps: Vec<&StepRecord> = failed.steps.iter().collect();
        let found = compare(std::path::Path::new("/nonexistent"), &failed, &good, &steps);
        let diff = &found.steps[0];
        assert_eq!(
            diff.inputs,
            ("sha256:old".to_owned(), "sha256:new".to_owned())
        );
        // Neither snapshot is on this machine, so the files are unnamed and
        // the report says so rather than saying nothing differs.
        assert!(diff.snapshot_missing);
        assert!(diff.files.is_empty());
        assert!(!found.outside_the_document());
    }

    #[test]
    fn runs_are_matched_by_document_name_not_by_the_path_typed() {
        let left = run(
            "2026-11-17T09-00-00Z-0001",
            RunStatus::Succeeded,
            vec![],
            "1.0.0",
        );
        let mut right = run(
            "2026-11-18T09-00-00Z-0002",
            RunStatus::Failed,
            vec![],
            "1.0.0",
        );
        right.command = "apply /home/someone/checkout/./site.yaml".to_owned();
        assert!(same_documents(&left, &right));
        right.documents = vec!["other".to_owned()];
        assert!(!same_documents(&left, &right));
        // A record written before the names were kept is never a match.
        right.documents = Vec::new();
        assert!(!same_documents(&right, &right));
    }

    #[test]
    fn files_are_named_by_path_and_never_by_content() {
        let mut before = meridian_sdk::Artifact::default();
        before.files.insert("files/a".to_owned(), "one".to_owned());
        before.files.insert("files/gone".to_owned(), "x".to_owned());
        let mut after = meridian_sdk::Artifact::default();
        after.files.insert("files/a".to_owned(), "two".to_owned());
        after.files.insert("files/new".to_owned(), "y".to_owned());
        let found = diff_files(&before, &after);
        assert_eq!(
            found,
            [
                FileDiff {
                    path: "files/a".to_owned(),
                    change: FileChange::Changed
                },
                FileDiff {
                    path: "files/gone".to_owned(),
                    change: FileChange::Removed
                },
                FileDiff {
                    path: "files/new".to_owned(),
                    change: FileChange::Added
                },
            ]
        );
    }

    #[test]
    fn a_step_the_earlier_run_never_reached_is_not_compared() {
        let failed = run(
            "2026-11-18T10-00-00Z-0003",
            RunStatus::Failed,
            vec![
                step("web", StepStatus::Failed, "sha256:aa", ""),
                step("app", StepStatus::NotRun, "", ""),
            ],
            "1.0.0",
        );
        let good = run(
            "2026-11-17T09-00-00Z-0001",
            RunStatus::Succeeded,
            vec![step("web", StepStatus::Succeeded, "sha256:aa", "")],
            "1.0.0",
        );
        let steps: Vec<&StepRecord> = failed.steps.iter().collect();
        let found = compare(std::path::Path::new("/nonexistent"), &failed, &good, &steps);
        assert_eq!(found.steps.len(), 1);
        assert_eq!(name_of(&found.steps[0].step), "ResourceSet / web");
    }
}
