//! The compile half, without a process boundary.

#![allow(clippy::result_large_err)]

use std::path::{Path, PathBuf};

use meridian_plugin_testkit::{
    assert_golden, assert_golden_refusal, graph_from_file, graph_from_text,
};
use meridian_sdk::notify::take_meridian_run;
use meridian_sdk::{CompileError, Data, Emitted, Emitter, ResourceGraph, Runner};
use meridian_target_nomad::{Nomad, NomadRunner};

const EXAMPLE: &str = "examples/nomad/web.yaml";

fn golden() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata")
}

/// As the host compiles: the notifies the runner performs are taken out of
/// the tree first, and their warnings come first.
fn emit(graph: &ResourceGraph) -> Result<Emitted, CompileError> {
    let mut graph = graph.clone();
    let (_, mut warnings) = take_meridian_run(&mut graph, &NomadRunner::from_env().acts());
    let mut emitted = Nomad.emit(&graph, &Data::new())?;
    warnings.append(&mut emitted.warnings);
    emitted.warnings = warnings;
    Ok(emitted)
}

fn document(resources: &str) -> String {
    format!(
        "apiVersion: meridian/v1\nkind: Infrastructure\nmetadata:\n  name: web\nspec:\n  target: nomad\n  resources:\n{resources}"
    )
}

fn compile(resources: &str) -> Result<Emitted, CompileError> {
    emit(&graph_from_text("web.yaml", &document(resources), "nomad"))
}

fn refusal(resources: &str) -> CompileError {
    compile(resources).expect_err("the document should be refused")
}

/// A job with one group and one task, and `more` added to the job's params.
fn job(id: &str, more: &str) -> String {
    format!(
        "    - id: {id}\n      type: job\n      params:\n        Datacenters: [dc1]\n        TaskGroups:\n          - Name: {id}\n            Tasks:\n              - Name: main\n                Driver: docker\n                Config: {{image: nginx:1.27}}\n{more}"
    )
}

#[test]
fn the_example_compiles_to_its_golden_files() {
    let graph = graph_from_file(EXAMPLE, "nomad");
    assert_golden(&golden(), "web", &emit(&graph).unwrap());
}

#[test]
fn a_shared_fixture_the_tool_cannot_express_is_refused_in_recorded_words() {
    let graph = graph_from_file("fixtures/web_stack.yaml", "nomad");
    assert_golden_refusal(&golden(), "web_stack", &emit(&graph).unwrap_err());
}

#[test]
fn compiling_twice_gives_the_same_bytes() {
    let graph = graph_from_file(EXAMPLE, "nomad");
    assert_eq!(emit(&graph).unwrap(), emit(&graph).unwrap());
}

#[test]
fn a_job_is_its_json_specification_with_the_resource_id_as_its_id() {
    let emitted = compile(&job("web", "")).unwrap();
    assert_eq!(
        emitted.artifact.files["jobs/web.json"],
        "{\n  \"Job\": {\n    \"Datacenters\": [\n      \"dc1\"\n    ],\n    \"ID\": \"web\",\n    \"TaskGroups\": [\n      {\n        \"Name\": \"web\",\n        \"Tasks\": [\n          {\n            \"Config\": {\n              \"image\": \"nginx:1.27\"\n            },\n            \"Driver\": \"docker\",\n            \"Name\": \"main\"\n          }\n        ]\n      }\n    ]\n  }\n}\n"
    );
}

#[test]
fn an_id_the_document_gives_is_kept_and_is_what_a_reference_reads() {
    let emitted = compile(&format!(
        "{}{}",
        job("web", "        ID: web-frontend\n"),
        job("api", "        Meta:\n          frontend: ${web.ID}\n")
    ))
    .unwrap();
    assert!(emitted.artifact.files["jobs/web.json"].contains("\"ID\": \"web-frontend\""));
    assert!(emitted.artifact.files["jobs/api.json"].contains("\"frontend\": \"web-frontend\""));
    assert!(emitted.artifact.files["jobs.json"].contains("\"job\": \"web-frontend\""));
}

#[test]
fn jobs_are_listed_in_depends_on_order() {
    let emitted = compile(&format!(
        "{}      dependsOn:\n        - resource: db\n{}",
        job("web", ""),
        job("db", "")
    ))
    .unwrap();
    let index = &emitted.artifact.files["jobs.json"];
    assert!(
        index.find("\"db\"").unwrap() < index.find("\"web\"").unwrap(),
        "{index}"
    );
}

#[test]
fn a_misspelt_field_is_refused_because_nomad_would_drop_it() {
    let err = refusal(&job("web", "        datacenters: [dc2]\n"));
    assert_eq!(err.rule, "unsupported-param");
    assert!(
        err.msg.contains("Nomad spells it \"Datacenters\""),
        "{}",
        err.msg
    );
}

#[test]
fn a_field_deep_inside_a_task_is_checked_too() {
    let err = refusal(
        "    - id: web\n      type: job\n      params:\n        TaskGroups:\n          - Name: web\n            Tasks:\n              - Name: main\n                Driver: docker\n                Templates:\n                  - DestPath: local/x\n                    ChangeMod: restart\n",
    );
    assert_eq!(err.rule, "unsupported-param");
    assert!(
        err.msg
            .contains("\"TaskGroups[0].Tasks[0].Templates[0].ChangeMod\""),
        "{}",
        err.msg
    );
}

#[test]
fn a_drivers_config_is_passed_through_unchecked() {
    let emitted = compile(&job("web", "")).unwrap();
    assert!(emitted.artifact.files["jobs/web.json"].contains("\"image\": \"nginx:1.27\""));
}

#[test]
fn a_field_of_the_wrong_shape_is_refused() {
    let err = refusal(
        "    - id: web\n      type: job\n      params:\n        TaskGroups:\n          Name: web\n",
    );
    assert_eq!(err.rule, "invalid-param");
    assert!(err.msg.contains("a list of TaskGroup"), "{}", err.msg);
}

#[test]
fn a_field_the_server_sets_is_refused() {
    let err = refusal(&job("web", "        Stop: true\n"));
    assert_eq!(err.rule, "unsupported-param");
    assert!(err.msg.contains("server sets"), "{}", err.msg);
}

#[test]
fn a_job_needs_its_groups() {
    let err =
        refusal("    - id: web\n      type: job\n      params:\n        Datacenters: [dc1]\n");
    assert_eq!(err.rule, "missing-param");
}

#[test]
fn namespace_variable_and_volume_are_refused_with_the_reason() {
    for (ty, why) in [
        ("namespace", "management token"),
        ("variable", "secret"),
        ("volume", "cannot converge"),
    ] {
        let err = refusal(&format!(
            "    - id: thing\n      type: {ty}\n      params:\n        Name: thing\n"
        ));
        assert_eq!(err.rule, "unsupported-resource-type", "{ty}");
        assert!(err.msg.contains(why), "{ty}: {}", err.msg);
    }
}

#[test]
fn another_type_is_refused_at_the_authors_line() {
    let err = refusal("    - id: nginx\n      type: package\n      params:\n        name: nginx\n");
    assert_eq!(err.rule, "unsupported-resource-type");
    assert_eq!(err.pos.line, 8);
}

#[test]
fn a_state_other_than_present_is_refused() {
    let err = refusal(&job("web", "      state: absent\n"));
    assert_eq!(err.rule, "unsupported-state");
}

#[test]
fn a_restart_notify_is_run_by_meridian_with_a_warning() {
    let emitted = compile(&format!(
        "{}      notifies:\n        - resource: web\n          action: restart\n{}",
        job("seed", ""),
        job("web", "")
    ))
    .unwrap();
    assert_eq!(emitted.warnings.len(), 1);
    assert!(
        emitted.warnings[0]
            .msg
            .starts_with("Meridian runs restart on web after the stage applies, when seed changes"),
        "{}",
        emitted.warnings[0].msg
    );
}

#[test]
fn any_other_notify_action_is_refused() {
    let err = refusal(&format!(
        "{}      notifies:\n        - resource: web\n          action: reload\n{}",
        job("seed", ""),
        job("web", "")
    ));
    assert_eq!(err.rule, "unsupported-action");
    assert_eq!(err.resource, "seed");
    assert!(err.msg.contains("\"reload\""), "{}", err.msg);
}

#[test]
fn two_jobs_with_one_id_in_one_namespace_are_refused() {
    let err = refusal(&format!(
        "{}{}",
        job("web", ""),
        job("again", "        ID: web\n")
    ));
    assert_eq!(err.rule, "duplicate-resource");

    // In another namespace they are two jobs.
    compile(&format!(
        "{}{}",
        job("web", ""),
        job("again", "        ID: web\n        Namespace: staging\n")
    ))
    .unwrap();
}

#[test]
fn an_id_with_a_space_is_refused() {
    let err = refusal(&job("web", "        ID: my web\n"));
    assert_eq!(err.rule, "invalid-name");
}

#[test]
fn an_id_that_starts_with_a_dash_is_refused() {
    // A CLI could read it as a flag, such as -address.
    let err = refusal(&job(
        "web",
        "        ID: \"-address=https://elsewhere.example\"\n",
    ));
    assert_eq!(err.rule, "invalid-name");
}

#[test]
fn a_runtime_condition_is_refused() {
    let err = refusal(&job(
        "web",
        "      runtimeWhen: \"facts.os.family == 'linux'\"\n",
    ));
    assert_eq!(err.rule, "unsupported-runtime-condition");
}

#[test]
fn an_output_is_a_path_into_the_jobs_status() {
    let text = format!(
        "{}{}  outputs:\n    - name: node\n      value: \"on ${{web.Allocations[0].NodeName}}\"\n",
        document(""),
        job("web", "")
    );
    let emitted = emit(&graph_from_text("web.yaml", &text, "nomad")).unwrap();
    let index = &emitted.artifact.files["jobs.json"];
    assert!(
        index.contains("\"path\": \".Allocations[0].NodeName\""),
        "{index}"
    );
    assert!(index.contains("\"text\": \"on \""), "{index}");

    let text = format!(
        "{}{}  outputs:\n    - name: node\n      value: ${{nobody.ID}}\n",
        document(""),
        job("web", "")
    );
    let err = emit(&graph_from_text("web.yaml", &text, "nomad")).unwrap_err();
    assert_eq!(err.rule, "invalid-reference");
}

#[test]
fn a_secret_in_a_job_is_refused() {
    let mut graph = graph_from_text(
        "web.yaml",
        &document(&job(
            "web",
            "        Meta:\n          password: placeholder\n",
        )),
        "nomad",
    );
    meridian_plugin_testkit::secret_at(&mut graph, "web", &["Meta", "password"], "pw");
    let err = emit(&graph).unwrap_err();
    assert_eq!(err.rule, "unsupported-secret-place");
    assert!(err.msg.contains("\"Meta\""), "{}", err.msg);
}
