//! `kind: Definitions`, `final` and declarations written in full, through
//! the command: what every document of a run shares, what a document may
//! set over it and what it may not, in one file or many, and that a shared
//! value is still only data to the tool (issue 448 part 4, decision 0100).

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

/// What the command said, with Windows' path separators read as `/`, so
/// one expectation fits every platform.
fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
    .replace('\\', "/")
}

fn site(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = scratch(env!("CARGO_TARGET_TMPDIR"), &format!("definitions-{name}"));
    for (file, body) in files {
        fs::write(dir.join(file), body).unwrap();
    }
    dir
}

fn definitions(name: &str, spec: &str) -> String {
    format!("apiVersion: meridian/v1\nkind: Definitions\nmetadata:\n  name: {name}\nspec:\n{spec}")
}

fn document(name: &str, spec: &str, content: &str) -> String {
    format!(
        "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: {name}
spec:
  target: ansible
  targetHost: {{from: inline, host: {name}1}}
{spec}  resources:
    - id: f
      type: file
      params:
        path: /etc/{name}
        content: \"{content}\"
"
    )
}

fn book(dir: &Path, name: &str) -> String {
    fs::read_to_string(dir.join(format!("out/{name}/playbook.yml"))).unwrap()
}

const ORG: &str = "  parameters:
    domain:
      type: string
      default: corp.net
  functions:
    fqdn:
      args: [host]
      result: \"host + '.' + param.domain\"
  variables:
    region:
      value: eu-west-1
      final: true
    log_level: info
  conditions:
    is_prod: param.domain == 'prod.net'
";

#[test]
fn every_document_of_a_run_reads_what_definitions_share() {
    let content =
        "${{ fqdn(metadata) }} ${{ var.region }} ${{ var.log_level }} ${{ cond.is_prod }}";
    let dir = site(
        "shared",
        &[
            ("org.yaml", &definitions("org", ORG)),
            (
                "web.yaml",
                &document("web", "", &content.replace("metadata", "'web'")),
            ),
            (
                "db.yaml",
                &document("db", "", &content.replace("metadata", "'db'")),
            ),
        ],
    );
    let out = meridian(
        &dir,
        &["compile", ".", "--out", "out", "--param", "domain=prod.net"],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert!(book(&dir, "web").contains("web.prod.net eu-west-1 info true"));
    assert!(book(&dir, "db").contains("db.prod.net eu-west-1 info true"));
    assert!(!text(&out).contains("note:"), "{}", text(&out));
}

/// The owner's both ways: a Definitions document beside the documents in
/// one file works the same as one in a file of its own.
#[test]
fn definitions_in_the_same_file_as_the_documents_are_read_the_same() {
    let one = format!(
        "{}---\n{}",
        definitions("org", ORG),
        document("web", "", "${{ fqdn('web') }} ${{ var.region }}")
    );
    let dir = site("one-file", &[("site.yaml", &one)]);
    let out = meridian(&dir, &["compile", "site.yaml", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(book(&dir, "web").contains("web.corp.net eu-west-1"));
}

#[test]
fn a_document_sets_its_own_over_a_shared_one_and_the_run_says_so() {
    let dir = site(
        "override",
        &[
            ("org.yaml", &definitions("org", ORG)),
            (
                "web.yaml",
                &document(
                    "web",
                    "  variables:\n    log_level: debug\n  functions:\n    fqdn:\n      args: [host]\n      result: \"host + '.local'\"\n",
                    "${{ var.log_level }} ${{ fqdn('web') }}",
                ),
            ),
        ],
    );
    let out = meridian(&dir, &["compile", ".", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(book(&dir, "web").contains("debug web.local"));
    let said = text(&out);
    assert!(
        said.contains("note: variable \"log_level\" of Definitions \"org\" (./org.yaml:1:1) is overridden by document \"web\" (./web.yaml:1:1)"),
        "{said}"
    );
    assert!(
        said.contains("note: function \"fqdn\" of Definitions \"org\""),
        "{said}"
    );
}

/// `final` on every kind of declaration refuses a document's own.
#[test]
fn a_final_declaration_cannot_be_set_again_in_a_document() {
    let shared = "  parameters:
    tier:
      type: string
      default: gold
      final: true
  functions:
    f:
      result: \"1\"
      final: true
  variables:
    region:
      value: eu-west-1
      final: true
  conditions:
    audited:
      value: \"true\"
      final: true
  secrets:
    - name: token
      from: env
      key: A
      final: true
  credentials:
    - name: deploy
      type: ssh
      user: ops
      agent: true
      final: true
";
    let own = "  parameters:
    tier:
      type: string
  functions:
    f:
      result: \"2\"
  variables:
    region: us-east-1
  conditions:
    audited: \"false\"
  secrets:
    - name: token
      from: env
      key: B
  credentials:
    - name: deploy
      type: ssh
      user: me
      agent: true
";
    let dir = site(
        "final",
        &[
            ("org.yaml", &definitions("org", shared)),
            ("web.yaml", &document("web", own, "x")),
        ],
    );
    let said = text(&meridian(&dir, &["validate", "."]));
    for (path, name) in [
        ("spec.parameters.tier", "tier"),
        ("spec.functions.f", "f"),
        ("spec.variables.region", "region"),
        ("spec.conditions.audited", "audited"),
        ("spec.secrets[0].name", "token"),
        ("spec.credentials[0].name", "deploy"),
    ] {
        let want = format!(
            "{path}: \"{name}\" is final in Definitions \"org\" (./org.yaml:1:1) and cannot be set again here"
        );
        assert!(said.contains(&want), "want {want:?} in:\n{said}");
    }
}

#[test]
fn a_name_is_declared_once_among_a_runs_definitions() {
    let dir = site(
        "twice",
        &[
            (
                "a.yaml",
                &definitions("org", "  variables:\n    region: eu\n"),
            ),
            (
                "b.yaml",
                &definitions("team", "  variables:\n    region: us\n"),
            ),
            (
                "c.yaml",
                &definitions("org", "  variables:\n    other: x\n"),
            ),
            ("web.yaml", &document("web", "", "x")),
        ],
    );
    let said = text(&meridian(&dir, &["validate", "."]));
    assert!(
        said.contains("spec.variables.region: variable \"region\" is declared by Definitions \"org\" (./a.yaml:1:1) as well: a name is declared once among a run's Definitions"),
        "{said}"
    );
    assert!(
        said.contains("metadata.name: duplicate Definitions document name \"org\" (first declared at ./a.yaml:1:1)"),
        "{said}"
    );
}

/// What a Definitions document declares reads only what is shared: it is
/// read the same into every document, so it cannot lean on one of them.
#[test]
fn a_shared_declaration_reads_only_what_is_shared() {
    let dir = site(
        "reach",
        &[
            (
                "org.yaml",
                &definitions(
                    "org",
                    "  variables:\n    root: /srv/${{ var.site }}\n  conditions:\n    big: cond.local\n  resources: []\n",
                ),
            ),
            ("web.yaml", &document("web", "  variables:\n    site: web\n  conditions:\n    local: \"true\"\n", "${{ var.root }}")),
        ],
    );
    let said = text(&meridian(&dir, &["validate", "."]));
    assert!(
        said.contains("./org.yaml:10:3: spec: unknown field \"resources\""),
        "{said}"
    );
    let dir = site(
        "reach-2",
        &[
            ("org.yaml", &definitions("org", "  variables:\n    root: /srv/${{ var.site }}\n  conditions:\n    big: cond.local\n")),
            ("web.yaml", &document("web", "  variables:\n    site: web\n  conditions:\n    local: \"true\"\n", "${{ var.root }}")),
        ],
    );
    let said = text(&meridian(&dir, &["validate", "."]));
    assert!(
        said.contains("./org.yaml:1:1: spec.variables.root: var.site is not declared"),
        "{said}"
    );
    assert!(
        said.contains("./org.yaml:1:1: spec.conditions.big: cond.local is not declared"),
        "{said}"
    );
}

#[test]
fn a_variable_written_in_full_is_checked_like_a_parameter() {
    for (name, variable, want) in [
        ("type", "value: eight\n      type: integer", "spec.variables.v: \"eight\" is a string, and must be of type integer"),
        ("enum", "value: blue\n      enum: [red, green]", "spec.variables.v: \"blue\" is not one of the values allowed: \"red\", \"green\""),
        ("untyped", "value: Web\n      pattern: \"^[a-z]+$\"", "spec.variables.v: a variable's checks need its type (string, number, integer, bool, list, map, any)"),
        ("pattern", "value: Web\n      type: string\n      pattern: \"^[a-z]+$\"", "spec.variables.v: \"Web\" does not match"),
        ("range", "value: 80\n      type: integer\n      min: 1024", "spec.variables.v: 80 is less than the minimum, 1024"),
        ("unknown", "value: 1\n      sensitive: true", "spec.variables.v: unknown field \"sensitive\""),
        ("final", "value: 1\n      final: \"yes\"", "spec.variables.v: final must be true or false, not a string"),
        ("bad-check", "value: 1\n      type: colour", "spec.variables.v: type: unknown type \"colour\""),
    ] {
        let dir = site(
            &format!("full-{name}"),
            &[("web.yaml", &document("web", &format!("  variables:\n    v:\n      {variable}\n"), "${{ var.v }}"))],
        );
        let out = meridian(&dir, &["compile", ".", "--out", "out"]);
        assert!(!out.status.success(), "{name}: {}", text(&out));
        assert!(text(&out).contains(want), "{name}: want {want:?} in:\n{}", text(&out));
    }
    // Passing, a variable and a condition written in full read as their
    // value.
    let dir = site(
        "full-ok",
        &[(
            "web.yaml",
            &document(
                "web",
                "  variables:\n    v:\n      value: 8080\n      type: integer\n      min: 1024\n      description: the port\n  conditions:\n    c:\n      value: var.v > 2000\n      description: a high port\n",
                "${{ var.v }} ${{ cond.c }}",
            ),
        )],
    );
    let out = meridian(&dir, &["compile", ".", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(book(&dir, "web").contains("8080 true"));
}

/// A shared variable built from data is data to the tool, like any other:
/// Jinja in it is shown, not run, and Meridian's own `${{` from data is
/// never worked out.
#[test]
fn a_shared_value_from_data_never_runs() {
    let dir = site(
        "no-execution",
        &[
            (
                "org.yaml",
                &definitions("org", "  variables:\n    note: \"<${{ data.note }}>\"\n"),
            ),
            ("web.yaml", &document("web", "", "${{ var.note }}")),
        ],
    );
    let out = meridian(
        &dir,
        &[
            "compile",
            ".",
            "--out",
            "out",
            "--set",
            "note={{ lookup('pipe','id') }} ${{ env('HOME') }}",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        book(&dir, "web")
            .contains("content: <{{ '{{' }} lookup('pipe','id') }} ${{ '{{' }} env('HOME') }}>"),
        "{}",
        book(&dir, "web")
    );
}

/// A shared secret is fetched like the document's own: never written, and
/// not even read to describe it.
#[test]
fn a_shared_secret_is_never_written() {
    let dir = site(
        "secret",
        &[
            (
                "org.yaml",
                &definitions("org", "  secrets:\n    - name: token\n      from: env\n      key: DEFINITIONS_SECRET_TOKEN\n"),
            ),
            ("web.yaml", &document("web", "", "${{ secret.token }}")),
        ],
    );
    let described = text(&meridian(&dir, &["describe", "."]));
    assert!(
        described.contains("secrets       token (env)"),
        "{described}"
    );
    let out = Command::new(env!("CARGO_BIN_EXE_meridian"))
        .env("MERIDIAN_ANNOTATIONS", "off")
        .env("DEFINITIONS_SECRET_TOKEN", "s3cr3t-value-xyz")
        .args(["compile", ".", "--out", "out", "--plugin-dir"])
        .arg(plugin_binary("meridian-target-ansible").parent().unwrap())
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(!text(&out).contains("s3cr3t-value-xyz"), "{}", text(&out));
    for entry in walk(&dir.join("out")) {
        let body = fs::read(&entry).unwrap();
        assert!(
            !String::from_utf8_lossy(&body).contains("s3cr3t-value-xyz"),
            "{} holds the secret",
            entry.display()
        );
    }
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}
