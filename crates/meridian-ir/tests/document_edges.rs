//! `dependsOn` and `notifies` entries that name a resource of another
//! document with `document:` (issue 262).

use meridian_ir::{parse, Bundle};

fn rs(name: &str, resources: &str) -> String {
    format!(
        "apiVersion: meridian/v1\nkind: ResourceSet\nmetadata: {{name: {name}}}\nspec:\n  \
         target: ansible\n  targetHost: {{from: inline, host: h1}}\n  resources:\n{resources}"
    )
}

fn bundle(documents: &[String]) -> Bundle {
    let text = documents.join("---\n");
    Bundle::new(parse("site.yaml", text.as_bytes()).unwrap_or_else(|e| panic!("parse: {e}")))
}

fn errors(documents: &[String]) -> String {
    bundle(documents).validate().unwrap_err().to_string()
}

const WEB: &str = "    - id: nginx\n      type: service\n";

fn notifier(entry: &str) -> String {
    rs(
        "secrets",
        &format!("    - id: cert\n      type: file\n      {entry}\n"),
    )
}

#[test]
fn an_entry_naming_a_resource_of_another_document_is_accepted() {
    let b = bundle(&[
        rs("web", WEB),
        notifier("notifies: [{document: web, resource: nginx, action: restart}]"),
    ]);
    b.validate().unwrap();
    let cert = &b.resource_set("secrets").unwrap().spec.resources[0];
    assert_eq!(cert.notifies[0].document, "web");
    assert!(cert.notifies[0].crosses());
}

#[test]
fn the_notified_document_waits_on_the_notifier() {
    let b = bundle(&[
        rs("web", WEB),
        notifier("notifies: [{document: web, resource: nginx, action: restart}]"),
    ]);
    let web = &b.documents[0];
    let needs: Vec<&str> = b.needs(web).iter().map(|d| d.name()).collect();
    assert_eq!(needs, ["secrets"]);
}

#[test]
fn a_document_waits_on_the_one_it_depends_on() {
    let b = bundle(&[
        notifier("dependsOn: [{document: web, resource: nginx}]"),
        rs("web", WEB),
    ]);
    let secrets = &b.documents[0];
    let needs: Vec<&str> = b.needs(secrets).iter().map(|d| d.name()).collect();
    assert_eq!(needs, ["web"]);
}

#[test]
fn an_unknown_document_or_resource_is_refused() {
    let err = errors(&[
        rs("web", WEB),
        notifier("dependsOn: [{document: nowhere, resource: nginx}]"),
    ]);
    assert!(
        err.contains(r#"no document named "nowhere" is loaded"#),
        "{err}"
    );
    let err = errors(&[
        rs("web", WEB),
        notifier("notifies: [{document: web, resource: apache, action: restart}]"),
    ]);
    assert!(
        err.contains(r#"ResourceSet "web" declares no resource "apache""#),
        "{err}"
    );
}

#[test]
fn naming_its_own_document_is_refused() {
    let err = errors(&[notifier(
        "notifies: [{document: secrets, resource: cert, action: restart}]",
    )]);
    assert!(err.contains(r#""secrets" is this document"#), "{err}");
}

#[test]
fn a_local_resource_of_the_same_id_is_not_confused_with_the_other_one() {
    // `nginx` is not declared in `secrets`; the entry names web's.
    bundle(&[
        rs("web", WEB),
        notifier("dependsOn: [{document: web, resource: nginx}]"),
    ])
    .validate()
    .unwrap();
}

#[test]
fn a_notify_on_a_document_the_notifier_waits_on_is_refused() {
    // web is applied first because secrets depends on it, so its stage has
    // run before cert changes: the notify could never run.
    let err = errors(&[
        rs("web", WEB),
        rs(
            "secrets",
            "    - id: cert\n      type: file\n      dependsOn: [{document: web, resource: nginx}]\n      notifies: [{document: web, resource: nginx, action: restart}]\n",
        ),
    ]);
    assert!(err.contains("wait on each other"), "{err}");
    assert!(err.contains("notifies one of its resources"), "{err}");
}

#[test]
fn a_name_shared_by_both_kinds_is_refused_as_ambiguous() {
    let infra = "apiVersion: meridian/v1\nkind: Infrastructure\nmetadata: {name: web}\nspec:\n  \
                 target: terraform\n  resources:\n    - id: vm\n      type: aws_instance\n"
        .to_owned();
    let err = errors(&[
        rs("web", WEB),
        infra,
        notifier("dependsOn: [{document: web, resource: nginx}]"),
    ]);
    assert!(err.contains("which one is meant cannot be told"), "{err}");
}
