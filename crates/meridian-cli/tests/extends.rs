//! `spec.extends`: one document written as an overlay on another of the run
//! (issue 448 part 6, decision 0106). Both may be in one file or in files
//! of their own; a chain is followed and a loop refused.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use meridian_plugin_testkit::{plugin_binary, scratch};

fn meridian(dir: &Path, args: &[&str]) -> Output {
    let ansible = plugin_binary("meridian-target-ansible");
    let mut command = Command::new(env!("CARGO_BIN_EXE_meridian"));
    command
        .env("MERIDIAN_ANNOTATIONS", "off")
        .args(args)
        .current_dir(dir);
    if args.first() == Some(&"compile") {
        command.arg("--plugin-dir").arg(ansible.parent().unwrap());
    }
    command.output().expect("meridian runs")
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
    .replace('\\', "/")
}

fn site(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = scratch(env!("CARGO_TARGET_TMPDIR"), &format!("extends-{name}"));
    for (path, body) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    dir
}

const BASE: &str = "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: base
  labels: {tier: web}
spec:
  target: ansible
  targetHost: {from: inline, host: web1}
  variables:
    port: 80
  resources:
    - id: nginx
      type: package
      params: {name: nginx}
    - id: conf
      type: file
      dependsOn: [{resource: nginx}]
      params:
        path: /etc/site.conf
        mode: \"0644\"
        content: \"port ${{ var.port }}\"
    - id: debug
      type: file
      params: {path: /etc/debug, content: on}
";

const PROD: &str = "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: prod
  labels: {env: prod}
spec:
  extends: base
  targetHost: {from: inline, host: prod1}
  variables:
    port: 443
  resources:
    - id: conf
      params:
        owner: www
    - id: debug
      remove: true
    - id: certbot
      type: package
      params: {name: certbot}
";

fn playbook(dir: &Path, name: &str) -> String {
    fs::read_to_string(dir.join(format!("out/{name}/playbook.yml"))).unwrap_or_default()
}

#[test]
fn an_overlay_in_its_own_file_merges_onto_its_base() {
    let dir = site("files", &[("base.yaml", BASE), ("prod.yaml", PROD)]);
    let out = meridian(&dir, &["compile", ".", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    // The base is extended, so it is not compiled on its own.
    assert!(!dir.join("out/base").exists(), "{}", text(&out));
    let book = playbook(&dir, "prod");
    // Variables: the overlay's entry is used over the base's.
    assert!(book.contains("port 443"), "{book}");
    // Params merge key by key: the base's mode stays, the overlay's owner joins.
    assert!(book.contains("0644") && book.contains("www"), "{book}");
    // remove drops one; a new id is added after the base's.
    assert!(!book.contains("/etc/debug"), "{book}");
    let (nginx, certbot) = (book.find("nginx").unwrap(), book.find("certbot").unwrap());
    assert!(nginx < certbot, "{book}");
    // The target host is the overlay's.
    assert!(
        fs::read_to_string(dir.join("out/prod/inventory.yml"))
            .or_else(|_| fs::read_to_string(dir.join("out/prod/inventory.ini")))
            .unwrap_or_default()
            .contains("prod1"),
        "{}",
        fs::read_dir(dir.join("out/prod"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(", ")
    );
}

#[test]
fn an_overlay_and_its_base_in_one_file_work_the_same() {
    let dir = site("one-file", &[("site.yaml", &format!("{BASE}---\n{PROD}"))]);
    let out = meridian(&dir, &["compile", "site.yaml", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    let book = playbook(&dir, "prod");
    assert!(book.contains("port 443") && book.contains("www"), "{book}");
    assert!(!dir.join("out/base").exists());
}

#[test]
fn a_chain_is_followed_and_each_layer_lays_over_the_last() {
    let staging = PROD
        .replace("name: prod", "name: staging")
        .replace("port: 443", "port: 8443");
    let canary = "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: canary
spec:
  extends: staging
  resources:
    - id: conf
      params: {mode: \"0600\"}
";
    let dir = site(
        "chain",
        &[
            ("base.yaml", BASE),
            ("staging.yaml", &staging),
            ("canary.yaml", canary),
        ],
    );
    let out = meridian(&dir, &["compile", ".", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(!dir.join("out/base").exists() && !dir.join("out/staging").exists());
    let book = playbook(&dir, "canary");
    assert!(book.contains("port 8443"), "{book}");
    assert!(book.contains("0600") && !book.contains("0644"), "{book}");
    assert!(book.contains("www") && book.contains("certbot"), "{book}");
}

#[test]
fn two_overlays_share_one_base() {
    let dev = PROD
        .replace("name: prod", "name: dev")
        .replace("port: 443", "port: 8080")
        .replace("host: prod1", "host: dev1");
    let dir = site(
        "two",
        &[("base.yaml", BASE), ("prod.yaml", PROD), ("dev.yaml", &dev)],
    );
    let out = meridian(&dir, &["compile", ".", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(playbook(&dir, "prod").contains("port 443"));
    assert!(playbook(&dir, "dev").contains("port 8080"));
}

#[test]
fn a_document_that_extends_nothing_is_unchanged() {
    let dir = site("none", &[("base.yaml", BASE)]);
    let out = meridian(&dir, &["compile", ".", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    let book = playbook(&dir, "base");
    assert!(
        book.contains("port 80") && book.contains("/etc/debug"),
        "{book}"
    );
}

#[test]
fn every_mistake_is_a_plain_error() {
    let infra = "apiVersion: meridian/v1
kind: Infrastructure
metadata:
  name: net
spec:
  target: terraform
  resources:
    - id: n
      type: aws_vpc
      params: {cidr_block: 10.0.0.0/16}
";
    let cases: &[(&str, String, &str)] = &[
        (
            "missing",
            PROD.replace("extends: base", "extends: nothing"),
            "\"nothing\": no document of that name is in the run",
        ),
        (
            "kind",
            PROD.replace("extends: base", "extends: net"),
            "\"net\" is a Infrastructure, and this document is a ResourceSet",
        ),
        (
            "remove-unknown",
            PROD.replace("id: debug\n      remove", "id: nope\n      remove"),
            "\"nope\": the document this one extends has no resource of that id",
        ),
        (
            "remove-with-more",
            PROD.replace(
                "id: debug\n      remove: true",
                "id: debug\n      remove: true\n      params: {path: /x}",
            ),
            "an entry that removes a resource gives only id and remove",
        ),
        (
            "remove-with-depends-on",
            PROD.replace(
                "id: debug\n      remove: true",
                "id: debug\n      remove: true\n      dependsOn: [{resource: nginx}]",
            ),
            "an entry that removes a resource gives only id and remove",
        ),
        (
            "include-on-an-existing-id",
            PROD.replace(
                "- id: conf\n      params:\n        owner: www",
                "- id: conf\n      include: data.more",
            ),
            "cannot give include",
        ),
        (
            "type",
            PROD.replace(
                "- id: conf\n      params:",
                "- id: conf\n      type: package\n      params:",
            ),
            "\"conf\" is a file in the document this one extends",
        ),
        (
            "remove-alone",
            PROD.replace("  extends: base\n", "  target: ansible\n"),
            "remove drops a resource of the document this one extends, and it extends none",
        ),
    ];
    for (name, prod, expected) in cases {
        let dir = site(
            &format!("mistake-{name}"),
            &[
                ("base.yaml", BASE),
                ("prod.yaml", prod),
                ("net.yaml", infra),
            ],
        );
        let out = meridian(&dir, &["validate", "base.yaml", "prod.yaml", "net.yaml"]);
        assert!(!out.status.success(), "{name}: {}", text(&out));
        assert!(text(&out).contains(expected), "{name}: {}", text(&out));
    }
}

#[test]
fn a_loop_is_refused_and_named() {
    // base extends b, b extends base.
    let base = BASE.replace("  target: ansible\n", "  extends: b\n  target: ansible\n");
    let b = PROD.replace("name: prod", "name: b");
    let dir = site("loop", &[("base.yaml", &base), ("b.yaml", &b)]);
    let out = meridian(&dir, &["validate", "base.yaml", "b.yaml"]);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("the documents extend each other in a loop"),
        "{}",
        text(&out)
    );
}

#[test]
fn an_overlay_cannot_bring_code_into_a_base_it_does_not_name() {
    // An overlay changes only the document it names; a document of the run
    // that it does not extend is compiled as written, so an overlay cannot
    // reach into another document's resources.
    let other = BASE.replace("name: base", "name: other");
    let dir = site(
        "reach",
        &[
            ("base.yaml", BASE),
            ("prod.yaml", PROD),
            ("other.yaml", &other),
        ],
    );
    let out = meridian(&dir, &["compile", ".", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    let book = playbook(&dir, "other");
    assert!(
        book.contains("port 80") && book.contains("/etc/debug"),
        "{book}"
    );
    assert!(!book.contains("www") && !book.contains("certbot"), "{book}");
}

#[test]
fn an_overlays_values_are_read_as_the_base_reads_its_own() {
    // An overlay's params go through the same expression rules as any
    // document's: a ${{ }} that reads a forbidden root is still refused.
    let prod = PROD.replace("owner: www", "owner: \"${{ env.HOME }}\"");
    let dir = site("rules", &[("base.yaml", BASE), ("prod.yaml", &prod)]);
    let out = meridian(&dir, &["compile", ".", "--out", "out"]);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(!playbook(&dir, "prod").contains(&std::env::var("HOME").unwrap_or("/root".into())));
}

#[test]
fn an_overlay_cannot_declare_again_what_its_base_marks_final() {
    // Each: what the base declares final, and the overlay's declaration.
    let cases: &[(&str, &str, &str, &str)] = &[
        (
            "parameter",
            "  parameters:\n    region: {type: string, default: eastus, final: true}\n",
            "  parameters:\n    region: {type: string, default: westus}\n",
            "parameter \"region\" is final in document \"base\"",
        ),
        (
            "variable",
            "  variables:\n    port: {value: 80, type: integer, final: true}\n",
            "  variables:\n    port: 443\n",
            "variable \"port\" is final in document \"base\"",
        ),
        (
            "condition",
            "  conditions:\n    audited: {value: \"true\", final: true}\n",
            "  conditions:\n    audited: \"false\"\n",
            "condition \"audited\" is final in document \"base\"",
        ),
        (
            "function",
            "  functions:\n    port_of: {args: [x], result: x, final: true}\n",
            "  functions:\n    port_of: {args: [x], result: 1}\n",
            "function \"port_of\" is final in document \"base\"",
        ),
    ];
    for (name, base_decl, over_decl, expected) in cases {
        let base = BASE.replace("  variables:\n    port: 80\n", base_decl);
        let prod = PROD.replace("  variables:\n    port: 443\n", over_decl);
        let dir = site(
            &format!("final-{name}"),
            &[("base.yaml", &base), ("prod.yaml", &prod)],
        );
        let out = meridian(&dir, &["validate", "base.yaml", "prod.yaml"]);
        assert!(!out.status.success(), "{name}: {}", text(&out));
        assert!(text(&out).contains(expected), "{name}: {}", text(&out));
    }
    // A chain keeps it: final in the first base, declared in the third.
    let base = BASE.replace(
        "  variables:\n    port: 80\n",
        "  parameters:\n    region: {type: string, default: eastus, final: true}\n  variables:\n    port: 80\n",
    );
    let mid = PROD.replace("name: prod", "name: mid");
    let top = PROD
        .replace("name: prod", "name: top")
        .replace("extends: base", "extends: mid")
        .replace("    - id: debug\n      remove: true\n", "")
        .replace(
            "  variables:\n    port: 443\n",
            "  parameters:\n    region: {type: string, default: westus}\n",
        );
    let dir = site(
        "final-chain",
        &[("base.yaml", &base), ("mid.yaml", &mid), ("top.yaml", &top)],
    );
    let out = meridian(&dir, &["validate", "base.yaml", "mid.yaml", "top.yaml"]);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("parameter \"region\" is final"),
        "{}",
        text(&out)
    );
    // What is not final is still overridden.
    let dir = site("final-not", &[("base.yaml", BASE), ("prod.yaml", PROD)]);
    let out = meridian(&dir, &["validate", "base.yaml", "prod.yaml"]);
    assert!(out.status.success(), "{}", text(&out));
}
