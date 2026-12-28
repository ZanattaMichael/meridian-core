//! The whole plugin against a real `tofu` and vcsim, the vCenter simulator:
//! compile, plan, apply, outputs and destroy, with the login handed over as
//! a vCenter credential.
//!
//! They run when `MERIDIAN_TEST_VCSIM` names the simulator's address, as the
//! `vsphere` workflow does after starting it:
//!
//! ```sh
//! docker run -d -p 8989:8989 vmware/vcsim -l 0.0.0.0:8989
//! MERIDIAN_TEST_VCSIM=127.0.0.1:8989 cargo test -p meridian-target-vsphere --test real -- --ignored
//! ```
//!
//! `MERIDIAN_TOFU` names `tofu` when it is not on `PATH`. vcsim boots no
//! guest, so these prove the API calls, not the machines.

#![cfg(unix)]

use meridian_plugin_host::{Client, RunFailure, StartOptions};
use meridian_plugin_testkit::{cloud_credential, graph_from_text, plugin_binary, scratch};
use meridian_sdk::{ChangeAction, Data, LogLine, RunContext};

const TMP: &str = env!("CARGO_TARGET_TMPDIR");

/// The simulator's address, or `None` to skip.
fn vcsim() -> Option<String> {
    let server = std::env::var("MERIDIAN_TEST_VCSIM").ok()?;
    (!server.trim().is_empty()).then_some(server)
}

fn explain(what: &str, failure: &RunFailure, printed: &[String]) -> String {
    let detail = match failure {
        RunFailure::Tool(e) => format!("{}\n{}\n{}", e.msg, e.command, e.output),
        RunFailure::Plugin(e) => e.to_string(),
        RunFailure::Stopped(e) => e.to_string(),
    };
    format!(
        "{what} failed: {detail}\n--- printed ---\n{}",
        printed.join("\n")
    )
}

/// A folder, a tag and a machine without a guest, in vcsim's default
/// inventory (datacenter DC0, standalone host DC0_H0, datastore
/// LocalDS_0). The machine goes on the standalone host: vcsim does not
/// answer a cluster's default device list, which the provider reads to
/// create a machine from scratch.
fn document(server: &str) -> String {
    format!(
        r#"apiVersion: meridian/v1
kind: Infrastructure
metadata:
  name: vcsim
spec:
  target: vsphere
  secrets:
    - name: vcsim_password
      from: env
      key: MERIDIAN_TEST_VCSIM_PASSWORD
  credentials:
    - name: vcsim
      type: usernamePassword
      user: user
      allowPassword: true
      password: ${{{{ secret.vcsim_password }}}}
  endpoint:
    type: vcenter
    server: "{server}"
    credential: vcsim
  resources:
    - id: vsphere
      type: provider
      params:
        allow_unverified_ssl: true
    - id: dc
      type: data.datacenter
      params:
        name: DC0
    - id: host
      type: data.host
      params:
        name: DC0_H0
        datacenter_id: ${{dc.id}}
    - id: pool
      type: data.resource_pool
      params:
        name: DC0_H0/Resources
        datacenter_id: ${{dc.id}}
    - id: datastore
      type: data.datastore
      params:
        name: LocalDS_0
        datacenter_id: ${{dc.id}}
    - id: network
      type: data.network
      params:
        name: VM Network
        datacenter_id: ${{dc.id}}
    - id: lab
      type: folder
      params:
        path: meridian-lab
        type: vm
        datacenter_id: ${{dc.id}}
    - id: owner
      type: tag_category
      params:
        name: meridian-owner
        cardinality: SINGLE
        associable_types: [VirtualMachine]
    - id: ci
      type: tag
      params:
        name: ci
        category_id: ${{owner.id}}
    - id: web
      type: virtual_machine
      params:
        name: meridian-web
        folder: ${{lab.path}}
        resource_pool_id: ${{pool.id}}
        host_system_id: ${{host.id}}
        datastore_id: ${{datastore.id}}
        num_cpus: 1
        memory: 256
        guest_id: otherLinux64Guest
        wait_for_guest_net_timeout: 0
        wait_for_guest_ip_timeout: 0
        tags: ["${{ci.id}}"]
        network_interface:
          - network_id: ${{network.id}}
        disk:
          - label: disk0
            size: 1
            thin_provisioned: true
  outputs:
    - name: folder
      value: ${{lab.path}}
    - name: web_id
      value: ${{web.id}}
"#
    )
}

#[ignore = "needs tofu and vcsim; see docs/contributing/real-tool-tests.md"]
#[test]
fn a_folder_a_tag_and_a_machine_are_planned_applied_read_and_destroyed_on_vcsim() {
    let Some(server) = vcsim() else {
        eprintln!("skipped: MERIDIAN_TEST_VCSIM is not set");
        return;
    };
    let dir = scratch(TMP, "real-vcsim");
    let binary = plugin_binary("meridian-target-vsphere");
    let client = Client::start(&binary.to_string_lossy(), &StartOptions::default())
        .expect("the vSphere plugin starts");
    let graph = graph_from_text("vcsim.yaml", &document(&server), "vsphere");
    let artifact = client
        .emit(&graph, &Data::new())
        .expect("the document compiles")
        .artifact;
    let config = &artifact.files[meridian_target_vsphere::CONFIG_PATH];
    assert!(
        config.contains(&format!("\"vsphere_server\": \"{server}\"")),
        "{config}"
    );
    let context = RunContext {
        document: "vcsim".into(),
        work_dir: dir.join("work"),
        credential: Some(cloud_credential(
            "usernamePassword",
            &[("user", "user")],
            &[("password", "pass")],
        )),
        ..RunContext::default()
    };

    let mut printed = Vec::new();
    let plan = client
        .plan(&context, &artifact, &mut |l: LogLine| printed.push(l.text))
        .unwrap_or_else(|e| panic!("{}", explain("the plan", &e, &printed)));
    let mut created: Vec<&str> = plan
        .changes
        .iter()
        .filter(|c| c.action == ChangeAction::Create)
        .map(|c| c.resource.as_str())
        .collect();
    created.sort_unstable();
    assert_eq!(created, ["ci", "lab", "owner", "web"], "{:?}", plan.changes);

    let mut printed = Vec::new();
    let applied = client
        .apply(&context, &artifact, &mut |l: LogLine| printed.push(l.text))
        .unwrap_or_else(|e| panic!("{}", explain("the apply", &e, &printed)));
    let folder = applied
        .outputs
        .iter()
        .find(|o| o.name == "folder")
        .expect("the folder output");
    assert_eq!(folder.value.as_str(), Some("meridian-lab"));
    assert!(applied.outputs.iter().any(|o| o.name == "web_id"));

    // A second plan makes and removes nothing: the state holds what was
    // made. It may update in place: vcsim reports back fewer attributes
    // than a vCenter (a tag category's types, a machine's hardware), so the
    // provider sees drift a real vCenter would not show.
    let again = client
        .plan(&context, &artifact, &mut |_| {})
        .unwrap_or_else(|e| panic!("{}", explain("the second plan", &e, &[])));
    assert!(
        again
            .changes
            .iter()
            .all(|c| c.action == ChangeAction::Update),
        "{:?}",
        again.changes
    );

    let removed = client
        .destroy_with(&context, &artifact, &mut |_| {}, &Default::default())
        .unwrap_or_else(|e| panic!("{}", explain("the destroy", &e, &[])));
    assert!(removed.iter().any(|c| c.resource == "web"), "{removed:?}");
}
