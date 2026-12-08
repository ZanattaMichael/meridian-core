//! The teardown a configuration management document stores compiles on the
//! target that will run it.
//!
//! `apply` writes the document's inverse beside the source and `destroy`
//! compiles that stored document in place of the source (decision 0062). So a
//! generated teardown that does not compile makes its document impossible to
//! destroy: the stage fails, nothing is removed, and there is no fallback to
//! the target's own inverse. The generator, `meridian_ir::teardown`, names the
//! params the tool needs to find what it made; this test holds that what it
//! writes is a document each target accepts.
//!
//! The fixture is the shared configuration management dialect, so the same
//! text is compiled by each of the five targets that take it. `dsc` takes none
//! of those types (#91), so a DSC document has no resource the inverse can
//! express and stores no teardown at all — held by the last test.

mod support;

use meridian_ir::Document;
use meridian_plugin_testkit::graph_from_text;

/// A yum repository: the format all five shared-dialect targets take.
const YUM: &str = "        format: yum
        url: https://packages.example.com/rpm";

/// An apt repository: refused by Puppet and OpenVox, which have no built-in
/// apt source, and taken by the other three.
const APT: &str = "        format: apt
        url: https://packages.example.com/debian
        distribution: bookworm";

/// A document in the shared dialect: a `cron` and a `packageRepository` beside
/// a package, a file and a service. `{repository}` is the repository's params,
/// four spaces deeper than `params:`.
fn source(repository: &str) -> String {
    format!(
        r#"apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
spec:
  target: ansible
  targetHost:
    from: inline
    host: web01.example.com
  resources:
    - id: job
      type: cron
      params:
        name: nightly
        user: deploy
        command: /usr/local/bin/backup
    - id: repo
      type: packageRepository
      params:
        name: nginx
{repository}
    - id: pkg
      type: package
      params:
        name: nginx
    - id: conf
      type: file
      params:
        path: /etc/nginx/conf.d/site.conf
        content: "server {{}}"
    - id: svc
      type: service
      params:
        name: nginx
"#
    )
}

/// The teardown Meridian stores for `text`, on `target`.
fn stored_for(text: &str, target: &str) -> String {
    let mut documents = meridian_ir::parse("site.yaml", text.as_bytes())
        .unwrap_or_else(|e| panic!("parsing site.yaml: {e}"));
    let document = documents.first_mut().expect("one document");
    let Document::ResourceSet(set) = document else {
        panic!("site.yaml should hold a ResourceSet");
    };
    set.spec.target = target.to_owned();
    let (inverse, kept) = meridian_ir::teardown_document(set)
        .unwrap_or_else(|| panic!("{target} stores a teardown for this document"));
    assert!(kept.is_empty(), "{target} keeps {kept:?}");
    inverse
}

/// Compiles the stored teardown of `text` on `target`, failing with the
/// refusal and the document when it is refused.
fn compiles(text: &str, target: &str) {
    let inverse = stored_for(text, target);
    let graph = graph_from_text(&format!("{target}.teardown.yaml"), &inverse, target);
    match support::emitter(target).emit(&graph, &support::no_data()) {
        Ok(_) => {}
        Err(refusal) => {
            panic!("the teardown stored for `{target}` does not compile: {refusal:?}\n{inverse}")
        }
    }
}

#[test]
fn the_stored_teardown_compiles_on_every_target_that_takes_the_shared_types() {
    for target in ["ansible", "chef", "openvox", "puppet", "salt"] {
        compiles(&source(YUM), target);
    }
}

#[test]
fn the_stored_apt_repository_teardown_compiles_where_apt_is_taken() {
    for target in ["ansible", "chef", "salt"] {
        compiles(&source(APT), target);
    }
}

#[test]
fn a_document_with_no_invertible_resource_stores_no_teardown() {
    // A native DSC type has an absent state only DSC's own schema names, so
    // Meridian leaves it in place and a DSC document has nothing to invert.
    // An empty `resources:` list is not a document, so none is written and
    // the target's own destroy runs instead, naming what it cannot remove.
    let text = r#"apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
spec:
  target: dsc
  targetHost:
    from: inline
    host: web01.example.com
  resources:
    - id: iis
      type: PSDscResources/WindowsFeature
      params:
        Name: Web-Server
        Ensure: Present
"#;
    let mut documents = meridian_ir::parse("web.yaml", text.as_bytes()).expect("web.yaml parses");
    let Document::ResourceSet(set) = &mut documents[0] else {
        panic!("web.yaml should hold a ResourceSet");
    };
    assert!(meridian_ir::teardown_document(set).is_none());
}
