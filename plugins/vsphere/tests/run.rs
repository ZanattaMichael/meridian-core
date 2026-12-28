//! The running half, against a stand-in for `tofu`: how the vCenter login
//! reaches the tool. Everything else is the `opentofu` runner's, tested
//! there.

use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use meridian_plugin_testkit::{
    artifact, cloud_credential, cloud_env, nothing_under_holds, record_cloud_env, scratch,
    stand_in, KeptLog,
};
use meridian_sdk::{Artifact, RunContext, Runner};
use meridian_target_opentofu::OpenTofuRunner;
use meridian_target_vsphere::VSphereRunner;

const TMP: &str = env!("CARGO_TARGET_TMPDIR");

/// One test at a time, so no other thread holds a stand-in open for writing
/// as it is executed ("text file busy").
fn alone() -> MutexGuard<'static, ()> {
    static ALONE: Mutex<()> = Mutex::new(());
    ALONE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn compiled() -> Artifact {
    artifact(&[("main.tofu.json", "{}\n")])
}

const ANSWERS: &str = r#"init) echo ok ;;
plan) echo '{"@level":"info","@message":"Plan: 0 to add, 0 to change, 0 to destroy.","type":"change_summary"}' ;;
show) echo '{"resource_changes":[]}' ;;"#;

fn runner(dir: &Path) -> OpenTofuRunner {
    let program = stand_in(
        dir,
        "tofu",
        &format!(
            "{}case \"$1\" in\n{ANSWERS}\nesac",
            record_cloud_env(dir, "$1")
        ),
    );
    OpenTofuRunner {
        program: program.to_str().unwrap().to_owned(),
        ..VSphereRunner::from_env()
    }
}

#[test]
fn the_login_reaches_every_call_in_the_providers_variables_and_nowhere_else() {
    let _alone = alone();
    let dir = scratch(TMP, "vcenter-login");
    let runner = runner(&dir);
    let context = RunContext {
        document: "lab".into(),
        work_dir: dir.join("work"),
        credential: Some(cloud_credential(
            "usernamePassword",
            &[("user", "meridian"), ("domain", "vsphere.local")],
            &[("password", "vc-pass-7Qz")],
        )),
        ..RunContext::default()
    };
    let log = KeptLog::default();
    runner.plan(&context, &compiled(), &log).unwrap();
    for call in ["init", "plan", "show"] {
        assert_eq!(
            cloud_env(&dir, call),
            [
                "VSPHERE_PASSWORD=vc-pass-7Qz",
                "VSPHERE_USER=meridian@vsphere.local",
            ],
            "{call}"
        );
    }
    assert!(!log.text().iter().any(|l| l.contains("7Qz")));
    nothing_under_holds(&dir.join("work"), "7Qz");
}

#[test]
fn a_cloud_credential_is_refused_before_the_tool_runs() {
    let _alone = alone();
    let dir = scratch(TMP, "vcenter-cloud");
    let runner = runner(&dir);
    let context = RunContext {
        document: "lab".into(),
        work_dir: dir.join("work"),
        credential: Some(cloud_credential("aws", &[("profile", "prod")], &[])),
        ..RunContext::default()
    };
    let err = runner
        .plan(&context, &compiled(), &KeptLog::default())
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("as a usernamePassword credential, not aws"),
        "{err}"
    );
    assert!(!dir.join("cloud-env.init").exists());
}
