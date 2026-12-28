//! The running half, against a stand-in for `nomad`: a shell script that
//! records how it was called and answers as the real one does.

use std::fs;
use std::path::Path;
use std::time::Duration;

use meridian_plugin_testkit::{scratch, stand_in, KeptLog};
use meridian_sdk::failure::Cause;
use meridian_sdk::{Artifact, ChangeAction, Data, Emitter, RunContext, Runner};
use meridian_target_nomad::{Nomad, NomadRunner};

const TMP: &str = env!("CARGO_TARGET_TMPDIR");

/// Two jobs, `db` before `web`, and an output read from web's status.
fn compiled() -> Artifact {
    let text = "apiVersion: meridian/v1\nkind: Infrastructure\nmetadata:\n  name: web\nspec:\n  target: nomad\n  resources:\n    - id: db\n      type: job\n      params:\n        Namespace: shop\n        TaskGroups: [{Name: db, Tasks: [{Name: pg, Driver: docker}]}]\n    - id: web\n      type: job\n      params:\n        TaskGroups: [{Name: web, Tasks: [{Name: nginx, Driver: docker}]}]\n      dependsOn:\n        - resource: db\n  outputs:\n    - name: deployment\n      value: ${web.LatestDeployment.Status}\n";
    Nomad
        .emit(
            &meridian_plugin_testkit::graph_from_text("web.yaml", text, "nomad"),
            &Data::new(),
        )
        .unwrap()
        .artifact
}

fn context(dir: &Path) -> RunContext {
    RunContext {
        document: "web".into(),
        work_dir: dir.join("work"),
        ..RunContext::default()
    }
}

/// A plan of one job, as `nomad job plan -json-output` prints it.
fn plan_json(diff: &str, index: u64) -> String {
    format!(
        "{{\"Annotations\":{{\"DesiredTGUpdates\":{{\"g\":{{\"Place\":{},\"DestructiveUpdate\":0}}}}}},\"Diff\":{{\"Type\":\"{diff}\"}},\"FailedTGAllocs\":null,\"JobModifyIndex\":{index}}}",
        u8::from(diff == "Added")
    )
}

/// A stand-in that appends each call to `calls`, then answers: a plan from
/// `plan-<job file>` (or "None"), a run with the exit status in
/// `run-<job file>` (or 0), a status, a restart.
fn runner(dir: &Path) -> NomadRunner {
    let d = dir.display();
    let program = stand_in(
        dir,
        "nomad",
        &format!(
            r#"echo "$@" >> "{d}/calls"
last=$(eval echo \${{$#}})
key=$(basename "$last")
case "$1 $2" in
  "job validate") echo "Job validation successful" ;;
  "job plan") if [ -f "{d}/plan-$key" ]; then cat "{d}/plan-$key"; else cat "{d}/plan-none"; fi
              grep -q Added "{d}/plan-$key" 2>/dev/null && exit 1; exit 0 ;;
  "job run") if [ -f "{d}/run-$key" ]; then . "{d}/run-$key"; fi; echo "Deployment completed successfully" ;;
  "job status") [ -f "{d}/status-fail" ] && {{ echo "no such job" >&2; exit 1; }}; echo '[{{"LatestDeployment":{{"Status":"successful"}},"Allocations":[]}}]' ;;
  "job restart") echo "Job restarted successfully!" ;;
  *) echo "unexpected $*" >&2; exit 9 ;;
esac
"#
        ),
    );
    fs::write(dir.join("plan-none"), plan_json("None", 7)).unwrap();
    NomadRunner {
        program: program.to_str().unwrap().to_owned(),
        extra_args: vec!["-address=http://nomad.test:4646".into()],
        wait_timeout: Duration::from_secs(30),
    }
}

fn calls(dir: &Path) -> Vec<String> {
    fs::read_to_string(dir.join("calls"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

const ADDR: &str = "-address=http://nomad.test:4646";

#[test]
fn a_plan_validates_and_plans_each_job_in_order_and_reads_the_diff() {
    let dir = scratch(TMP, "plan");
    let runner = runner(&dir);
    fs::write(dir.join("plan-web.json"), plan_json("Added", 0)).unwrap();

    let plan = runner
        .plan(&context(&dir), &compiled(), &KeptLog::default())
        .unwrap();

    assert_eq!(
        calls(&dir),
        [
            format!("job validate -json {ADDR} -- jobs/db.json"),
            format!("job plan -json -json-output {ADDR} -- jobs/db.json"),
            format!("job validate -json {ADDR} -- jobs/web.json"),
            format!("job plan -json -json-output {ADDR} -- jobs/web.json"),
        ]
    );
    assert_eq!(plan.changes.len(), 1);
    assert_eq!(plan.changes[0].resource, "web");
    assert_eq!(plan.changes[0].action, ChangeAction::Create);
    assert_eq!(plan.changes[0].summary, "g: place 1");
    assert!(!plan.unknown);
}

#[test]
fn an_edited_job_is_an_update_and_an_unchanged_one_is_in_sync() {
    let dir = scratch(TMP, "edited");
    let runner = runner(&dir);
    let plan = runner
        .plan(&context(&dir), &compiled(), &KeptLog::default())
        .unwrap();
    assert!(plan.in_sync());

    fs::write(dir.join("plan-db.json"), plan_json("Edited", 7)).unwrap();
    let plan = runner
        .plan(&context(&dir), &compiled(), &KeptLog::default())
        .unwrap();
    assert_eq!(plan.changes[0].action, ChangeAction::Update);
}

#[test]
fn an_apply_runs_only_what_changed_with_the_plans_check_index_and_reads_the_outputs() {
    let dir = scratch(TMP, "apply");
    let runner = runner(&dir);
    fs::write(dir.join("plan-db.json"), plan_json("Edited", 41)).unwrap();
    fs::write(dir.join("plan-web.json"), plan_json("Added", 0)).unwrap();

    let applied = runner
        .apply(&context(&dir), &compiled(), &KeptLog::default())
        .unwrap();

    let calls = calls(&dir);
    assert!(calls.contains(&format!(
        "job run -json {ADDR} -check-index=41 -- jobs/db.json"
    )));
    assert!(calls.contains(&format!(
        "job run -json {ADDR} -check-index=0 -- jobs/web.json"
    )));
    // db is registered before web is planned again.
    let run_db = calls
        .iter()
        .position(|c| c.starts_with("job run") && c.ends_with("db.json"));
    let plan_web = calls
        .iter()
        .position(|c| c.starts_with("job plan") && c.ends_with("web.json"));
    assert!(run_db < plan_web, "{calls:?}");
    assert_eq!(
        calls.last().unwrap(),
        &format!("job status -json {ADDR} -- web")
    );
    assert_eq!(
        applied
            .changes
            .iter()
            .map(|c| (c.resource.as_str(), c.action))
            .collect::<Vec<_>>(),
        [("db", ChangeAction::Update), ("web", ChangeAction::Create)]
    );
    assert_eq!(applied.outputs[0].name, "deployment");
    assert_eq!(applied.outputs[0].value.as_str(), Some("successful"));
}

#[test]
fn an_unchanged_job_is_not_run() {
    let dir = scratch(TMP, "unchanged");
    let applied = runner(&dir)
        .apply(&context(&dir), &compiled(), &KeptLog::default())
        .unwrap();
    assert!(applied.changes.is_empty());
    assert!(!calls(&dir).iter().any(|c| c.starts_with("job run")));
}

#[test]
fn the_first_failed_job_stops_the_apply_with_what_was_done() {
    let dir = scratch(TMP, "fails");
    let runner = runner(&dir);
    fs::write(dir.join("plan-db.json"), plan_json("Added", 0)).unwrap();
    fs::write(
        dir.join("run-db.json"),
        "echo 'Deployment failed' >&2; exit 2\n",
    )
    .unwrap();
    fs::write(dir.join("plan-web.json"), plan_json("Added", 0)).unwrap();

    let err = runner
        .apply(&context(&dir), &compiled(), &KeptLog::default())
        .unwrap_err();
    assert_eq!(err.exit_code, Some(2));
    assert_eq!(err.failures[0].resource, "db");
    assert!(
        err.failures[0].summary.contains("could not place"),
        "{:?}",
        err.failures
    );
    assert!(err.changes.is_empty());
    assert!(!calls(&dir).iter().any(|c| c.ends_with("web.json")));

    // A failure after the first job keeps the first in the error.
    fs::remove_file(dir.join("run-db.json")).unwrap();
    fs::write(dir.join("run-web.json"), "exit 1\n").unwrap();
    let err = runner
        .apply(&context(&dir), &compiled(), &KeptLog::default())
        .unwrap_err();
    assert_eq!(err.failures[0].resource, "web");
    assert!(err.failures[0].summary.contains("deployment failed"));
    assert_eq!(err.changes.len(), 1);
    assert_eq!(err.changes[0].resource, "db");
}

#[test]
fn a_job_that_runs_over_the_wait_timeout_fails_timed_out() {
    let dir = scratch(TMP, "timeout");
    let mut runner = runner(&dir);
    runner.wait_timeout = Duration::from_secs(1);
    fs::write(dir.join("plan-db.json"), plan_json("Added", 0)).unwrap();
    fs::write(dir.join("run-db.json"), "sleep 20\n").unwrap();

    let err = runner
        .apply(&context(&dir), &compiled(), &KeptLog::default())
        .unwrap_err();
    assert_eq!(err.failures.len(), 1);
    assert_eq!(err.failures[0].cause, Cause::TimedOut);
    assert_eq!(err.failures[0].resource, "db");
    assert!(err.msg.contains("wait-timeout"));
    // Nomad keeps the job registered, so the record has it.
    assert_eq!(err.changes.len(), 1);
    assert_eq!(err.changes[0].resource, "db");
}

#[test]
fn outputs_that_cannot_be_read_after_an_apply_keep_what_was_done() {
    let dir = scratch(TMP, "outputs-fail");
    let runner = runner(&dir);
    fs::write(dir.join("plan-db.json"), plan_json("Added", 0)).unwrap();
    fs::write(dir.join("status-fail"), "").unwrap();

    let err = runner
        .apply(&context(&dir), &compiled(), &KeptLog::default())
        .unwrap_err();
    assert_eq!(err.changes.len(), 1);
    assert_eq!(err.changes[0].resource, "db");
}

#[test]
fn a_job_refused_by_validate_names_the_job() {
    let dir = scratch(TMP, "invalid");
    let program = stand_in(
        &dir,
        "nomad",
        "echo 'Missing job task groups' >&2\nexit 1\n",
    );
    let runner = NomadRunner {
        program: program.to_str().unwrap().to_owned(),
        extra_args: Vec::new(),
        wait_timeout: Duration::from_secs(5),
    };
    let err = runner
        .plan(&context(&dir), &compiled(), &KeptLog::default())
        .unwrap_err();
    assert_eq!(err.failures[0].resource, "db");
    assert!(err.output.contains("Missing job task groups"));
}

#[test]
fn a_plan_the_plugin_cannot_read_is_a_failure_not_no_change() {
    let dir = scratch(TMP, "unreadable");
    let runner = runner(&dir);
    fs::write(
        dir.join("plan-db.json"),
        "{\"Diff\":{\"Type\":\"Sideways\"}}",
    )
    .unwrap();
    let err = runner
        .plan(&context(&dir), &compiled(), &KeptLog::default())
        .unwrap_err();
    assert!(err.msg.contains("cannot read"));
}

#[test]
fn a_restart_is_nomad_job_restart_in_the_jobs_namespace() {
    let dir = scratch(TMP, "restart");
    let runner = runner(&dir);
    let acted = runner
        .act(
            &context(&dir),
            &compiled(),
            "db",
            "restart",
            &KeptLog::default(),
        )
        .unwrap();
    assert_eq!(
        calls(&dir),
        [format!(
            "job restart -yes -on-error=fail {ADDR} -namespace=shop -- db"
        )]
    );
    assert!(acted.command.ends_with(&format!(
        "job restart -yes -on-error=fail {ADDR} -namespace=shop -- db"
    )));
    assert_eq!(
        runner.acts(),
        [meridian_sdk::ActSchema::new("job", &["restart"])]
    );
}

#[test]
fn outputs_are_read_again_from_the_last_applied_index() {
    let dir = scratch(TMP, "outputs");
    let runner = runner(&dir);
    runner
        .apply(&context(&dir), &compiled(), &KeptLog::default())
        .unwrap();
    let outputs = runner.outputs(&context(&dir)).unwrap();
    assert_eq!(outputs[0].value.as_str(), Some("successful"));
}
