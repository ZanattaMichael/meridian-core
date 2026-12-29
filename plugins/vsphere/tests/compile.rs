//! The compile half, without a process boundary.

#![allow(clippy::result_large_err)]

use std::path::{Path, PathBuf};

use meridian_plugin_testkit::{assert_golden, graph_from_file, graph_from_text};
use meridian_sdk::{
    decode_value, Capabilities, Category, CompileError, Data, Emitted, Emitter, ResourceGraph,
    Value,
};
use meridian_target_vsphere::{VSphere, CONFIG_PATH, NAME};

fn golden() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata")
}

fn emit(graph: &ResourceGraph) -> Result<Emitted, CompileError> {
    VSphere.emit(graph, &Data::new())
}

const LOGIN: &str = "  secrets:\n    - name: pw\n      from: env\n      key: VC_PASSWORD\n  credentials:\n    - name: vc\n      type: usernamePassword\n      user: meridian\n      allowPassword: true\n      password: ${{ secret.pw }}\n";

const ENDPOINT: &str =
    "  endpoint:\n    type: vcenter\n    server: vc.lab.example\n    credential: vc\n";

/// An infrastructure document with the given `spec` body, compiled.
fn compile(spec: &str) -> Result<Emitted, CompileError> {
    let text = format!(
        "apiVersion: meridian/v1\nkind: Infrastructure\nmetadata:\n  name: lab\nspec:\n  target: vsphere\n{spec}"
    );
    emit(&graph_from_text("infra.yaml", &text, NAME))
}

fn parsed(spec: &str) -> Value {
    let emitted = compile(spec).unwrap();
    decode_value(emitted.artifact.files[CONFIG_PATH].as_bytes()).expect("JSON")
}

fn at<'a>(value: &'a Value, path: &str) -> &'a Value {
    path.split('.').fold(value, |v, key| {
        v.as_map()
            .and_then(|m| m.get(key))
            .unwrap_or_else(|| panic!("no {key:?} on the way to {path:?} in {value:?}"))
    })
}

fn refusal(spec: &str) -> CompileError {
    compile(spec).expect_err("the document should be refused")
}

const FOLDER: &str = "  resources:\n    - id: dc\n      type: data.datacenter\n      params: {name: lab}\n    - id: web\n      type: folder\n      params:\n        path: web\n        type: vm\n        datacenter_id: ${dc.id}\n";

#[test]
fn the_plugin_describes_itself_as_infrastructure_as_code_reached_on_the_premises() {
    assert_eq!(VSphere.name(), "vsphere");
    assert_eq!(VSphere.category(), Category::InfrastructureAsCode);
    let c = VSphere.capabilities();
    assert_eq!(
        c,
        Capabilities {
            native_notify: false,
            synthetic_notify: true,
            runtime_condition: false,
            secrets: true,
            credentials: false,
            cloud_credentials: false,
            onprem_credentials: true,
            cluster_credentials: false,
            narrow_endpoint: false,
            narrow_resource: false,
            adopt: meridian_sdk::Adoption::Import,
        }
    );
}

#[test]
fn the_example_compiles_to_its_golden_configuration() {
    let graph = graph_from_file("examples/vsphere/lab-web.yaml", NAME);
    assert_golden(&golden(), "lab-web", &emit(&graph).unwrap());
}

#[test]
fn types_get_the_providers_prefix_and_references_follow_them() {
    let config = parsed(FOLDER);
    let folder = at(&config, "resource.vsphere_folder.web");
    assert_eq!(
        at(folder, "datacenter_id").as_str(),
        Some("${data.vsphere_datacenter.dc.id}")
    );
    assert!(at(&config, "data.vsphere_datacenter.dc").as_map().is_some());
    assert_eq!(
        at(&config, "terraform.required_providers.vsphere.source").as_str(),
        Some("hashicorp/vsphere")
    );
}

#[test]
fn the_endpoints_server_is_written_into_the_provider_and_the_login_is_not() {
    let spec = format!("{LOGIN}{ENDPOINT}{FOLDER}");
    let emitted = compile(&spec).unwrap();
    let text = &emitted.artifact.files[CONFIG_PATH];
    let config = decode_value(text.as_bytes()).unwrap();
    assert_eq!(
        at(&config, "provider.vsphere.vsphere_server").as_str(),
        Some("vc.lab.example")
    );
    assert!(
        !text.contains("meridian\""),
        "the user is handed over, not compiled: {text}"
    );
    assert!(!text.contains("VC_PASSWORD"), "{text}");
}

#[test]
fn a_provider_the_document_declares_gets_the_server_and_keeps_its_own_settings() {
    let spec = format!(
        "{LOGIN}{ENDPOINT}{FOLDER}    - id: vsphere\n      type: provider\n      params:\n        version: '~> 2.10'\n        allow_unverified_ssl: true\n"
    );
    let config = parsed(&spec);
    assert_eq!(
        at(&config, "provider.vsphere.vsphere_server").as_str(),
        Some("vc.lab.example")
    );
    assert_eq!(
        at(&config, "provider.vsphere.allow_unverified_ssl"),
        &Value::Bool(true)
    );
    assert_eq!(
        at(&config, "terraform.required_providers.vsphere.version").as_str(),
        Some("~> 2.10")
    );
    assert_eq!(
        at(&config, "terraform.required_providers.vsphere.source").as_str(),
        Some("hashicorp/vsphere")
    );
}

#[test]
fn a_provider_naming_another_server_than_the_endpoint_is_refused() {
    let spec = format!(
        "{LOGIN}{ENDPOINT}{FOLDER}    - id: vsphere\n      type: provider\n      params:\n        vsphere_server: other.example\n"
    );
    let e = refusal(&spec);
    assert_eq!(e.target, "vsphere");
    assert_eq!(e.rule, "invalid-param");
    assert!(
        e.msg.contains("spec.endpoint.server (vc.lab.example)"),
        "{e}"
    );
}

#[test]
fn a_prefixed_type_and_a_common_type_are_refused_with_what_to_write() {
    let e = refusal("  resources:\n    - id: f\n      type: vsphere_folder\n      params: {path: web, type: vm}\n");
    assert_eq!(e.rule, "unsupported-resource-type");
    assert!(e.msg.contains("folder, not vsphere_folder"), "{e}");
    let e = refusal("  resources:\n    - id: v\n      type: vm\n      params: {name: web}\n");
    assert!(e.msg.contains("issue 151"), "{e}");
}

#[test]
fn a_cloud_credential_or_another_endpoint_type_is_refused() {
    let cloud = "  credentials:\n    - name: prod\n      type: aws\n      profile: prod\n  endpoint:\n    type: cloud\n    credential: prod\n";
    let e = refusal(&format!("{cloud}{FOLDER}"));
    assert_eq!(e.rule, "unsupported-credential");
    assert!(e.msg.contains("spec.endpoint of type vcenter"), "{e}");
    let hyperv = format!(
        "{LOGIN}  endpoint:\n    type: hyperv\n    server: hv01\n    credential: vc\n{FOLDER}"
    );
    let e = refusal(&hyperv);
    assert!(e.msg.contains("not a hyperv"), "{e}");
}

#[test]
fn an_ambient_login_compiles_with_only_the_server() {
    let spec = format!(
        "  credentials:\n    - name: vc\n      type: usernamePassword\n      from: ambient\n{ENDPOINT}{FOLDER}"
    );
    let config = parsed(&spec);
    assert_eq!(
        at(&config, "provider.vsphere.vsphere_server").as_str(),
        Some("vc.lab.example")
    );
}

#[test]
fn a_document_without_an_endpoint_leaves_the_server_to_the_environment() {
    let config = parsed(FOLDER);
    assert!(at(&config, "provider.vsphere")
        .as_map()
        .is_some_and(|m| m.is_empty()));
}
