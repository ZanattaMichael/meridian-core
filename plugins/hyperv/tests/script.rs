//! The runner and the real `meridian-hyperv.ps1` together, under a real
//! PowerShell 7, with Hyper-V's cmdlets replaced by the functions in
//! `tests/script/Mock-HyperV.ps1`. It proves the script's half of the
//! contract (what `read` prints, what each step calls) without a Hyper-V
//! host, on any machine with `pwsh`.
//!
//! Runs when `MERIDIAN_TEST_PWSH` names the PowerShell program (`pwsh`), as
//! `.github/workflows/hyperv.yml` sets it; skipped otherwise.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use meridian_plugin_testkit::{graph_from_text, scratch, KeptLog};
use meridian_sdk::{Artifact, Data, Emitter, RunContext, Runner, Value};
use meridian_target_hyperv::{Hyperv, HypervRunner};

const TMP: &str = env!("CARGO_TARGET_TMPDIR");

fn pwsh() -> Option<String> {
    std::env::var("MERIDIAN_TEST_PWSH")
        .ok()
        .filter(|p| !p.is_empty())
}

fn compiled(resources: &str, outputs: &str) -> Artifact {
    let text = format!(
        "apiVersion: meridian/v1\nkind: Infrastructure\nmetadata:\n  name: lab\nspec:\n  target: hyperv\n  resources:\n{resources}{outputs}"
    );
    Hyperv
        .emit(&graph_from_text("lab.yaml", &text, "hyperv"), &Data::new())
        .unwrap()
        .artifact
}

/// A mocked host holding the given state, and a runner aimed at it.
fn host(name: &str, pwsh: &str, state: &str) -> (PathBuf, HypervRunner, RunContext) {
    let dir = scratch(TMP, name);
    let state_path = dir.join("host.json");
    fs::write(&state_path, state).unwrap();
    let driver = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/script/Invoke-WithMocks.ps1");
    let runner = HypervRunner {
        program: pwsh.to_owned(),
        args: vec![
            "-NoProfile".into(),
            "-File".into(),
            driver.display().to_string(),
            state_path.display().to_string(),
        ],
        host: String::new(),
        address_wait: Duration::from_secs(20),
        address_poll: Duration::from_millis(200),
    };
    let context = RunContext {
        document: "lab".into(),
        work_dir: dir.join("work"),
        ..RunContext::default()
    };
    (state_path, runner, context)
}

fn calls(state: &Path) -> Vec<String> {
    let value = meridian_sdk::decode_value(&fs::read(state).unwrap()).unwrap();
    value.as_map().unwrap()["calls"]
        .as_list()
        .unwrap_or_default()
        .iter()
        .map(|c| c.as_str().unwrap().to_owned())
        .collect()
}

const EMPTY: &str = r#"{"switches":[],"vhds":[{"Path":"D:\\Templates\\base.vhdx","Size":21474836480,"VhdType":"Dynamic","ParentPath":""}],"vms":[],"netAdapters":[{"Name":"Ethernet","InterfaceDescription":"Intel(R) Ethernet"}],"calls":[]}"#;

const LAB: &str = "    - id: lan\n      type: vmSwitch\n      params:\n        name: lab-lan\n    - id: base\n      type: vhd\n      params:\n        path: D:\\Templates\\base.vhdx\n    - id: disk\n      type: vhd\n      params:\n        path: D:\\VMs\\web.vhdx\n        parentPath: ${base}\n    - id: web\n      type: virtualMachine\n      params:\n        name: web-01\n        processorCount: 2\n        memoryStartupBytes: 2GB\n        secureBoot: false\n        notes: lab\n        vhd: ${disk}\n        switch: ${lan}\n";
const OUTPUTS: &str = "  outputs:\n    - name: address\n      value: ${web.privateAddress}\n";

#[test]
fn an_empty_host_is_planned_applied_waited_for_and_then_in_step() {
    let Some(pwsh) = pwsh() else { return };
    let (state, runner, context) = host("script-lifecycle", &pwsh, EMPTY);
    let artifact = compiled(LAB, OUTPUTS);
    let log = KeptLog::default();

    let plan = runner.plan(&context, &artifact, &log).unwrap();
    let shown: Vec<String> = plan.changes.iter().map(|c| c.to_string()).collect();
    assert_eq!(
        shown,
        [
            "create lan: New-VMSwitch lab-lan",
            "create disk: New-VHD D:\\VMs\\web.vhdx",
            "create web: New-VM web-01"
        ],
        "{:?}",
        log.text()
    );
    assert!(calls(&state).is_empty(), "a plan changes nothing");

    let applied = runner.apply(&context, &artifact, &log).unwrap();
    assert_eq!(applied.changes.len(), 3, "{:?}", log.text());
    assert_eq!(
        applied.outputs[0].value,
        Value::String("192.168.50.10".into())
    );
    assert_eq!(
        calls(&state),
        [
            "New-VMSwitch lab-lan Internal",
            "New-VHD D:\\VMs\\web.vhdx Differencing 21474836480",
            "New-VM web-01 gen2 2147483648",
            "Set-VM web-01 Notes,ProcessorCount",
            "Set-VMFirmware web-01 Off",
            "Start-VM web-01"
        ]
    );

    let again = runner.plan(&context, &artifact, &log).unwrap();
    assert!(again.in_sync(), "{:?}", again.changes);
}

#[test]
fn a_change_a_running_machine_cannot_take_stops_and_starts_it() {
    let Some(pwsh) = pwsh() else { return };
    let (state, runner, context) = host("script-offline", &pwsh, EMPTY);
    runner
        .apply(&context, &compiled(LAB, ""), &KeptLog::default())
        .unwrap();
    let more = LAB.replace("processorCount: 2", "processorCount: 4");
    let applied = runner
        .apply(&context, &compiled(&more, ""), &KeptLog::default())
        .unwrap();
    assert_eq!(applied.changes.len(), 1);
    let calls = calls(&state);
    assert_eq!(
        calls[calls.len() - 3..],
        [
            "Stop-VM web-01",
            "Set-VM web-01 ProcessorCount",
            "Start-VM web-01"
        ]
    );
}

#[test]
fn a_switch_moves_a_machine_and_a_disk_grows() {
    let Some(pwsh) = pwsh() else { return };
    let (state, runner, context) = host("script-update", &pwsh, EMPTY);
    let doc = |size: &str, switch: &str| {
        format!(
            "    - id: data\n      type: vhd\n      params:\n        path: D:\\VMs\\data.vhdx\n        sizeBytes: {size}\n    - id: lab\n      type: vmSwitch\n    - id: other\n      type: vmSwitch\n      params:\n        switchType: Private\n    - id: web\n      type: virtualMachine\n      params:\n        running: false\n        switch: ${{{switch}}}\n"
        )
    };
    runner
        .apply(
            &context,
            &compiled(&doc("10GB", "lab"), ""),
            &KeptLog::default(),
        )
        .unwrap();
    let moved = compiled(&doc("20GB", "other"), "");
    let plan = runner.plan(&context, &moved, &KeptLog::default()).unwrap();
    let shown: Vec<String> = plan.changes.iter().map(|c| c.to_string()).collect();
    assert_eq!(
        shown,
        [
            "update data: Resize-VHD D:\\VMs\\data.vhdx: sizeBytes",
            "update web: Set web: switch"
        ]
    );
    runner.apply(&context, &moved, &KeptLog::default()).unwrap();
    let calls = calls(&state);
    assert!(
        calls.contains(&"Resize-VHD D:\\VMs\\data.vhdx 21474836480".to_owned()),
        "{calls:?}"
    );
    assert!(
        calls.contains(&"Connect-VMNetworkAdapter web other".to_owned()),
        "{calls:?}"
    );
    assert!(
        !calls.contains(&"Start-VM web".to_owned()),
        "a machine that should be off stays off"
    );
}

#[test]
fn destroy_turns_the_machine_off_and_removes_what_was_made_but_not_the_template() {
    let Some(pwsh) = pwsh() else { return };
    let (state, runner, context) = host("script-destroy", &pwsh, EMPTY);
    let artifact = compiled(LAB, "");
    runner
        .apply(&context, &artifact, &KeptLog::default())
        .unwrap();
    let removed = runner
        .destroy(&context, &artifact, &KeptLog::default())
        .unwrap();
    assert_eq!(removed.len(), 3);
    let calls = calls(&state);
    assert_eq!(
        calls[calls.len() - 4..],
        [
            "Stop-VM web-01 -TurnOff",
            "Remove-VM web-01",
            "Remove-Item D:\\VMs\\web.vhdx",
            "Remove-VMSwitch lab-lan"
        ]
    );
    let host = fs::read_to_string(&state).unwrap();
    assert!(host.contains("base.vhdx"), "the template stays: {host}");
    assert!(runner
        .plan_destroy(&context, &artifact, &KeptLog::default())
        .unwrap()
        .changes
        .is_empty());
}

#[test]
fn a_cmdlet_that_fails_is_reported_on_its_resource() {
    let Some(pwsh) = pwsh() else { return };
    let (_, runner, context) = host("script-fails", &pwsh, EMPTY);
    // An External switch on an adapter the host does not have.
    let doc = "    - id: lan\n      type: vmSwitch\n    - id: wan\n      type: vmSwitch\n      params:\n        switchType: External\n        netAdapterName: Wi-Fi\n";
    let err = runner
        .apply(&context, &compiled(doc, ""), &KeptLog::default())
        .unwrap_err();
    assert_eq!(err.changes.len(), 1, "{err:?}");
    assert_eq!(err.failures[0].resource, "wan");
    assert!(
        err.failures[0]
            .summary
            .contains("no network adapter 'Wi-Fi'"),
        "{err:?}"
    );
}

#[test]
fn an_adapter_and_a_checkpoint_are_made_read_and_removed() {
    let Some(pwsh) = pwsh() else { return };
    let (state, runner, context) = host("script-adapter", &pwsh, EMPTY);
    let doc = "    - id: lan\n      type: vmSwitch\n    - id: other\n      type: vmSwitch\n      params:\n        switchType: Private\n    - id: web\n      type: virtualMachine\n      params:\n        name: web-01\n        running: false\n        switch: ${lan}\n    - id: nic\n      type: vmNetworkAdapter\n      params:\n        vm: ${web}\n        name: second\n        switch: ${other}\n        macAddress: 00-15-5d-01-02-03\n    - id: baseline\n      type: vmCheckpoint\n      params:\n        vm: ${web}\n        name: baseline\n";
    let artifact = compiled(doc, "");

    let plan = runner
        .plan(&context, &artifact, &KeptLog::default())
        .unwrap();
    let shown: Vec<String> = plan.changes.iter().map(|c| c.to_string()).collect();
    assert_eq!(
        shown.last().map(String::as_str),
        Some("create baseline: Checkpoint-VM web-01/baseline")
    );
    assert!(calls(&state).is_empty(), "a plan changes nothing");

    let applied = runner
        .apply(&context, &artifact, &KeptLog::default())
        .unwrap();
    assert_eq!(applied.changes.len(), 5);
    let made = calls(&state);
    assert!(
        made.contains(&"Add-VMNetworkAdapter web-01 second other 00155D010203".to_owned()),
        "{made:?}"
    );
    assert!(
        made.contains(&"Checkpoint-VM web-01 baseline".to_owned()),
        "{made:?}"
    );

    let again = runner
        .plan(&context, &artifact, &KeptLog::default())
        .unwrap();
    assert!(again.in_sync(), "{:?}", again.changes);

    runner
        .destroy(&context, &artifact, &KeptLog::default())
        .unwrap();
    let removed = calls(&state);
    assert_eq!(
        removed[removed.len() - 5..],
        [
            "Remove-VMSnapshot web-01 baseline",
            "Remove-VMNetworkAdapter web-01 second",
            "Remove-VM web-01",
            "Remove-VMSwitch other",
            "Remove-VMSwitch lan"
        ]
    );
}

#[test]
fn an_adapters_switch_move_names_the_cmdlet_that_ran() {
    let Some(pwsh) = pwsh() else { return };
    let (_, runner, context) = host("script-adapter-move", &pwsh, EMPTY);
    let doc = |switch: &str| {
        format!(
            "    - id: lan\n      type: vmSwitch\n    - id: other\n      type: vmSwitch\n      params:\n        switchType: Private\n    - id: web\n      type: virtualMachine\n      params:\n        name: web-01\n        running: false\n        switch: ${{lan}}\n    - id: nic\n      type: vmNetworkAdapter\n      params:\n        vm: ${{web}}\n        name: second\n        switch: ${{{switch}}}\n"
        )
    };
    runner
        .apply(&context, &compiled(&doc("lan"), ""), &KeptLog::default())
        .unwrap();
    let log = KeptLog::default();
    let applied = runner
        .apply(&context, &compiled(&doc("other"), ""), &log)
        .unwrap();
    assert_eq!(applied.changes.len(), 1, "{:?}", log.text());
    let said = log.text().join("\n");
    assert!(
        said.contains("nic: Connect-VMNetworkAdapter second"),
        "{said}"
    );
    assert!(!said.contains("nic: Set-VMNetworkAdapter"), "{said}");
}

#[test]
fn two_machines_with_the_name_on_the_host_fail_the_read() {
    let Some(pwsh) = pwsh() else { return };
    let twice = EMPTY.replace(
        r#""vms":[]"#,
        r#""vms":[{"Name":"web","Id":"a","Generation":2,"ProcessorCount":1,"MemoryStartup":1,"DynamicMemoryEnabled":false,"Notes":"","State":"Off","SecureBoot":"On","Disks":[],"Adapters":[]},{"Name":"web","Id":"b","Generation":2,"ProcessorCount":1,"MemoryStartup":1,"DynamicMemoryEnabled":false,"Notes":"","State":"Off","SecureBoot":"On","Disks":[],"Adapters":[]}]"#,
    );
    let (_, runner, context) = host("script-twice", &pwsh, &twice);
    let doc = "    - id: web\n      type: virtualMachine\n";
    let err = runner
        .plan(&context, &compiled(doc, ""), &KeptLog::default())
        .unwrap_err();
    assert_eq!(err.failures[0].resource, "web");
    assert!(
        err.failures[0]
            .summary
            .contains("there are 2 of machine 'web'"),
        "{err:?}"
    );
}
