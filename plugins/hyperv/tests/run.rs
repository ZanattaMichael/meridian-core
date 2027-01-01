//! The running half, against a stand-in for `pwsh` that answers `read` from
//! files the test writes and records each `apply`'s steps.
//!
//! The script itself is tested against mocked cmdlets in `script.rs`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use meridian_plugin_testkit::{graph_from_text, scratch, stand_in, KeptLog};
use meridian_sdk::failure::Cause;
use meridian_sdk::{Artifact, ChangeAction, Data, Emitter, RunContext, Runner, Value};
use meridian_target_hyperv::{Hyperv, HypervRunner};

const TMP: &str = env!("CARGO_TARGET_TMPDIR");

const LAB: &str = "    - id: lan\n      type: vmSwitch\n      params:\n        name: lab-lan\n    - id: disk\n      type: vhd\n      params:\n        path: D:\\VMs\\web.vhdx\n        sizeBytes: 40GB\n    - id: web\n      type: virtualMachine\n      params:\n        name: web-01\n        processorCount: 2\n        vhd: ${disk}\n        switch: ${lan}\n";
const OUTPUTS: &str = "  outputs:\n    - name: address\n      value: ${web.privateAddress}\n    - name: id\n      value: ${web.id}\n";

fn compiled(resources: &str, outputs: &str) -> Artifact {
    let text = format!(
        "apiVersion: meridian/v1\nkind: Infrastructure\nmetadata:\n  name: lab\nspec:\n  target: hyperv\n  resources:\n{resources}{outputs}"
    );
    Hyperv
        .emit(&graph_from_text("lab.yaml", &text, "hyperv"), &Data::new())
        .unwrap()
        .artifact
}

fn context(dir: &Path) -> RunContext {
    RunContext {
        document: "lab".into(),
        work_dir: dir.join("work"),
        ..RunContext::default()
    }
}

/// A `pwsh` that prints `read.<n>.json` on its n-th read (the last one
/// written once they run out), and on an apply keeps the steps as
/// `steps.<n>.json`, prints `apply.out` and exits with `apply.code`.
fn runner(dir: &Path) -> HypervRunner {
    let d = dir.display();
    let program = stand_in(
        dir,
        "pwsh",
        &format!(
            r#"echo "$@" >> "{d}/calls"
action=; path=
while [ $# -gt 0 ]; do
  case "$1" in
    -Action) action=$2; shift ;;
    -Path) path=$2; shift ;;
  esac
  shift
done
n=$(cat "{d}/$action.count" 2>/dev/null || echo 0); n=$((n + 1)); echo $n > "{d}/$action.count"
if [ "$action" = read ]; then
  if [ -e "{d}/read.$n.json" ]; then cp "{d}/read.$n.json" "{d}/read.last"; fi
  cat "{d}/read.last"
  exit 0
fi
cp "$path" "{d}/steps.$n.json"
cat "{d}/apply.out" 2>/dev/null
exit $(cat "{d}/apply.code" 2>/dev/null || echo 0)"#
        ),
    );
    HypervRunner {
        program: program.display().to_string(),
        args: Vec::new(),
        host: String::new(),
        address_wait: Duration::from_millis(300),
        address_poll: Duration::from_millis(20),
    }
}

fn reads(dir: &Path, readings: &[&str]) {
    for (i, r) in readings.iter().enumerate() {
        fs::write(dir.join(format!("read.{}.json", i + 1)), r).unwrap();
    }
}

fn dir(name: &str) -> PathBuf {
    scratch(TMP, name)
}

const NOTHING: &str = r#"{"objects":[{"id":"lan","exists":false},{"id":"disk","exists":false},{"id":"web","exists":false}]}"#;

fn all_there(addresses: &str, processors: i64) -> String {
    format!(
        r#"{{"objects":[
{{"id":"lan","exists":true,"hostId":"sw-1","properties":{{"switchType":"Internal","notes":"","allowManagementOS":true}}}},
{{"id":"disk","exists":true,"hostId":"D:\\VMs\\web.vhdx","properties":{{"sizeBytes":42949672960,"type":"Dynamic"}}}},
{{"id":"web","exists":true,"hostId":"vm-1","properties":{{"generation":2,"processorCount":{processors},"memoryStartupBytes":1073741824,"dynamicMemory":false,"notes":"","running":true,"vhd":["d:\\vms\\WEB.vhdx"],"switch":"LAB-LAN","secureBoot":true}},"addresses":[{addresses}]}}]}}"#
    )
    .replace('\n', "")
}

#[test]
fn a_plan_on_an_empty_host_creates_each_object_in_order() {
    let dir = dir("plan-empty");
    let runner = runner(&dir);
    reads(&dir, &[NOTHING]);
    let plan = runner
        .plan(&context(&dir), &compiled(LAB, ""), &KeptLog::default())
        .unwrap();
    let shown: Vec<String> = plan.changes.iter().map(|c| c.to_string()).collect();
    assert_eq!(
        shown,
        [
            "create lan: New-VMSwitch lab-lan",
            "create disk: New-VHD D:\\VMs\\web.vhdx",
            "create web: New-VM web-01"
        ]
    );
    assert!(!plan.unknown);
    let calls = fs::read_to_string(dir.join("calls")).unwrap();
    assert_eq!(
        calls.trim(),
        "-NoProfile -NonInteractive -File meridian-hyperv.ps1 -Action read -Path hyperv.json"
    );
    assert!(dir.join("work/meridian-hyperv.ps1").exists());
}

#[test]
fn a_host_in_step_plans_nothing_comparing_names_and_paths_without_case() {
    let dir = dir("plan-in-sync");
    let runner = runner(&dir);
    reads(&dir, &[&all_there(r#""10.0.0.5""#, 2)]);
    let plan = runner
        .plan(&context(&dir), &compiled(LAB, ""), &KeptLog::default())
        .unwrap();
    assert!(plan.in_sync(), "{:?}", plan.changes);
}

#[test]
fn a_setting_a_running_machine_cannot_change_stops_it_first() {
    let dir = dir("plan-offline");
    let runner = runner(&dir);
    reads(&dir, &[&all_there(r#""10.0.0.5""#, 4)]);
    let plan = runner
        .plan(&context(&dir), &compiled(LAB, ""), &KeptLog::default())
        .unwrap();
    assert_eq!(plan.changes.len(), 1);
    assert_eq!(plan.changes[0].action, ChangeAction::Update);
    assert_eq!(
        plan.changes[0].summary,
        "Set web-01: processorCount (stops the machine, then starts it again)"
    );
}

#[test]
fn a_new_generation_replaces_the_machine() {
    let dir = dir("plan-replace");
    let runner = runner(&dir);
    reads(
        &dir,
        &[&all_there(r#""10.0.0.5""#, 2).replace(r#""generation":2"#, r#""generation":1"#)],
    );
    let plan = runner
        .plan(&context(&dir), &compiled(LAB, ""), &KeptLog::default())
        .unwrap();
    assert_eq!(plan.changes[0].action, ChangeAction::Replace);
}

#[test]
fn a_disk_is_never_shrunk() {
    let dir = dir("plan-shrink");
    let runner = runner(&dir);
    reads(
        &dir,
        &[&all_there("", 2).replace("42949672960", "85899345920")],
    );
    let err = runner
        .plan(&context(&dir), &compiled(LAB, ""), &KeptLog::default())
        .unwrap_err();
    assert!(err.msg.contains("does not shrink a disk"));
}

#[test]
fn a_disk_the_document_only_uses_must_be_there() {
    let dir = dir("plan-used-disk");
    let runner = runner(&dir);
    reads(&dir, &[r#"{"objects":[{"id":"base","exists":false}]}"#]);
    let artifact = compiled(
        "    - id: base\n      type: vhd\n      params:\n        path: D:\\base.vhdx\n",
        "",
    );
    let err = runner
        .plan(&context(&dir), &artifact, &KeptLog::default())
        .unwrap_err();
    assert!(err.msg.contains("no sizeBytes or parentPath"));
}

#[test]
fn an_absent_object_that_is_there_is_removed_before_anything_is_made() {
    let dir = dir("plan-absent");
    let runner = runner(&dir);
    reads(
        &dir,
        &[
            r#"{"objects":[{"id":"lan","exists":false},{"id":"old","exists":true,"hostId":"vm-0"}]}"#,
        ],
    );
    let artifact = compiled(
        "    - id: lan\n      type: vmSwitch\n    - id: old\n      type: virtualMachine\n      state: absent\n",
        "",
    );
    let plan = runner
        .plan(&context(&dir), &artifact, &KeptLog::default())
        .unwrap();
    let shown: Vec<String> = plan.changes.iter().map(|c| c.to_string()).collect();
    assert_eq!(
        shown,
        ["delete old: Remove-VM old", "create lan: New-VMSwitch lan"]
    );
}

#[test]
fn an_apply_hands_the_script_its_steps_waits_for_an_address_and_reports_outputs() {
    let dir = dir("apply");
    let runner = runner(&dir);
    // Made, then booting with only a link-local address, then up.
    reads(
        &dir,
        &[
            NOTHING,
            &all_there(r#""fe80::1""#, 2),
            &all_there(r#""fe80::1","10.0.0.5""#, 2),
        ],
    );
    fs::write(
        dir.join("apply.out"),
        "{\"done\":\"lan\",\"did\":\"New-VMSwitch lab-lan\"}\n{\"done\":\"disk\"}\n{\"done\":\"web\"}\n",
    )
    .unwrap();
    let log = KeptLog::default();
    let applied = runner
        .apply(&context(&dir), &compiled(LAB, OUTPUTS), &log)
        .unwrap();
    assert_eq!(applied.changes.len(), 3);
    let outputs: Vec<(String, Value)> = applied
        .outputs
        .iter()
        .map(|o| (o.name.clone(), o.value.clone()))
        .collect();
    assert_eq!(
        outputs,
        [
            ("address".to_owned(), Value::String("10.0.0.5".into())),
            ("id".to_owned(), Value::String("vm-1".into()))
        ]
    );
    let steps = fs::read_to_string(dir.join("steps.1.json")).unwrap();
    assert!(steps.contains("\"op\": \"create\""), "{steps}");
    assert!(steps.contains("\"sizeBytes\": 42949672960"), "{steps}");
    assert!(log
        .text()
        .iter()
        .any(|l| l.contains("waiting for an address from web")));
    assert!(
        log.text().iter().any(|l| l == "lan: New-VMSwitch lab-lan"),
        "{:?}",
        log.text()
    );
}

#[test]
fn a_machine_that_never_reports_an_address_fails_as_timed_out() {
    let dir = dir("apply-timeout");
    let runner = runner(&dir);
    reads(&dir, &[NOTHING, &all_there("", 2)]);
    fs::write(
        dir.join("apply.out"),
        "{\"done\":\"lan\"}\n{\"done\":\"disk\"}\n{\"done\":\"web\"}\n",
    )
    .unwrap();
    let err = runner
        .apply(&context(&dir), &compiled(LAB, OUTPUTS), &KeptLog::default())
        .unwrap_err();
    assert_eq!(err.failures.len(), 1);
    assert_eq!(err.failures[0].cause, Cause::TimedOut);
    assert_eq!(err.failures[0].resource, "web");
    assert_eq!(err.changes.len(), 3, "what was made is still reported");
}

#[test]
fn a_rerun_after_a_timeout_finds_the_machine_and_waits_again_without_making_it() {
    let dir = dir("apply-rerun");
    let runner = runner(&dir);
    reads(&dir, &[&all_there("", 2), &all_there(r#""10.0.0.9""#, 2)]);
    let applied = runner
        .apply(&context(&dir), &compiled(LAB, OUTPUTS), &KeptLog::default())
        .unwrap();
    assert!(applied.changes.is_empty());
    assert_eq!(applied.outputs[0].value, Value::String("10.0.0.9".into()));
    assert!(
        !dir.join("steps.1.json").exists(),
        "nothing was handed to apply"
    );
}

#[test]
fn a_machine_that_is_not_waited_for_is_not_looked_at_again() {
    let dir = dir("apply-no-wait");
    let runner = runner(&dir);
    reads(
        &dir,
        &[
            r#"{"objects":[{"id":"web","exists":false}]}"#,
            r#"{"objects":[{"id":"web","exists":true,"hostId":"vm-2","properties":{}}]}"#,
        ],
    );
    fs::write(dir.join("apply.out"), "{\"done\":\"web\"}\n").unwrap();
    let artifact = compiled(
        "    - id: web\n      type: virtualMachine\n      params:\n        switch: lab\n        waitForAddress: false\n",
        "  outputs:\n    - name: id\n      value: ${web.id}\n",
    );
    let applied = runner
        .apply(&context(&dir), &artifact, &KeptLog::default())
        .unwrap();
    assert_eq!(applied.outputs[0].value, Value::String("vm-2".into()));
    assert_eq!(
        fs::read_to_string(dir.join("read.count")).unwrap().trim(),
        "2"
    );
}

#[test]
fn a_failed_step_is_reported_on_its_resource_with_what_was_done_before_it() {
    let dir = dir("apply-fails");
    let runner = runner(&dir);
    reads(&dir, &[NOTHING]);
    fs::write(
        dir.join("apply.out"),
        "{\"done\":\"lan\"}\n{\"failed\":\"disk\",\"message\":\"The system cannot find the path specified.\"}\n",
    )
    .unwrap();
    fs::write(dir.join("apply.code"), "1").unwrap();
    let err = runner
        .apply(&context(&dir), &compiled(LAB, ""), &KeptLog::default())
        .unwrap_err();
    assert_eq!(err.changes.len(), 1);
    assert_eq!(err.changes[0].resource, "lan");
    assert_eq!(err.failures[0].resource, "disk");
    assert_eq!(err.failures[0].cause, Cause::ResourceFailed);
    assert_eq!(err.failures[0].endpoint, "this machine");
}

#[test]
fn destroy_removes_what_the_document_makes_last_first_and_keeps_a_used_disk() {
    let dir = dir("destroy");
    let runner = runner(&dir);
    let resources = format!(
        "{LAB}    - id: base\n      type: vhd\n      params:\n        path: D:\\base.vhdx\n"
    );
    let there = all_there("", 2);
    let reading = format!(
        r#"{},{{"id":"base","exists":true,"hostId":"D:\\base.vhdx","properties":{{}}}}]}}"#,
        &there[..there.len() - 2]
    );
    reads(&dir, &[&reading]);
    let plan = runner
        .plan_destroy(
            &context(&dir),
            &compiled(&resources, ""),
            &KeptLog::default(),
        )
        .unwrap();
    let shown: Vec<String> = plan.changes.iter().map(|c| c.to_string()).collect();
    assert_eq!(
        shown,
        [
            "delete web: Remove-VM web-01",
            "delete disk: Remove-Item D:\\VMs\\web.vhdx",
            "delete lan: Remove-VMSwitch lab-lan"
        ]
    );
    fs::write(
        dir.join("apply.out"),
        "{\"done\":\"web\"}\n{\"done\":\"disk\"}\n{\"done\":\"lan\"}\n",
    )
    .unwrap();
    let removed = runner
        .destroy(
            &context(&dir),
            &compiled(&resources, ""),
            &KeptLog::default(),
        )
        .unwrap();
    assert_eq!(removed.len(), 3);
    assert!(fs::read_to_string(dir.join("steps.1.json"))
        .unwrap()
        .contains("\"op\": \"delete\""));
}

#[test]
fn a_remote_host_is_named_to_the_script_and_checked_first() {
    let dir = dir("remote");
    let mut runner = runner(&dir);
    runner.host = "hv-01.lab.example".into();
    reads(&dir, &[NOTHING]);
    runner
        .plan(&context(&dir), &compiled(LAB, ""), &KeptLog::default())
        .unwrap();
    let calls = fs::read_to_string(dir.join("calls")).unwrap();
    assert!(
        calls.trim().ends_with("-ComputerName hv-01.lab.example"),
        "{calls}"
    );

    runner.host = "-Command evil".into();
    let err = runner
        .plan(&context(&dir), &compiled(LAB, ""), &KeptLog::default())
        .unwrap_err();
    assert!(err.msg.contains("MERIDIAN_HYPERV_HOST"));
}

#[test]
fn outputs_are_read_again_without_applying() {
    let dir = dir("outputs");
    let runner = runner(&dir);
    reads(&dir, &[&all_there(r#""10.0.0.5""#, 2)]);
    let artifact = compiled(LAB, OUTPUTS);
    meridian_sdk::tool::write_artifact(&context(&dir).work_dir, &artifact).unwrap();
    let outputs = runner.outputs(&context(&dir)).unwrap();
    assert_eq!(outputs[0].value, Value::String("10.0.0.5".into()));
}

const ADAPTERS: &str = "    - id: lan\n      type: vmSwitch\n    - id: other\n      type: vmSwitch\n    - id: web\n      type: virtualMachine\n      params:\n        switch: ${lan}\n    - id: nic\n      type: vmNetworkAdapter\n      params:\n        vm: ${web}\n        switch: ${other}\n    - id: baseline\n      type: vmCheckpoint\n      params:\n        vm: ${web}\n        name: before-patch\n";

const NONE_THERE: &str = r#"{"objects":[{"id":"lan","exists":false},{"id":"other","exists":false},{"id":"web","exists":false},{"id":"nic","exists":false},{"id":"baseline","exists":false}]}"#;

/// Every object of [`ADAPTERS`] on the host, with the machine on `lan` and
/// the second adapter on `other`.
fn adapters_there() -> String {
    r#"{"objects":[
{"id":"lan","exists":true,"hostId":"sw-1","properties":{"switchType":"Internal","notes":"","allowManagementOS":true}},
{"id":"other","exists":true,"hostId":"sw-2","properties":{"switchType":"Internal","notes":"","allowManagementOS":true}},
{"id":"web","exists":true,"hostId":"vm-1","properties":{"generation":2,"running":true,"switch":"lan"}},
{"id":"nic","exists":true,"hostId":"adapter-2","properties":{"switch":"other"}},
{"id":"baseline","exists":true,"hostId":"cp-1","properties":{}}]}"#
        .replace('\n', "")
}

#[test]
fn an_adapter_and_a_checkpoint_are_made_after_their_machine() {
    let dir = dir("plan-adapter");
    let runner = runner(&dir);
    reads(&dir, &[NONE_THERE]);
    let plan = runner
        .plan(&context(&dir), &compiled(ADAPTERS, ""), &KeptLog::default())
        .unwrap();
    let shown: Vec<String> = plan.changes.iter().map(|c| c.to_string()).collect();
    assert_eq!(
        shown,
        [
            "create lan: New-VMSwitch lan",
            "create other: New-VMSwitch other",
            "create web: New-VM web",
            "create nic: Add-VMNetworkAdapter web/nic",
            "create baseline: Checkpoint-VM web/before-patch"
        ]
    );
}

#[test]
fn a_host_holding_the_adapter_and_the_checkpoint_is_in_step() {
    let dir = dir("plan-adapter-in-sync");
    let runner = runner(&dir);
    reads(&dir, &[&adapters_there()]);
    let plan = runner
        .plan(&context(&dir), &compiled(ADAPTERS, ""), &KeptLog::default())
        .unwrap();
    assert!(plan.in_sync(), "{:?}", plan.changes);
}

#[test]
fn an_adapters_switch_is_moved_and_a_checkpoint_is_never_changed() {
    let dir = dir("plan-adapter-move");
    let runner = runner(&dir);
    reads(
        &dir,
        &[&adapters_there().replace(r#""switch":"other""#, r#""switch":"lan""#)],
    );
    let plan = runner
        .plan(&context(&dir), &compiled(ADAPTERS, ""), &KeptLog::default())
        .unwrap();
    let shown: Vec<String> = plan.changes.iter().map(|c| c.to_string()).collect();
    assert_eq!(shown, ["update nic: Set-VMNetworkAdapter web/nic: switch"]);
}

/// A document that asks for one fixed MAC address on a second adapter.
const ADAPTER_FIXED_MAC: &str = "    - id: lan\n      type: vmSwitch\n    - id: web\n      type: virtualMachine\n      params:\n        switch: ${lan}\n    - id: nic\n      type: vmNetworkAdapter\n      params:\n        vm: ${web}\n        macAddress: 00-15-5D-01-02-03\n";

/// Every object of [`ADAPTER_FIXED_MAC`] on the host, the adapter holding the
/// address the document names, given by Hyper-V (`dynamic`) or by the host.
fn fixed_mac_there(dynamic: bool) -> String {
    format!(
        r#"{{"objects":[
{{"id":"lan","exists":true,"hostId":"sw-1","properties":{{"switchType":"Internal","notes":"","allowManagementOS":true}}}},
{{"id":"web","exists":true,"hostId":"vm-1","properties":{{"generation":2,"running":true,"switch":"lan"}}}},
{{"id":"nic","exists":true,"hostId":"adapter-2","properties":{{"macAddress":"00155D010203","dynamicMacAddress":{dynamic}}}}}]}}"#
    )
    .replace('\n', "")
}

#[test]
fn a_dynamic_mac_address_is_pinned_even_when_it_is_the_one_the_document_names() {
    let dir = dir("plan-adapter-dynamic-mac");
    let runner = runner(&dir);
    reads(&dir, &[&fixed_mac_there(true)]);
    let plan = runner
        .plan(
            &context(&dir),
            &compiled(ADAPTER_FIXED_MAC, ""),
            &KeptLog::default(),
        )
        .unwrap();
    let shown: Vec<String> = plan.changes.iter().map(|c| c.to_string()).collect();
    assert_eq!(
        shown,
        ["update nic: Set-VMNetworkAdapter web/nic: macAddress"]
    );
}

#[test]
fn an_adapter_holding_the_mac_address_the_document_asks_for_is_in_step() {
    let dir = dir("plan-adapter-fixed-mac");
    let runner = runner(&dir);
    reads(&dir, &[&fixed_mac_there(false)]);
    let plan = runner
        .plan(
            &context(&dir),
            &compiled(ADAPTER_FIXED_MAC, ""),
            &KeptLog::default(),
        )
        .unwrap();
    assert!(plan.in_sync(), "{:?}", plan.changes);
}

#[test]
fn destroy_removes_a_checkpoint_then_an_adapter_then_the_machine() {
    let dir = dir("destroy-adapter");
    let runner = runner(&dir);
    reads(&dir, &[&adapters_there()]);
    let plan = runner
        .plan_destroy(&context(&dir), &compiled(ADAPTERS, ""), &KeptLog::default())
        .unwrap();
    let shown: Vec<String> = plan.changes.iter().map(|c| c.to_string()).collect();
    assert_eq!(
        shown,
        [
            "delete baseline: Remove-VMSnapshot web/before-patch",
            "delete nic: Remove-VMNetworkAdapter web/nic",
            "delete web: Remove-VM web",
            "delete other: Remove-VMSwitch other",
            "delete lan: Remove-VMSwitch lan"
        ]
    );
}
