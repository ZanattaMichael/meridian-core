//! `kind: Inventory` and `spec.endpoints`: one ResourceSet run on many
//! hosts, one instance `<document>@<endpoint>` each, reading `endpoint.*`
//! (issue 448 part 6, decision 0108).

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
    let dir = scratch(env!("CARGO_TARGET_TMPDIR"), &format!("inventory-{name}"));
    for (path, body) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    dir
}

const INVENTORY: &str = "apiVersion: meridian/v1
kind: Inventory
metadata:
  name: prod
spec:
  endpoints:
    - name: web01
      address: 10.0.1.11
      labels: {role: web, os: debian}
      vars: {rack: a}
    - name: web02
      labels: {role: web, os: alpine}
    - name: db01
      address: db01.internal
      labels: {role: db, os: debian}
  groups:
    - name: web
      selector: role=web
      vars: {http_port: 80, rack: z}
    - name: edge
      members: [web02]
      vars: {http_port: 8080}
";

fn document(endpoints: &str) -> String {
    format!(
        "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: webserver
  labels: {{tier: web}}
spec:
  target: ansible
  endpoints:
{endpoints}  resources:
    - id: motd
      type: file
      params:
        path: /etc/motd
        content: \"${{{{ endpoint.name }}}} ${{{{ endpoint.address }}}} ${{{{ endpoint.vars.rack ?? '-' }}}} ${{{{ endpoint.vars.http_port ?? '-' }}}} ${{{{ endpoint.labels.os }}}} ${{{{ join(endpoint.groups, '+') }}}}\"
"
    )
}

fn playbook(dir: &Path, name: &str) -> String {
    fs::read_to_string(dir.join(format!("out/{name}/playbook.yml"))).unwrap_or_default()
}

fn content(dir: &Path, name: &str) -> String {
    playbook(dir, name)
        .lines()
        .find_map(|l| l.trim().strip_prefix("content: "))
        .unwrap_or_default()
        .to_owned()
}

fn instances(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir.join("out"))
        .map(|d| {
            d.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

#[test]
fn one_instance_per_endpoint_each_reading_its_own_endpoint() {
    let dir = site(
        "groups",
        &[
            ("inventory.yaml", INVENTORY),
            ("web.yaml", &document("    groups: [web]\n")),
        ],
    );
    let out = meridian(&dir, &["compile", ".", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(instances(&dir), ["webserver@web01", "webserver@web02"]);
    // The endpoint's vars over its groups', in the order the groups are written.
    assert_eq!(
        content(&dir, "webserver@web01"),
        "web01 10.0.1.11 a 80 debian web"
    );
    assert_eq!(
        content(&dir, "webserver@web02"),
        "web02 web02 z 8080 alpine web+edge"
    );
    // The address is the host; with none, the name.
    assert!(playbook(&dir, "webserver@web01").contains("hosts: 10.0.1.11"));
    assert!(playbook(&dir, "webserver@web02").contains("hosts: web02"));
}

#[test]
fn names_groups_and_a_selector_combine() {
    for (name, endpoints, want) in [
        ("names", "    names: [db01]\n", vec!["webserver@db01"]),
        (
            "names-and-groups",
            "    names: [db01]\n    groups: [edge]\n",
            vec!["webserver@db01", "webserver@web02"],
        ),
        (
            "narrowed",
            "    groups: [web]\n    selector: os=debian\n",
            vec!["webserver@web01"],
        ),
        (
            "selector-alone",
            "    selector: os=debian\n",
            vec!["webserver@db01", "webserver@web01"],
        ),
    ] {
        let dir = site(
            &format!("select-{name}"),
            &[
                ("inventory.yaml", INVENTORY),
                ("web.yaml", &document(endpoints)),
            ],
        );
        let out = meridian(&dir, &["compile", ".", "--out", "out"]);
        assert!(out.status.success(), "{name}: {}", text(&out));
        assert_eq!(instances(&dir), want, "{name}");
    }
}

#[test]
fn one_file_works_as_a_directory_does() {
    let one = format!("{INVENTORY}---\n{}", document("    groups: [web]\n"));
    let dir = site("one-file", &[("site.yaml", &one)]);
    let out = meridian(&dir, &["compile", "site.yaml", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(instances(&dir), ["webserver@web01", "webserver@web02"]);
    assert_eq!(
        content(&dir, "webserver@web02"),
        "web02 web02 z 8080 alpine web+edge"
    );
}

#[test]
fn a_label_selector_chooses_instances_by_their_endpoints_labels() {
    let dir = site(
        "label",
        &[
            ("inventory.yaml", INVENTORY),
            ("web.yaml", &document("    groups: [web]\n")),
        ],
    );
    let out = meridian(&dir, &["compile", ".", "--out", "out", "-l", "os=alpine"]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(instances(&dir), ["webserver@web02"]);
    // The document's own labels are kept, and win over an endpoint's.
    let out = meridian(&dir, &["compile", ".", "--out", "out2", "-l", "tier=web"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("webserver@web01") && text(&out).contains("webserver@web02"));
}

/// A test site's files, by path.
type Files = Vec<(&'static str, String)>;

#[test]
fn every_mistake_is_a_plain_error() {
    let two = INVENTORY.replace("name: prod", "name: other");
    let cases: Vec<(&str, Files, &str)> = vec![
        (
            "no-inventory",
            vec![("web.yaml", document("    groups: [web]\n"))],
            "the run has no Inventory",
        ),
        (
            "both",
            vec![
                ("inventory.yaml", INVENTORY.to_owned()),
                (
                    "web.yaml",
                    document("    groups: [web]\n").replace(
                        "  endpoints:",
                        "  targetHost: {from: inline, host: x}\n  endpoints:",
                    ),
                ),
            ],
            "a document runs on its targetHost or on endpoints, not both",
        ),
        (
            "unknown-name",
            vec![
                ("inventory.yaml", INVENTORY.to_owned()),
                ("web.yaml", document("    names: [web09]\n")),
            ],
            "\"web09\": the inventory \"prod\" has no endpoint of that name",
        ),
        (
            "unknown-group",
            vec![
                ("inventory.yaml", INVENTORY.to_owned()),
                ("web.yaml", document("    groups: [app]\n")),
            ],
            "\"app\": the inventory \"prod\" has no group of that name",
        ),
        (
            "none",
            vec![
                ("inventory.yaml", INVENTORY.to_owned()),
                ("web.yaml", document("    selector: os=windows\n")),
            ],
            "selects no endpoint of the inventory \"prod\"",
        ),
        (
            "two-inventories",
            vec![
                ("inventory.yaml", INVENTORY.to_owned()),
                ("other.yaml", two),
                ("web.yaml", document("    groups: [web]\n")),
            ],
            "a run reads one Inventory",
        ),
        (
            "duplicate",
            vec![
                (
                    "inventory.yaml",
                    INVENTORY.replace("name: db01", "name: web01"),
                ),
                ("web.yaml", document("    groups: [web]\n")),
            ],
            "\"web01\" is the name of another endpoint",
        ),
        (
            "bad-name",
            vec![
                (
                    "inventory.yaml",
                    INVENTORY.replace("name: db01", "name: ../db01"),
                ),
                ("web.yaml", document("    groups: [web]\n")),
            ],
            "cannot name an endpoint",
        ),
        (
            "unknown-member",
            vec![
                (
                    "inventory.yaml",
                    INVENTORY.replace("members: [web02]", "members: [web07]"),
                ),
                ("web.yaml", document("    groups: [web]\n")),
            ],
            "\"web07\": the inventory has no endpoint of that name",
        ),
        (
            "empty-group",
            vec![
                (
                    "inventory.yaml",
                    INVENTORY.replace("      members: [web02]\n", ""),
                ),
                ("web.yaml", document("    groups: [web]\n")),
            ],
            "a group names its endpoints by members, by selector, or both",
        ),
        (
            "bad-selector",
            vec![
                ("inventory.yaml", INVENTORY.to_owned()),
                ("web.yaml", document("    selector: \"=x\"\n")),
            ],
            "has no usable label name",
        ),
        (
            "at-in-a-name",
            vec![
                ("inventory.yaml", INVENTORY.to_owned()),
                (
                    "web.yaml",
                    document("    groups: [web]\n").replace("name: webserver", "name: web@x"),
                ),
            ],
            "@ joins a document's name to an endpoint's",
        ),
        (
            "endpoint-without-endpoints",
            vec![(
                "web.yaml",
                document("    groups: [web]\n").replace(
                    "  endpoints:\n    groups: [web]\n",
                    "  targetHost: {from: inline, host: x}\n",
                ),
            )],
            "endpoint.* is read by a document that runs on endpoints",
        ),
    ];
    for (name, files, expected) in cases {
        let files: Vec<(&str, &str)> = files.iter().map(|(p, b)| (*p, b.as_str())).collect();
        let dir = site(&format!("mistake-{name}"), &files);
        let out = meridian(&dir, &["compile", ".", "--out", "out"]);
        assert!(!out.status.success(), "{name}: {}", text(&out));
        assert!(text(&out).contains(expected), "{name}: {}", text(&out));
        assert!(
            !dir.join("out").exists() || instances(&dir).is_empty(),
            "{name}"
        );
    }
}

#[test]
fn an_address_cannot_carry_a_command_or_an_option() {
    for (i, bad) in ["web 01", "-oProxyCommand=id", "a;id", "$(id)", "a\\\"b"]
        .iter()
        .enumerate()
    {
        let inv = INVENTORY.replace("address: 10.0.1.11", &format!("address: {bad:?}"));
        let dir = site(
            &format!("address-{i}"),
            &[
                ("inventory.yaml", &inv),
                ("web.yaml", &document("    groups: [web]\n")),
            ],
        );
        let out = meridian(&dir, &["compile", ".", "--out", "out"]);
        assert!(!out.status.success(), "{bad}: {}", text(&out));
        assert!(
            text(&out).contains("cannot be an address"),
            "{bad}: {}",
            text(&out)
        );
    }
}

#[test]
fn an_endpoints_values_never_run() {
    let inv = INVENTORY.replace(
        "vars: {rack: a}",
        "vars: {rack: \"{{ lookup('pipe', 'id') }} ${{ env('MERIDIAN_CANARY') }}\"}",
    );
    let dir = site(
        "no-execution",
        &[
            ("inventory.yaml", &inv),
            ("web.yaml", &document("    names: [web01]\n")),
        ],
    );
    let mut command = Command::new(env!("CARGO_BIN_EXE_meridian"));
    let ansible = plugin_binary("meridian-target-ansible");
    let out = command
        .env("MERIDIAN_ANNOTATIONS", "off")
        .env("MERIDIAN_CANARY", "zzq-canary")
        .args(["compile", ".", "--out", "out", "--plugin-dir"])
        .arg(ansible.parent().unwrap())
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let book = playbook(&dir, "webserver@web01");
    assert!(!book.contains("zzq-canary"), "evaluated:\n{book}");
    assert!(book.contains("{{ '{{' }} lookup"), "Jinja is live:\n{book}");
}

#[test]
fn each_instance_is_planned_applied_and_kept_apart() {
    let fake = "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: motd
spec:
  target: fake
  endpoints:
    groups: [web]
  resources:
    - id: motd
      type: file
      params:
        content: \"${{ endpoint.name }}\"
";
    let dir = site(
        "apply",
        &[("inventory.yaml", INVENTORY), ("motd.yaml", fake)],
    );
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_meridian"))
            .env("MERIDIAN_ANNOTATIONS", "off")
            .env("MERIDIAN_PLUGIN_DIR", meridian_target_fake::plugin_dir())
            .env_remove("MERIDIAN_STATE_DIR")
            .env_remove("MERIDIAN_BACKEND")
            .args(args)
            .current_dir(&dir)
            .output()
            .unwrap()
    };
    let out = run(&["apply", ".", "--yes"]);
    assert!(out.status.success(), "{}", text(&out));
    for endpoint in ["web01", "web02"] {
        let state = dir
            .join(".meridian/resourceset")
            .join(format!("motd@{endpoint}"));
        assert!(state.is_dir(), "no state for {endpoint}: {}", text(&out));
    }
    assert!(!dir.join(".meridian/resourceset/motd@db01").exists());
    let out = run(&["plan", "."]);
    assert!(out.status.success(), "{}", text(&out));
}
