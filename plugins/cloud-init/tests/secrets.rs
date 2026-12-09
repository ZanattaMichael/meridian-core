//! The secret channel: a secret in a `file`'s `content` is delivered to the
//! host over SSH after the first boot, never written into user-data, which
//! anything that reaches the instance metadata service can read.

use meridian_plugin_testkit::{graph_from_text, secret_in_param};
use meridian_sdk::{Data, Emitted, Emitter, ResourceGraph};
use meridian_target_cloud_init::CloudInit;

fn document(resources: &str) -> ResourceGraph {
    let text = format!(
        "apiVersion: meridian/v1\nkind: ResourceSet\nmetadata:\n  name: web\nspec:\n  target: cloud-init\n  targetHost:\n    from: inline\n    host: web01.example.com\n  resources:\n{resources}"
    );
    graph_from_text("site.yaml", &text, "cloud-init")
}

fn emit(graph: &ResourceGraph) -> Emitted {
    CloudInit
        .emit(graph, &Data::new())
        .expect("the document compiles")
}

/// A `file` resource that writes a private key.
const KEY_FILE: &str = "    - id: tls_key\n      type: file\n      params:\n        path: /etc/ssl/private/web.key\n        mode: \"0600\"\n";

#[test]
fn a_secret_file_is_never_compiled_into_user_data() {
    let mut graph = document(KEY_FILE);
    secret_in_param(&mut graph, "tls_key", "content", "tls_key_secret");
    let emitted = emit(&graph);
    let user_data = &emitted.artifact.files["user-data"];
    // The wait is the first `runcmd` entry, which runs in order inside
    // cloud-init's last stage; no unit is written, because one written by
    // `write_files` arrives after the boot transaction that would load it.
    assert!(
        user_data.contains("timeout 300 sh -c 'for f in \"$@\"; do until [ -s \"$f\" ]"),
        "{user_data}"
    );
    assert!(
        !user_data.contains("meridian-secrets.service"),
        "no unit is written: {user_data}"
    );
    assert!(
        user_data.contains("/etc/ssl/private/web.key"),
        "{user_data}"
    );
    assert!(!user_data.contains("(sensitive)"), "{user_data}");

    // The manifest names what to deliver, and never holds a value.
    let manifest = &emitted.artifact.files["meridian-secrets.json"];
    assert!(
        manifest.contains("\"secret\":\"tls_key_secret\""),
        "{manifest}"
    );
    assert!(
        manifest.contains("\"path\":\"/etc/ssl/private/web.key\""),
        "{manifest}"
    );
    assert!(manifest.contains("\"mode\":\"0600\""), "{manifest}");
}

#[test]
fn a_secret_file_with_no_stated_mode_is_left_owner_only() {
    let mut graph = document(
        "    - id: tls_key\n      type: file\n      params:\n        path: /etc/ssl/private/web.key\n",
    );
    secret_in_param(&mut graph, "tls_key", "content", "tls_key_secret");
    let manifest = emit(&graph).artifact.files["meridian-secrets.json"].clone();
    assert!(manifest.contains("\"mode\":\"0600\""), "{manifest}");
}

#[test]
fn a_secret_anywhere_but_a_files_content_is_refused() {
    let mut graph = document(
        "    - id: run\n      type: exec\n      params:\n        command: /usr/bin/tool\n",
    );
    secret_in_param(&mut graph, "run", "command", "a_secret");
    let err = CloudInit
        .emit(&graph, &Data::new())
        .expect_err("a secret outside a file's content is refused");
    assert_eq!(err.rule, "secret-not-deliverable");
}

#[test]
fn a_secret_file_with_a_world_readable_mode_is_refused() {
    let mut graph = document(
        "    - id: tls_key\n      type: file\n      params:\n        path: /etc/ssl/private/web.key\n        mode: \"0644\"\n",
    );
    secret_in_param(&mut graph, "tls_key", "content", "tls_key_secret");
    let err = CloudInit
        .emit(&graph, &Data::new())
        .expect_err("a mode anyone can read is refused for a secret");
    assert_eq!(err.rule, "secret-not-deliverable");
    assert!(
        err.msg.contains("\"0644\""),
        "the message names the mode: {}",
        err.msg
    );

    // A group bit is the service group's business, so 0640 compiles.
    let mut group_readable = document(
        "    - id: tls_key\n      type: file\n      params:\n        path: /etc/ssl/private/web.key\n        mode: \"0640\"\n",
    );
    secret_in_param(&mut group_readable, "tls_key", "content", "tls_key_secret");
    let manifest = emit(&group_readable).artifact.files["meridian-secrets.json"].clone();
    assert!(manifest.contains("\"mode\":\"0640\""), "{manifest}");
}
