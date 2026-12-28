//! The plugin against a real Nomad agent.
//!
//! These tests do nothing unless `MERIDIAN_TEST_REAL_NOMAD=1`. They need
//! `nomad` on `PATH` (or `MERIDIAN_NOMAD`) and an agent at `NOMAD_ADDR` with
//! the `raw_exec` driver enabled, such as `nomad agent -dev` with
//! `plugin "raw_exec" { config { enabled = true } }`. CI runs it in
//! `.github/workflows/nomad.yml`. They register, restart and purge jobs named
//! `meridian-real-*`.

// Left out on Windows: the workflow that starts an agent is a Linux job.
#![cfg(unix)]

use std::path::Path;
use std::process::Command;

use meridian_plugin_testkit::{graph_from_text, scratch, KeptLog};
use meridian_sdk::notify::take_meridian_run;
use meridian_sdk::{Artifact, ChangeAction, Data, Emitter, RunContext, Runner};
use meridian_target_nomad::{Nomad, NomadRunner};

const TMP: &str = env!("CARGO_TARGET_TMPDIR");

fn wanted() -> bool {
    let run = std::env::var("MERIDIAN_TEST_REAL_NOMAD").is_ok_and(|v| v == "1");
    if !run {
        eprintln!("skipped: set MERIDIAN_TEST_REAL_NOMAD=1 to run this against a real Nomad agent");
    }
    run
}

/// A long-running service and a batch job after it that restarts it.
fn document(message: &str) -> String {
    format!(
        "apiVersion: meridian/v1
kind: Infrastructure
metadata:
  name: real
spec:
  target: nomad
  resources:
    - id: svc
      type: job
      params:
        ID: meridian-real-svc
        Datacenters: [dc1]
        Type: service
        TaskGroups:
          - Name: svc
            Update: {{MinHealthyTime: 1000000000}}
            Tasks:
              - Name: sleep
                Driver: raw_exec
                Config: {{command: /bin/sleep, args: [\"3600\"]}}
    - id: once
      type: job
      params:
        ID: meridian-real-once
        Datacenters: [dc1]
        Type: batch
        TaskGroups:
          - Name: once
            Tasks:
              - Name: echo
                Driver: raw_exec
                Config: {{command: /bin/echo, args: [\"{message}\"]}}
      dependsOn:
        - resource: svc
      notifies:
        - resource: svc
          action: restart
  outputs:
    - name: svc_deployment
      value: ${{svc.LatestDeployment.Status}}
"
    )
}

fn compiled(message: &str, runner: &NomadRunner) -> Artifact {
    let mut graph = graph_from_text("real.yaml", &document(message), "nomad");
    let (taken, _) = take_meridian_run(&mut graph, &runner.acts());
    assert_eq!(taken.len(), 1);
    Nomad.emit(&graph, &Data::new()).unwrap().artifact
}

fn context(dir: &Path) -> RunContext {
    RunContext {
        document: "real".into(),
        work_dir: dir.join("work"),
        ..RunContext::default()
    }
}

fn purge(runner: &NomadRunner) {
    for job in ["meridian-real-once", "meridian-real-svc"] {
        let _ = Command::new(&runner.program)
            .args(["job", "stop", "-purge", "-yes", job])
            .output();
    }
}

#[test]
#[ignore]
fn jobs_are_registered_in_order_waited_for_planned_in_sync_and_restarted() {
    if !wanted() {
        return;
    }
    let dir = scratch(TMP, "real");
    let runner = NomadRunner::from_env();
    purge(&runner);
    let log = KeptLog::default();

    let first = compiled("hello", &runner);
    let plan = runner.plan(&context(&dir), &first, &log).unwrap();
    assert_eq!(
        plan.changes
            .iter()
            .map(|c| (c.resource.as_str(), c.action))
            .collect::<Vec<_>>(),
        [
            ("svc", ChangeAction::Create),
            ("once", ChangeAction::Create)
        ]
    );

    let applied = runner.apply(&context(&dir), &first, &log).unwrap();
    assert_eq!(applied.changes.len(), 2);
    // `nomad job run` waited for the service's deployment.
    assert_eq!(applied.outputs[0].name, "svc_deployment");
    assert_eq!(applied.outputs[0].value.as_str(), Some("successful"));

    let again = runner.plan(&context(&dir), &first, &log).unwrap();
    assert!(again.in_sync(), "{:?}", again.changes);

    let outputs = runner.outputs(&context(&dir)).unwrap();
    assert_eq!(outputs[0].value.as_str(), Some("successful"));

    // A changed batch job is an update, and the notify it carries restarts
    // the service in place.
    let second = compiled("hello again", &runner);
    let plan = runner.plan(&context(&dir), &second, &log).unwrap();
    assert_eq!(plan.changes.len(), 1);
    assert_eq!(plan.changes[0].resource, "once");
    assert_eq!(plan.changes[0].action, ChangeAction::Update);
    runner.apply(&context(&dir), &second, &log).unwrap();
    let acted = runner
        .act(&context(&dir), &second, "svc", "restart", &log)
        .unwrap();
    assert!(
        acted
            .command
            .ends_with("job restart -yes -on-error=fail -- meridian-real-svc"),
        "{}",
        acted.command
    );

    purge(&runner);
}
