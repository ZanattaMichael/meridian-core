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

// Part 6e: the data of each instance is resolved for its own endpoint.

const NODE_DATA: &str = "apiVersion: meridian/v1
kind: Data
metadata:
  name: site
spec:
  layers:
    - name: common
      values: {banner: common, port: 80}
    - name: role
      path: data/role/%{endpoint.labels.role}.yaml
      optional: true
    - name: debian
      when: endpoint.labels.os == 'debian'
      values: {port: 8443}
    - name: node
      path: data/node/%{endpoint.name}.yaml
      optional: true
";

fn data_document() -> String {
    "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: webserver
spec:
  target: ansible
  endpoints: {}
  resources:
    - id: motd
      type: file
      params:
        path: /etc/motd
        content: \"${{ endpoint.name }} ${{ data.banner }} ${{ data.port }}\"
"
    .to_owned()
}

#[test]
fn each_instance_reads_the_data_its_endpoint_resolves() {
    let files = [
        ("inventory.yaml", INVENTORY),
        ("data.yaml", NODE_DATA),
        ("data/role/web.yaml", "banner: web\n"),
        ("data/node/web02.yaml", "port: 9000\n"),
        ("web.yaml", &data_document()),
    ];
    let dir = site("node-data", &files);
    let out = meridian(&dir, &["compile", ".", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(content(&dir, "webserver@web01"), "web01 web 8443");
    assert_eq!(content(&dir, "webserver@web02"), "web02 web 9000");
    assert_eq!(content(&dir, "webserver@db01"), "db01 common 8443");
}

#[test]
fn per_endpoint_data_works_in_one_file() {
    let one = format!(
        "{INVENTORY}---\n{}---\n{}",
        NODE_DATA.replace(
            "    - name: role\n      path: data/role/%{endpoint.labels.role}.yaml\n      optional: true\n",
            ""
        ).replace(
            "    - name: node\n      path: data/node/%{endpoint.name}.yaml\n      optional: true\n",
            "    - name: edge\n      when: endpoint.name == 'web02'\n      values: {banner: edge}\n"
        ),
        data_document()
    );
    let dir = site("node-data-one", &[("site.yaml", &one)]);
    let out = meridian(&dir, &["compile", "site.yaml", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(content(&dir, "webserver@web01"), "web01 common 8443");
    assert_eq!(content(&dir, "webserver@web02"), "web02 edge 80");
}

#[test]
fn an_endpoint_value_cannot_reach_outside_the_repository() {
    // A var that walks out of the directory, or holds another %{, is not
    // readable in a layer path: the path that reads it is an error.
    for (var, name) in [("../../etc", "up"), ("%{env}", "nested"), ("a/b", "slash")] {
        let inventory = format!(
            "apiVersion: meridian/v1
kind: Inventory
metadata:
  name: prod
spec:
  endpoints:
    - name: web01
      vars: {{dir: '{var}'}}
"
        );
        let data = "apiVersion: meridian/v1
kind: Data
metadata:
  name: site
spec:
  layers:
    - name: node
      path: data/%{endpoint.vars.dir}/x.yaml
";
        let dir = site(
            &format!("node-data-escape-{name}"),
            &[
                ("inventory.yaml", &inventory),
                ("data.yaml", data),
                ("web.yaml", &data_document()),
            ],
        );
        let out = meridian(&dir, &["compile", ".", "--out", "out"]);
        assert!(!out.status.success(), "{var}: {}", text(&out));
        let said = text(&out);
        assert!(
            said.contains("the data for the endpoint web01")
                && said.contains("undefined variable %{endpoint.vars.dir}"),
            "{var}: {said}"
        );
    }
}

#[test]
fn a_layer_reading_the_endpoint_needs_one() {
    let data = "apiVersion: meridian/v1
kind: Data
metadata:
  name: site
spec:
  layers:
    - name: debian
      when: endpoint.labels.os == 'debian'
      values: {port: 1}
";
    let plain = "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: plain
spec:
  target: ansible
  resources:
    - id: motd
      type: file
      params: {path: /etc/motd, content: x}
";
    let dir = site(
        "node-data-none",
        &[("data.yaml", data), ("plain.yaml", plain)],
    );
    let out = meridian(&dir, &["compile", ".", "--out", "out"]);
    assert!(!out.status.success());
    assert!(
        text(&out)
            .contains("when reads endpoint.*, and this run resolves the data for no endpoint"),
        "{}",
        text(&out)
    );
    // A when reading anything but input and endpoint is refused at load.
    let bad = data.replace("endpoint.labels.os", "data.os");
    let dir = site(
        "node-data-root",
        &[("data.yaml", &bad), ("plain.yaml", plain)],
    );
    let out = meridian(&dir, &["compile", ".", "--out", "out"]);
    assert!(!out.status.success());
    assert!(text(&out).contains("not data"), "{}", text(&out));
}

#[test]
fn explain_shows_the_data_of_one_endpoint() {
    let files = [
        ("inventory.yaml", INVENTORY),
        ("data.yaml", NODE_DATA),
        ("data/role/web.yaml", "banner: web\n"),
        ("data/node/web02.yaml", "port: 9000\n"),
        ("web.yaml", &data_document()),
    ];
    let dir = site("node-data-explain", &files);
    let out = meridian(&dir, &["explain", "data.port", ".", "--endpoint", "web02"]);
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    assert!(
        said.contains("9000") && said.contains("data/node/web02.yaml"),
        "{said}"
    );
    let out = meridian(&dir, &["explain", "data.port", ".", "--endpoint", "db01"]);
    let said = text(&out);
    assert!(said.contains("8443") && !said.contains("9000"), "{said}");
    let out = meridian(&dir, &["explain", "data.port", "."]);
    assert!(!out.status.success());
    assert!(text(&out).contains("--endpoint NAME"), "{}", text(&out));
    let out = meridian(&dir, &["explain", "data.port", ".", "--endpoint", "nope"]);
    assert!(!out.status.success());
    assert!(
        text(&out).contains("--endpoint nope: no document"),
        "{}",
        text(&out)
    );
}

// Part 6f: the data of each endpoint names the documents it runs.

const ASSIGN_DATA: &str = "apiVersion: meridian/v1
kind: Data
metadata:
  name: site
spec:
  layers:
    - name: common
      values: {configurations: [base]}
    - name: role
      path: data/role/%{endpoint.labels.role}.yaml
      optional: true
    - name: node
      path: data/node/%{endpoint.name}.yaml
      optional: true
  merge:
    keys:
      configurations: {strategy: append, unique: true}
";

fn assigned_document(name: &str) -> String {
    format!(
        "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: {name}
spec:
  target: ansible
  endpoints:
    assign: data.configurations
  resources:
    - id: motd
      type: file
      params: {{path: /etc/{name}, content: \"${{{{ endpoint.name }}}}\"}}
"
    )
}

#[test]
fn each_endpoints_data_names_the_documents_it_runs() {
    let files = [
        ("inventory.yaml", INVENTORY),
        ("data.yaml", ASSIGN_DATA),
        ("data/role/web.yaml", "configurations: [webserver]\n"),
        ("data/role/db.yaml", "configurations: [database]\n"),
        ("data/node/web02.yaml", "configurations: [database]\n"),
        ("base.yaml", &assigned_document("base")),
        ("webserver.yaml", &assigned_document("webserver")),
        ("database.yaml", &assigned_document("database")),
        ("other.yaml", &assigned_document("other")),
    ];
    let dir = site("assign", &files);
    let out = meridian(&dir, &["compile", ".", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        instances(&dir),
        [
            "base@db01",
            "base@web01",
            "base@web02",
            "database@db01",
            "database@web02",
            "webserver@web01",
            "webserver@web02",
        ]
    );
}

#[test]
fn assign_works_in_one_file() {
    let data = ASSIGN_DATA
        .replace(
            "    - name: role\n      path: data/role/%{endpoint.labels.role}.yaml\n      optional: true\n",
            "    - name: web\n      when: endpoint.labels.role == 'web'\n      values: {configurations: [webserver]}\n",
        )
        .replace(
            "    - name: node\n      path: data/node/%{endpoint.name}.yaml\n      optional: true\n",
            "",
        );
    let one = format!(
        "{INVENTORY}---\n{data}---\n{}---\n{}",
        assigned_document("base"),
        assigned_document("webserver")
    );
    let dir = site("assign-one", &[("site.yaml", &one)]);
    let out = meridian(&dir, &["compile", "site.yaml", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        instances(&dir),
        [
            "base@db01",
            "base@web01",
            "base@web02",
            "webserver@web01",
            "webserver@web02"
        ]
    );
}

#[test]
fn assign_without_a_data_document_reads_the_runs_data() {
    let dir = site(
        "assign-plain",
        &[
            ("inventory.yaml", INVENTORY),
            ("values.yaml", "configurations: [webserver]\n"),
            ("webserver.yaml", &assigned_document("webserver")),
            ("other.yaml", &assigned_document("other")),
        ],
    );
    let out = meridian(
        &dir,
        &["compile", ".", "--data", "values.yaml", "--out", "out"],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        instances(&dir),
        ["webserver@db01", "webserver@web01", "webserver@web02"]
    );
}

#[test]
fn every_assign_mistake_is_a_plain_error() {
    // Each: what the data or the document says, and the error.
    let cases: &[(&str, &str, &str)] = &[
        (
            "configurations: webserver\n",
            "data.configurations",
            "for the endpoint web01 is a string, not a list of document names",
        ),
        ("configurations: [1]\n", "data.configurations", "holds"),
        (
            "configurations: []\n",
            "data.configurations",
            "no endpoint's data assigns any document",
        ),
        (
            "{}\n",
            "configurations",
            "assign names a data key, as data.configurations",
        ),
        ("{}\n", "data.", "assign names a data key"),
        ("{}\n", "data.a..b", "assign names a data key"),
        ("{}\n", "data.${{ x }}", "assign names a data key"),
        ("{}\n", "data.a b", "assign names a data key"),
    ];
    for (i, (values, assign, want)) in cases.iter().enumerate() {
        let doc = assigned_document("webserver").replace(
            "assign: data.configurations",
            &format!("assign: {assign:?}"),
        );
        let dir = site(
            &format!("assign-bad-{i}"),
            &[
                ("inventory.yaml", INVENTORY),
                ("values.yaml", values),
                ("webserver.yaml", &doc),
            ],
        );
        let out = meridian(
            &dir,
            &["compile", ".", "--data", "values.yaml", "--out", "out"],
        );
        assert!(!out.status.success(), "{assign} {values}: {}", text(&out));
        assert!(
            text(&out).contains(want),
            "{assign} {values}: {}",
            text(&out)
        );
    }
}

// Decision 0115: an instance the data no longer assigns is destroyed by the
// next apply, unless `--keep-unassigned` leaves it.

fn fake_assigned(name: &str) -> String {
    assigned_document(name)
        .replace("target: ansible", "target: fake")
        .replace(
            &format!("params: {{path: /etc/{name}, content: "),
            "params: {content: ",
        )
}

fn run_fake(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_meridian"))
        .env("MERIDIAN_ANNOTATIONS", "off")
        .env("MERIDIAN_PLUGIN_DIR", meridian_target_fake::plugin_dir())
        .env_remove("MERIDIAN_STATE_DIR")
        .env_remove("MERIDIAN_BACKEND")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

fn motd(dir: &Path, instance: &str) -> PathBuf {
    dir.join(".meridian/resourceset")
        .join(instance)
        .join("fake/current/files/motd")
}

#[test]
fn an_instance_the_data_stops_assigning_is_destroyed_by_the_next_apply() {
    let dir = site(
        "unassign",
        &[
            ("inventory.yaml", INVENTORY),
            ("values.yaml", "configurations: [webserver, extra]\n"),
            ("webserver.yaml", &fake_assigned("webserver")),
            ("extra.yaml", &fake_assigned("extra")),
        ],
    );
    let apply = |extra: &[&str]| {
        let mut args = vec!["apply", ".", "--data", "values.yaml", "--yes"];
        args.extend_from_slice(extra);
        let out = run_fake(&dir, &args);
        assert!(out.status.success(), "{}", text(&out));
        text(&out)
    };
    apply(&[]);
    for host in ["web01", "web02", "db01"] {
        assert!(motd(&dir, &format!("extra@{host}")).is_file(), "{host}");
    }

    // web02 no longer runs `extra`; nothing has gone yet when it is planned.
    fs::write(dir.join("values.yaml"), "configurations: [webserver]\n").unwrap();
    let out = run_fake(&dir, &["plan", ".", "--data", "values.yaml"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains(
            "note: extra@web02: its endpoint's data no longer assigns it; an apply would destroy"
        ),
        "{}",
        text(&out)
    );
    assert!(motd(&dir, "extra@web02").is_file());

    // --keep-unassigned leaves it.
    let said = apply(&["--keep-unassigned"]);
    assert!(!said.contains("destroys"), "{said}");
    assert!(motd(&dir, "extra@web02").is_file());

    // A plain apply destroys every instance no longer assigned, and keeps the
    // ones still assigned.
    let said = apply(&[]);
    assert!(said.contains("this apply destroys"), "{said}");
    for host in ["web01", "web02", "db01"] {
        assert!(
            !motd(&dir, &format!("extra@{host}")).exists(),
            "{host}: {said}"
        );
        assert!(motd(&dir, &format!("webserver@{host}")).is_file(), "{host}");
    }

    // Once destroyed it is never applied, so the next apply says nothing.
    let said = apply(&[]);
    assert!(!said.contains("no longer assigns"), "{said}");
}

#[test]
fn a_failed_apply_destroys_nothing_unassigned() {
    let dir = site(
        "unassign-failed",
        &[
            ("inventory.yaml", INVENTORY),
            ("values.yaml", "configurations: [webserver, extra]\n"),
            ("webserver.yaml", &fake_assigned("webserver")),
            ("extra.yaml", &fake_assigned("extra")),
        ],
    );
    let out = run_fake(&dir, &["apply", ".", "--data", "values.yaml", "--yes"]);
    assert!(out.status.success(), "{}", text(&out));
    fs::write(dir.join("values.yaml"), "configurations: [webserver]\n").unwrap();
    // The fake tool fails at a file holding FAIL.
    let failing = fake_assigned("webserver").replace("${{ endpoint.name }}", "FAIL");
    fs::write(dir.join("webserver.yaml"), failing).unwrap();
    let out = run_fake(&dir, &["apply", ".", "--data", "values.yaml", "--yes"]);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(motd(&dir, "extra@web01").is_file(), "{}", text(&out));
}
