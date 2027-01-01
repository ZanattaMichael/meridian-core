//! Composites and functions a module ships, named `<module>::<name>`
//! (issue 448 part 5): found in the pinned module, sealed from the project
//! using them, and every mistake named.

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
}

fn write(dir: &Path, file: &str, body: &str) {
    let path = dir.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

const MODULE: &str = "apiVersion: meridian/v1
kind: Module
metadata:
  name: acme/web
  version: 1.0.0
";

const SITE: &str = "apiVersion: meridian/v1
kind: Composite
metadata:
  name: site
spec:
  parameters:
    name: {type: string}
  functions:
    conf:
      args: [n]
      result: \"format('/etc/nginx/%s.conf', n)\"
  resources:
    - id: vhost
      type: file
      params: {path: \"${{ conf(param.name) }}\", content: ok}
    - id: logs
      composite: logs
      with: {name: \"${{ param.name }}\"}
";

const LOGS: &str = "apiVersion: meridian/v1
kind: Composite
metadata:
  name: logs
spec:
  parameters:
    name: {type: string}
  resources:
    - id: dir
      type: file
      state: directory
      params: {path: \"/var/log/${{ param.name }}\"}
";

const FUNCTIONS: &str = "apiVersion: meridian/v1
kind: Definitions
metadata:
  name: acme-web-functions
spec:
  functions:
    port_files:
      args: [ports]
      result: \"map(ports, 'p', {id: format('port_%d', p), type: 'file', params: {path: format('/etc/ports/%d', p), content: 'open'}})\"
";

/// A project requiring the module `acme/web` from `web/`, installed, and
/// its document.
fn project(name: &str, module: &[(&str, &str)], document: &str) -> PathBuf {
    let dir = scratch(env!("CARGO_TARGET_TMPDIR"), &format!("shipped-{name}"));
    write(&dir, "web/meridian.yaml", MODULE);
    for (file, body) in module {
        write(&dir, &format!("web/{file}"), body);
    }
    write(
        &dir,
        "meridian.yaml",
        "apiVersion: meridian/v1
kind: Module
metadata:
  name: site
spec:
  modules:
    - name: acme/web
      path: web
",
    );
    let out = meridian(&dir, &["module", "install"]);
    assert!(out.status.success(), "{}", text(&out));
    write(
        &dir,
        "site.yaml",
        &format!(
            "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
spec:
  target: ansible
  targetHost: {{from: inline, host: web1}}
{document}"
        ),
    );
    dir
}

fn tasks(dir: &Path) -> Vec<String> {
    fs::read_to_string(dir.join("out/web/playbook.yml"))
        .unwrap()
        .lines()
        .filter_map(|l| l.strip_prefix("    - name: "))
        .map(str::to_owned)
        .collect()
}

#[test]
fn a_shipped_composite_and_function_are_used_by_name() {
    let dir = project(
        "use",
        &[
            ("composites/site.yaml", SITE),
            ("composites/logs.yaml", LOGS),
            ("functions/ports.yaml", FUNCTIONS),
        ],
        "  functions:
    port_files: {from: \"acme/web::port_files\"}
  resources:
    - id: shop
      composite: acme/web::site
      with: {name: shop}
    - include: port_files([22])
",
    );
    let out = meridian(&dir, &["compile", "site.yaml", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    // The module's composite names its sibling `logs` by its plain name.
    assert_eq!(tasks(&dir), ["shop_vhost", "shop_logs_dir", "port_22"]);
}

#[test]
fn a_project_without_the_module_is_told_what_it_has() {
    let dir = project(
        "unknown",
        &[
            ("composites/site.yaml", SITE),
            ("composites/logs.yaml", LOGS),
        ],
        "  functions:
    f: {from: \"acme/web::nope\"}
  resources:
    - id: shop
      composite: acme/other::site
",
    );
    let out = meridian(&dir, &["validate", "site.yaml"]);
    assert!(!out.status.success());
    let all = text(&out);
    assert!(
        all.contains("unknown function \"acme/web::nope\": no module of the project named \"acme/web\" ships functions"),
        "{all}"
    );
}

#[test]
fn a_project_cannot_name_its_own_composite_as_a_modules() {
    let dir = project(
        "impersonate",
        &[("composites/logs.yaml", LOGS)],
        "  resources:\n    - id: l\n      composite: acme/web::logs\n      with: {name: x}\n",
    );
    write(
        &dir,
        "fake.yaml",
        &LOGS.replace("name: logs", "name: acme/web::logs"),
    );
    let out = meridian(&dir, &["validate", "site.yaml", "fake.yaml"]);
    assert!(!out.status.success());
    assert!(
        text(&out).contains("\"acme/web::logs\": a name with :: names what a module ships"),
        "{}",
        text(&out)
    );
}

#[test]
fn an_unknown_shipped_composite_is_named() {
    let dir = project(
        "unknown-composite",
        &[
            ("composites/site.yaml", SITE),
            ("composites/logs.yaml", LOGS),
        ],
        "  resources:
    - id: shop
      composite: acme/web::nope
",
    );
    let out = meridian(&dir, &["validate", "site.yaml"]);
    assert!(!out.status.success());
    assert!(
        text(&out).contains("unknown composite \"acme/web::nope\""),
        "{}",
        text(&out)
    );
}

/// What a module ships means the same in every project: its functions do
/// not read the project's data, and its directories hold only their kind.
#[test]
fn a_module_cannot_ship_what_reads_the_project() {
    for (name, file, body, want) in [
        (
            "reads-data",
            "functions/f.yaml",
            FUNCTIONS.replace("map(ports,", "map(data.ports,"),
            "a shipped function reads only its arguments and meridian",
        ),
        (
            "other-kind",
            "composites/doc.yaml",
            "apiVersion: meridian/v1\nkind: ResourceSet\nmetadata:\n  name: x\nspec:\n  target: ansible\n  targetHost: {from: inline, host: h}\n  resources: []\n".to_owned(),
            "a module's composites/ holds only Composite documents",
        ),
        (
            "variables",
            "functions/f.yaml",
            FUNCTIONS.replace("spec:\n", "spec:\n  variables:\n    x: 1\n"),
            "holds only functions",
        ),
    ] {
        let dir = project(
            name,
            &[(file, &body)],
            "  functions:\n    port_files: {from: \"acme/web::port_files\"}\n  resources: []\n",
        );
        let out = meridian(&dir, &["validate", "site.yaml"]);
        assert!(!out.status.success(), "{name}: {}", text(&out));
        assert!(text(&out).contains(want), "{name}: {}", text(&out));
    }
}

/// A project that names nothing a module ships never opens its modules:
/// one with no lockfile still runs.
#[test]
fn modules_are_opened_only_when_something_shipped_is_named() {
    let dir = scratch(env!("CARGO_TARGET_TMPDIR"), "shipped-not-opened");
    write(
        &dir,
        "meridian.yaml",
        "apiVersion: meridian/v1\nkind: Module\nmetadata:\n  name: site\nspec:\n  modules:\n    - name: acme/web\n      path: web\n",
    );
    write(
        &dir,
        "site.yaml",
        "apiVersion: meridian/v1\nkind: ResourceSet\nmetadata:\n  name: web\nspec:\n  target: ansible\n  targetHost: {from: inline, host: web1}\n  resources:\n    - id: f\n      type: file\n      params: {path: /x, content: x}\n",
    );
    let out = meridian(&dir, &["validate", "site.yaml"]);
    assert!(out.status.success(), "{}", text(&out));
    write(
        &dir,
        "site.yaml",
        "apiVersion: meridian/v1\nkind: ResourceSet\nmetadata:\n  name: web\nspec:\n  target: ansible\n  targetHost: {from: inline, host: web1}\n  resources:\n    - id: s\n      composite: acme/web::site\n",
    );
    let out = meridian(&dir, &["validate", "site.yaml"]);
    assert!(!out.status.success());
    assert!(
        text(&out).contains("meridian module install"),
        "{}",
        text(&out)
    );
}
