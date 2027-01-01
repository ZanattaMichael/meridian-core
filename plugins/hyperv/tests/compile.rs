//! The compile half, without a process boundary.

#![allow(clippy::result_large_err)]

use std::path::{Path, PathBuf};

use meridian_plugin_testkit::{
    assert_golden, assert_golden_refusal, graph_from_file, graph_from_text,
};
use meridian_sdk::{CompileError, Data, Emitted, Emitter, ResourceGraph, Value};
use meridian_target_hyperv::{Hyperv, DESIRED_PATH, SCRIPT, SCRIPT_PATH};

const EXAMPLE: &str = "examples/hyperv/lab-web.yaml";

fn golden() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata")
}

fn emit(graph: &ResourceGraph) -> Result<Emitted, CompileError> {
    Hyperv.emit(graph, &Data::new())
}

fn document(resources: &str, outputs: &str) -> String {
    format!(
        "apiVersion: meridian/v1\nkind: Infrastructure\nmetadata:\n  name: lab\nspec:\n  target: hyperv\n  resources:\n{resources}{outputs}"
    )
}

fn compile_with(resources: &str, outputs: &str) -> Result<Emitted, CompileError> {
    emit(&graph_from_text(
        "lab.yaml",
        &document(resources, outputs),
        "hyperv",
    ))
}

fn compile(resources: &str) -> Result<Emitted, CompileError> {
    compile_with(resources, "")
}

fn refusal(resources: &str) -> CompileError {
    compile(resources).expect_err("the document should be refused")
}

fn output_refusal(resources: &str, value: &str) -> CompileError {
    compile_with(
        resources,
        &format!("  outputs:\n    - name: out\n      value: {value}\n"),
    )
    .expect_err("the output should be refused")
}

/// The objects of the compiled desired state.
fn objects(emitted: &Emitted) -> Vec<Value> {
    let json = &emitted.artifact.files[DESIRED_PATH];
    let value = meridian_sdk::decode_value(json.as_bytes()).unwrap();
    value.as_map().unwrap()["objects"]
        .as_list()
        .unwrap()
        .to_vec()
}

fn field<'a>(object: &'a Value, path: &[&str]) -> &'a Value {
    path.iter().fold(object, |v, k| {
        v.as_map().and_then(|m| m.get(*k)).unwrap_or(&Value::Null)
    })
}

const LAN: &str = "    - id: lan\n      type: vmSwitch\n";
const VM: &str =
    "    - id: web\n      type: virtualMachine\n      params:\n        switch: ${lan}\n";

#[test]
fn the_example_compiles_to_its_golden_files() {
    let graph = graph_from_file(EXAMPLE, "hyperv");
    assert_golden(&golden(), "lab-web", &emit(&graph).unwrap());
}

#[test]
fn a_shared_fixture_the_tool_cannot_express_is_refused_in_recorded_words() {
    let graph = graph_from_file("fixtures/web_stack.yaml", "hyperv");
    assert_golden_refusal(&golden(), "web_stack", &emit(&graph).unwrap_err());
}

#[test]
fn compiling_twice_gives_the_same_bytes() {
    let graph = graph_from_file(EXAMPLE, "hyperv");
    assert_eq!(emit(&graph).unwrap(), emit(&graph).unwrap());
}

#[test]
fn the_artifact_carries_the_script_as_shipped() {
    let emitted = compile(LAN).unwrap();
    assert_eq!(emitted.artifact.files[SCRIPT_PATH], SCRIPT);
    assert_eq!(emitted.artifact.files.len(), 2);
}

#[test]
fn a_reference_to_a_switch_or_disk_becomes_its_name_and_orders_the_machine_after_it() {
    // The machine comes first in the document, and is made last.
    let emitted = compile(&format!(
        "{VM}        vhd: ${{disk}}\n{LAN}      params:\n        name: lab-lan\n    - id: disk\n      type: vhd\n      params:\n        path: D:\\VMs\\web.vhdx\n        sizeBytes: 40GB\n"
    ))
    .unwrap();
    let objects = objects(&emitted);
    let ids: Vec<&str> = objects
        .iter()
        .map(|o| field(o, &["id"]).as_str().unwrap())
        .collect();
    assert_eq!(ids, ["lan", "disk", "web"]);
    let web = &objects[2];
    assert_eq!(
        field(web, &["properties", "switch"]),
        &Value::String("lab-lan".into())
    );
    assert_eq!(
        field(web, &["properties", "vhd"]),
        &Value::String("D:\\VMs\\web.vhdx".into())
    );
    assert_eq!(
        field(web, &["after"]),
        &Value::List(vec![
            Value::String("disk".into()),
            Value::String("lan".into())
        ])
    );
    assert_eq!(
        field(&objects[1], &["properties", "sizeBytes"]),
        &Value::Int(40 << 30)
    );
}

#[test]
fn a_switch_without_a_name_is_named_by_its_id() {
    let emitted = compile(&format!("{VM}{LAN}")).unwrap();
    let objects = objects(&emitted);
    assert_eq!(field(&objects[0], &["name"]), &Value::String("lan".into()));
    assert_eq!(
        field(&objects[1], &["properties", "switch"]),
        &Value::String("lan".into())
    );
}

#[test]
fn defaults_are_written_so_the_plan_compares_them() {
    let emitted = compile(&format!("{LAN}{VM}")).unwrap();
    let objects = objects(&emitted);
    assert_eq!(
        field(&objects[0], &["properties", "switchType"]),
        &Value::String("Internal".into())
    );
    assert_eq!(
        field(&objects[1], &["properties", "generation"]),
        &Value::Int(2)
    );
    assert_eq!(
        field(&objects[1], &["properties", "running"]),
        &Value::Bool(true)
    );
}

#[test]
fn a_reference_to_the_wrong_kind_of_object_is_refused() {
    let err = refusal(&format!(
        "{LAN}    - id: web\n      type: virtualMachine\n      params:\n        vhd: ${{lan}}\n"
    ));
    assert_eq!(err.rule, "invalid-reference");
    assert!(
        err.msg.contains("is a vmSwitch, and vhd takes a vhd"),
        "{}",
        err.msg
    );
}

#[test]
fn a_type_the_tool_does_not_have_is_refused_and_the_common_vm_with_it() {
    let err = refusal("    - id: web\n      type: vm\n");
    assert_eq!(err.rule, "unsupported-resource-type");
    assert!(
        err.msg
            .contains("vhd, virtualMachine, vmCheckpoint, vmNetworkAdapter, vmSwitch"),
        "{}",
        err.msg
    );
}

#[test]
fn a_param_the_tool_does_not_take_is_refused_not_dropped() {
    let err = refusal(&format!("{LAN}      params:\n        vlan: 10\n"));
    assert_eq!(err.rule, "unsupported-param");
}

#[test]
fn an_external_switch_needs_an_adapter_and_only_it_takes_one() {
    let err = refusal(&format!(
        "{LAN}      params:\n        switchType: External\n"
    ));
    assert_eq!(err.rule, "missing-param");
    let err = refusal(&format!(
        "{LAN}      params:\n        netAdapterName: Ethernet\n"
    ));
    assert_eq!(err.rule, "invalid-param");
    compile(&format!(
        "{LAN}      params:\n        switchType: External\n        netAdapterName: Ethernet\n        allowManagementOS: true\n"
    ))
    .unwrap();
}

#[test]
fn a_switch_type_hyper_v_does_not_have_is_refused() {
    let err = refusal(&format!("{LAN}      params:\n        switchType: Bridge\n"));
    assert_eq!(err.rule, "invalid-param");
    assert!(
        err.msg.contains("External, Internal, Private"),
        "{}",
        err.msg
    );
}

#[test]
fn a_disk_needs_a_full_vhdx_or_vhd_path() {
    for path in ["web.vhdx", "D:\\VMs\\web.img"] {
        let err = refusal(&format!(
            "    - id: d\n      type: vhd\n      params:\n        path: {path}\n"
        ));
        assert_eq!(err.rule, "invalid-path", "{path}");
    }
    let err = refusal("    - id: d\n      type: vhd\n");
    assert_eq!(err.rule, "missing-param");
}

#[test]
fn a_disk_type_must_agree_with_its_parent() {
    let base = "    - id: d\n      type: vhd\n      params:\n        path: D:\\a.vhdx\n";
    let err = refusal(&format!(
        "{base}        parentPath: D:\\b.vhdx\n        type: Fixed\n"
    ));
    assert_eq!(err.rule, "invalid-param");
    let err = refusal(&format!(
        "{base}        type: Differencing\n        sizeBytes: 10GB\n"
    ));
    assert_eq!(err.rule, "missing-param");
    let err = refusal(&format!("{base}        type: Fixed\n"));
    assert_eq!(err.rule, "missing-param");
    let err = refusal(&format!("{base}        parentPath: D:\\a.vhdx\n"));
    assert_eq!(err.rule, "invalid-param");
}

#[test]
fn a_size_is_bytes_or_powershell_units() {
    let base = "    - id: d\n      type: vhd\n      params:\n        path: D:\\a.vhdx\n        sizeBytes: ";
    for (given, bytes) in [
        ("1048576", 1 << 20),
        ("512MB", 512 << 20),
        ("2tb", 2i64 << 40),
    ] {
        let emitted = compile(&format!("{base}{given}\n")).unwrap();
        assert_eq!(
            field(&objects(&emitted)[0], &["properties", "sizeBytes"]),
            &Value::Int(bytes)
        );
    }
    let err = refusal(&format!("{base}lots\n"));
    assert_eq!(err.rule, "invalid-param");
}

#[test]
fn a_generation_1_machine_has_no_secure_boot() {
    let err = refusal(
        "    - id: web\n      type: virtualMachine\n      params:\n        generation: 1\n        secureBoot: true\n",
    );
    assert_eq!(err.rule, "invalid-param");
    let err = refusal(
        "    - id: web\n      type: virtualMachine\n      params:\n        generation: 3\n",
    );
    assert_eq!(err.rule, "invalid-param");
}

#[test]
fn two_machines_with_one_name_or_one_boot_disk_are_refused() {
    let err = refusal(
        "    - id: a\n      type: virtualMachine\n      params:\n        name: web\n    - id: b\n      type: virtualMachine\n      params:\n        name: WEB\n",
    );
    assert_eq!(err.rule, "duplicate-resource");
    let err = refusal(
        "    - id: a\n      type: virtualMachine\n      params:\n        vhd: D:\\x.vhdx\n    - id: b\n      type: virtualMachine\n      params:\n        vhd: d:\\X.vhdx\n",
    );
    assert_eq!(err.rule, "duplicate-resource");
}

#[test]
fn an_absent_object_takes_only_its_name() {
    compile("    - id: old\n      type: virtualMachine\n      state: absent\n      params:\n        name: old-01\n").unwrap();
    let err = refusal(
        "    - id: old\n      type: virtualMachine\n      state: absent\n      params:\n        processorCount: 2\n",
    );
    assert_eq!(err.rule, "param-conflicts-with-state");
}

#[test]
fn a_notify_and_a_runtime_condition_are_refused() {
    let err = refusal(&format!(
        "{LAN}      notifies:\n        - resource: web\n          action: restart\n{VM}"
    ));
    assert_eq!(err.rule, "unsupported-action");
    let err = refusal(&format!(
        "{LAN}      runtimeWhen: facts.os.family == \"windows\"\n"
    ));
    assert!(
        err.rule.starts_with("unsupported-runtime-condition")
            || err.rule == "invalid-runtime-condition",
        "{}",
        err.rule
    );
}

#[test]
fn outputs_read_what_the_host_reports() {
    let emitted = compile_with(
        &format!("{LAN}{VM}"),
        "  outputs:\n    - name: url\n      value: http://${web.privateAddress}/\n    - name: switch\n      value: ${lan.id}\n",
    )
    .unwrap();
    let json = &emitted.artifact.files[DESIRED_PATH];
    assert!(json.contains("\"field\": \"privateAddress\""), "{json}");
    assert!(json.contains("\"text\": \"http://\""), "{json}");
}

#[test]
fn an_address_apply_does_not_wait_for_is_refused() {
    let off = "    - id: web\n      type: virtualMachine\n      params:\n        switch: ${lan}\n        running: false\n";
    let err = output_refusal(&format!("{LAN}{off}"), "${web.privateAddress}");
    assert_eq!(err.rule, "unsupported-output");
    assert!(err.msg.contains("is not running"), "{}", err.msg);

    let nowait = format!("{VM}        waitForAddress: false\n");
    let err = output_refusal(&format!("{LAN}{nowait}"), "${web.privateAddress}");
    assert!(err.msg.contains("waitForAddress"), "{}", err.msg);

    let err = output_refusal(
        "    - id: web\n      type: virtualMachine\n",
        "${web.privateAddress}",
    );
    assert!(err.msg.contains("no switch"), "{}", err.msg);
    // The id is there either way.
    compile_with(
        "    - id: web\n      type: virtualMachine\n",
        "  outputs:\n    - name: id\n      value: ${web.id}\n",
    )
    .unwrap();
}

#[test]
fn an_output_a_type_does_not_report_is_refused() {
    let err = output_refusal(LAN, "${lan.address}");
    assert_eq!(err.rule, "invalid-reference");
    assert!(err.msg.contains("${lan.id}"), "{}", err.msg);
}

const NIC: &str = "    - id: nic\n      type: vmNetworkAdapter\n";
const CHECKPOINT: &str = "    - id: baseline\n      type: vmCheckpoint\n";

#[test]
fn an_adapter_is_found_by_its_machine_and_its_own_name() {
    let emitted = compile_with(
        &format!(
            "{LAN}{VM}        name: web-01\n{NIC}      params:\n        vm: ${{web}}\n        switch: ${{lan}}\n        macAddress: 00-15-5d-01-02-03\n"
        ),
        "",
    )
    .unwrap();
    let objects = objects(&emitted);
    let ids: Vec<&str> = objects
        .iter()
        .map(|o| field(o, &["id"]).as_str().unwrap())
        .collect();
    assert_eq!(ids, ["lan", "web", "nic"], "the machine is made first");
    // The adapter's own name is the resource's id, and the machine is named
    // as the document names it: the host finds the adapter by the pair.
    assert_eq!(field(&objects[2], &["name"]), &Value::String("nic".into()));
    assert_eq!(
        field(&objects[2], &["properties", "vm"]),
        &Value::String("web-01".into())
    );
    assert_eq!(
        field(&objects[2], &["properties", "switch"]),
        &Value::String("lan".into())
    );
    // A MAC address is written as Hyper-V reports it, whichever way it was
    // written down.
    assert_eq!(
        field(&objects[2], &["properties", "macAddress"]),
        &Value::String("00155D010203".into())
    );
    assert_eq!(
        field(&objects[2], &["after"]),
        &Value::List(vec![
            Value::String("lan".into()),
            Value::String("web".into())
        ])
    );
}

#[test]
fn a_checkpoint_is_taken_of_a_machine() {
    let emitted = compile(&format!(
        "{LAN}{VM}        name: web-01\n{CHECKPOINT}      params:\n        vm: ${{web}}\n        name: before-patch\n"
    ))
    .unwrap();
    let objects = objects(&emitted);
    assert_eq!(
        objects.len(),
        3,
        "the switch, the machine and the checkpoint"
    );
    assert_eq!(
        field(&objects[2], &["type"]),
        &Value::String("vmCheckpoint".into())
    );
    assert_eq!(
        field(&objects[2], &["name"]),
        &Value::String("before-patch".into())
    );
    assert_eq!(
        field(&objects[2], &["properties", "vm"]),
        &Value::String("web-01".into())
    );
    assert_eq!(
        field(&objects[2], &["after"]),
        &Value::List(vec![Value::String("web".into())])
    );
}

#[test]
fn an_adapter_or_a_checkpoint_needs_its_machine() {
    for kind in [NIC, CHECKPOINT] {
        let err = refusal(kind);
        assert_eq!(err.rule, "missing-param", "{kind}");
        assert!(err.msg.contains("\"vm\""), "{}", err.msg);
    }
    let err = refusal(&format!(
        "{NIC}      params:\n        macAddress: 00155D010203\n"
    ));
    assert_eq!(err.rule, "missing-param");
}

#[test]
fn an_adapter_and_a_checkpoint_take_only_their_own_params() {
    for (resources, rule) in [
        (
            format!("{NIC}      params:\n        vm: web\n        vlan: 10\n"),
            "unsupported-param",
        ),
        (
            format!("{NIC}      params:\n        vm: web\n        macAddress: not-a-mac\n"),
            "invalid-param",
        ),
        (
            format!("{CHECKPOINT}      params:\n        vm: web\n        notes: x\n"),
            "unsupported-param",
        ),
    ] {
        let err = refusal(&resources);
        assert_eq!(err.rule, rule, "{resources}");
    }
}

#[test]
fn a_machine_param_that_names_the_wrong_kind_of_object_is_refused() {
    let err = refusal(&format!("{LAN}{NIC}      params:\n        vm: ${{lan}}\n"));
    assert_eq!(err.rule, "invalid-reference");
    assert!(
        err.msg
            .contains("is a vmSwitch, and vm takes a virtualMachine"),
        "{}",
        err.msg
    );
}

#[test]
fn an_absent_adapter_takes_its_machine_and_its_own_name() {
    compile(&format!(
        "{NIC}      state: absent\n      params:\n        vm: web-01\n"
    ))
    .unwrap();
    let err = refusal(&format!(
        "{NIC}      state: absent\n      params:\n        vm: web-01\n        switch: lab-lan\n"
    ));
    assert_eq!(err.rule, "param-conflicts-with-state");
    assert!(err.msg.contains("\"name\" and \"vm\""), "{}", err.msg);
}

#[test]
fn two_adapters_with_one_name_are_refused_on_one_machine_and_not_across_two() {
    let one_machine = format!(
        "{LAN}{VM}    - id: a\n      type: vmNetworkAdapter\n      params:\n        vm: ${{web}}\n        name: nic\n    - id: b\n      type: vmNetworkAdapter\n      params:\n        vm: ${{web}}\n        name: NIC\n"
    );
    let err = refusal(&one_machine);
    assert_eq!(err.rule, "duplicate-resource");

    let two_machines = "    - id: one\n      type: virtualMachine\n    - id: two\n      type: virtualMachine\n    - id: a\n      type: vmNetworkAdapter\n      params:\n        vm: ${one}\n        name: nic\n    - id: b\n      type: vmNetworkAdapter\n      params:\n        vm: ${two}\n        name: nic\n";
    compile(two_machines).unwrap();
}

#[test]
fn an_adapter_and_a_checkpoint_report_their_id() {
    let emitted = compile_with(
        &format!("{LAN}{VM}{NIC}      params:\n        vm: ${{web}}\n{CHECKPOINT}      params:\n        vm: ${{web}}\n"),
        "  outputs:\n    - name: nic\n      value: ${nic.id}\n    - name: baseline\n      value: ${baseline.id}\n",
    )
    .unwrap();
    let json = &emitted.artifact.files[DESIRED_PATH];
    assert!(json.contains("\"field\": \"id\""), "{json}");
    assert!(json.contains("\"id\": \"nic\""), "{json}");

    let err = output_refusal(
        &format!("{LAN}{VM}{NIC}      params:\n        vm: ${{web}}\n"),
        "${nic.privateAddress}",
    );
    assert_eq!(err.rule, "invalid-reference");
    assert!(err.msg.contains("${nic.id}"), "{}", err.msg);
}
