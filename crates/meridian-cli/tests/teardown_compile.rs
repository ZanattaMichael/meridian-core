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

/// An apt repository with a non-default component list. Salt names the
/// repository by its whole source line, so the list is part of the identity.
const APT_COMPONENTS: &str = "        format: apt
        url: https://packages.example.com/debian
        distribution: bookworm
        components: [main, contrib]";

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
    - id: data
      type: mount
      params:
        path: /srv/data
        device: UUID=3e6be9de-8139-4a1b-9106-a43f08d823a6
        fstype: ext4
        options: defaults,noatime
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
        // The components list is carried too, so each target must accept it
        // in the absent state.
        compiles(&source(APT_COMPONENTS), target);
    }
}

/// The `name` a Salt `pkgrepo` state carries: the source line the repository
/// is known by, forward and absent alike.
fn pkgrepo_name(artifact: &meridian_sdk::Artifact, function: &str) -> String {
    let state = format!("pkgrepo.{function}:");
    for content in artifact.files.values() {
        let mut lines = content.lines();
        while let Some(line) = lines.next() {
            if !line.trim_start().starts_with(&state) {
                continue;
            }
            for arg in lines.by_ref() {
                let trimmed = arg.trim_start();
                if let Some(name) = trimmed.strip_prefix("- name:") {
                    return name.trim().to_owned();
                }
                // Past the state's own arguments.
                if !trimmed.is_empty() && !trimmed.starts_with('-') {
                    break;
                }
            }
        }
    }
    panic!("no `{state}` state in the artifact: {artifact:?}");
}

/// The artifact `text` compiles to on `target`.
fn artifact_of(text: &str, target: &str) -> meridian_sdk::Artifact {
    let graph = graph_from_text("site.yaml", text, target);
    support::emitter(target)
        .emit(&graph, &support::no_data())
        .unwrap_or_else(|refusal| panic!("`{target}` refuses the source: {refusal:?}\n{text}"))
        .artifact
}

/// Salt names an apt repository by its whole source line, components
/// included, so the absent state must name the line the forward state wrote:
/// a teardown that named a different line would remove nothing and report
/// success.
#[test]
fn the_stored_apt_teardown_names_the_line_the_forward_state_wrote() {
    let text = source(APT_COMPONENTS);
    let forward = artifact_of(&text, "salt");
    let inverse = stored_for(&text, "salt");
    let teardown = artifact_of(&inverse, "salt");
    let wrote = pkgrepo_name(&forward, "managed");
    assert_eq!(
        pkgrepo_name(&teardown, "absent"),
        wrote,
        "the teardown names another line than the forward state wrote"
    );
    assert!(wrote.ends_with(" main contrib"), "{wrote}");
}

/// The `state:` of every `ansible.posix.mount` task in a playbook, in order.
fn mount_states(playbook: &str) -> Vec<String> {
    let mut states = Vec::new();
    let mut in_mount = false;
    for line in playbook.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("- name:") {
            in_mount = false;
        }
        if trimmed == "ansible.posix.mount:" {
            in_mount = true;
        } else if in_mount {
            if let Some(state) = trimmed.strip_prefix("state: ") {
                states.push(state.to_owned());
            }
        }
    }
    states
}

#[test]
fn the_stored_teardown_of_a_mount_keeps_the_mount_point() {
    // The generator names a `mount` as `absent`, because the shared type has
    // no state that means "out of /etc/fstab, mount point kept" (#340). The
    // Ansible plugin compiles that `absent` to the pair its own inverse
    // writes, so a document destroyed from its stored teardown reaches the
    // same end state as one destroyed through the target's own inverse — and
    // the mount point is not removed.
    let inverse = stored_for(&source(YUM), "ansible");
    assert!(
        inverse.contains("state: absent"),
        "the generator names the mount absent: {inverse}"
    );
    let artifact = artifact_of(&inverse, "ansible");
    let playbook = &artifact.files["playbook.yml"];
    // The mount is unmounted and then taken out of /etc/fstab, and nothing
    // names `state: absent` for it, which would remove `/srv/data` as well.
    assert_eq!(
        mount_states(playbook),
        ["unmounted", "absent_from_fstab"],
        "{playbook}"
    );
    assert_eq!(playbook.matches("path: /srv/data").count(), 2, "{playbook}");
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

#[test]
fn a_forced_mount_stores_a_teardown_without_the_force() {
    // `force` is accepted only with `absent`, so a document that carried it
    // already removed the mount point when it was applied, and a stored
    // teardown never carries it (decisions 0062 and 0099). A user who wants
    // the point gone at destroy adds `force: true` to the stored file by hand.
    let text = r#"apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
spec:
  target: ansible
  targetHost:
    from: inline
    host: web01.example.com
  resources:
    - id: data
      type: mount
      state: absent
      params:
        path: /srv/data
        force: true
"#;
    let inverse = stored_for(text, "ansible");
    assert!(
        !inverse.contains("force"),
        "the stored teardown carries no force: {inverse}"
    );
    // The teardown therefore compiles to the pair that keeps the point, not
    // to the module's own removal.
    let artifact = artifact_of(&inverse, "ansible");
    let playbook = &artifact.files["playbook.yml"];
    assert_eq!(
        mount_states(playbook),
        ["unmounted", "absent_from_fstab"],
        "{playbook}"
    );
}
