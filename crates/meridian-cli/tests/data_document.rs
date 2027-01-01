//! The `Data` document (decision 0096): the layers of the data and how each
//! key merges, read by compile, explain and rules check. Both ways to write
//! data stay whole: one file, with or without a `Data` document, and a
//! repository of layer files merged key by key.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use meridian_plugin_testkit::{plugin_binary, repo_root, scratch};

fn meridian(dir: &Path, args: &[&str]) -> Output {
    let ansible = plugin_binary("meridian-target-ansible");
    Command::new(env!("CARGO_BIN_EXE_meridian"))
        .env("MERIDIAN_ANNOTATIONS", "off")
        .args(args)
        .arg("--plugin-dir")
        .arg(ansible.parent().unwrap())
        .current_dir(dir)
        .output()
        .expect("meridian runs")
}

/// `meridian` without a plugin directory, for the commands that take none.
fn bare(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_meridian"))
        .env("MERIDIAN_ANNOTATIONS", "off")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("meridian runs")
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// Writes `files` (path, text) under a fresh directory.
fn site(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = scratch(
        env!("CARGO_TARGET_TMPDIR"),
        &format!("data-document-{name}"),
    );
    for (path, body) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    dir
}

/// The playbook `compile --out out` wrote for the document `site`.
fn playbook(dir: &Path) -> String {
    fs::read_to_string(dir.join("out/site/playbook.yml")).unwrap()
}

const SITE: &str = "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: site
spec:
  target: ansible
  targetHost:
    from: inline
    host: web.example.com
  resources:
    - id: conf
      type: file
      params:
        path: /etc/site.conf
        content: |
          port ${{ data.nginx.port }}
          workers ${{ data.nginx.workers ?? 'unset' }}
          packages ${{ join(data.packages ?? [], ' ') }}
";

const DATA: &str = "apiVersion: meridian/v1
kind: Data
metadata:
  name: site
spec:
  layers:
    - name: common
      path: data/common.yaml
    - name: environment
      path: data/%{env}.yaml
    - name: node
      path: node/%{node}.yaml
      optional: true
  merge:
    default: replace
    keys:
      nginx: {strategy: deep}
      packages: {strategy: append, unique: true}
";

const COMMON: &str = "nginx: {port: 80, workers: 2}\npackages: [curl, nginx]\n";
const PROD: &str = "nginx: {port: 443}\npackages: [nginx, certbot]\n";

fn layered(name: &str) -> PathBuf {
    site(
        name,
        &[
            ("site.yaml", SITE),
            ("data.yaml", DATA),
            ("data/common.yaml", COMMON),
            ("data/prod.yaml", PROD),
        ],
    )
}

#[test]
fn a_repository_of_layers_merges_each_key_as_the_data_document_says() {
    let dir = layered("repository");
    let out = meridian(
        &dir,
        &[
            "compile",
            ".",
            "--set",
            "env=prod",
            "--set",
            "node=web01",
            "--out",
            "out",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let playbook = playbook(&dir);
    // deep: the port from prod, the workers from common.
    assert!(playbook.contains("port 443\n"), "{playbook}");
    assert!(playbook.contains("workers 2\n"), "{playbook}");
    // append, unique: every layer's items, the first of each kept.
    assert!(
        playbook.contains("packages curl nginx certbot"),
        "{playbook}"
    );
}

#[test]
fn the_command_line_stays_the_most_specific_layer() {
    let dir = layered("command-line");
    fs::write(dir.join("over.yaml"), "packages: [vim]\n").unwrap();
    let out = meridian(
        &dir,
        &[
            "compile",
            ".",
            "--data",
            "over.yaml",
            "--set",
            "env=prod",
            "--set",
            "node=web01",
            "--set",
            "nginx.workers=9",
            "--out",
            "out",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let playbook = playbook(&dir);
    // --data replaces the key whole; --set changes one value inside a map.
    assert!(playbook.contains("packages vim\n"), "{playbook}");
    assert!(playbook.contains("port 443\n"), "{playbook}");
    assert!(playbook.contains("workers 9\n"), "{playbook}");
}

#[test]
fn a_layer_path_reads_a_data_file_and_a_missing_layer_needs_optional() {
    let dir = layered("paths");
    fs::write(dir.join("where.yaml"), "env: prod\nnode: web01\n").unwrap();
    let out = meridian(
        &dir,
        &["compile", ".", "--data", "where.yaml", "--out", "out"],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert!(playbook(&dir).contains("port 443\n"));

    // environment is not optional, so a missing file is an error that names it.
    let out = meridian(
        &dir,
        &["compile", ".", "--set", "env=qa", "--set", "node=x"],
    );
    assert!(!out.status.success());
    assert!(
        text(&out).contains("the file of the layer environment does not exist"),
        "{}",
        text(&out)
    );

    let out = meridian(&dir, &["compile", "."]);
    assert!(!out.status.success());
    assert!(
        text(&out).contains("spec.layers[1] (environment)")
            && text(&out).contains("undefined variable %{env}"),
        "{}",
        text(&out)
    );
}

#[test]
fn without_a_data_document_data_files_replace_by_top_level_key_as_before() {
    let dir = site(
        "no-document",
        &[
            ("site.yaml", SITE),
            ("common.yaml", COMMON),
            ("prod.yaml", PROD),
        ],
    );
    let out = meridian(
        &dir,
        &[
            "compile",
            "site.yaml",
            "--data",
            "common.yaml",
            "--data",
            "prod.yaml",
            "--out",
            "out",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let playbook = playbook(&dir);
    // prod's nginx replaced common's whole: there are no workers left.
    assert!(playbook.contains("port 443\n"), "{playbook}");
    assert!(playbook.contains("workers unset\n"), "{playbook}");
    assert!(playbook.contains("packages nginx certbot\n"), "{playbook}");
}

#[test]
fn one_file_holds_the_data_document_its_layers_and_the_document() {
    let one = format!(
        "apiVersion: meridian/v1
kind: Data
metadata:
  name: inline
spec:
  layers:
    - name: defaults
      values:
        nginx: {{port: 80, workers: 2}}
    - name: production
      values:
        nginx: {{port: 443}}
  merge:
    keys:
      nginx: {{strategy: deep}}
---
{SITE}"
    );
    let dir = site("one-file", &[("site.yaml", &one)]);
    let out = meridian(&dir, &["compile", "site.yaml", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    let playbook = playbook(&dir);
    assert!(playbook.contains("port 443\\nworkers 2\\n"), "{playbook}");

    let out = bare(&dir, &["explain", "data.nginx.port", "site.yaml"]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "data.nginx.port = 443    merge: deep\n  \
         defaults    site.yaml (values)  80\n  \
         production  site.yaml (values)  443\n"
    );
}

#[test]
fn explain_names_each_layer_and_what_it_holds() {
    let dir = layered("explain");
    let args = [
        "explain",
        "packages",
        ".",
        "--set",
        "env=prod",
        "--set",
        "node=web01",
    ];
    let out = bare(&dir, &args);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "data.packages = [\"curl\",\"nginx\",\"certbot\"]    merge: append, unique\n  \
         common       data/common.yaml  [\"curl\",\"nginx\"]\n  \
         environment  data/prod.yaml    [\"nginx\",\"certbot\"]\n"
    );

    let mut json = vec!["--output", "json"];
    json.extend(args);
    let out = bare(&dir, &json);
    assert!(out.status.success(), "{}", text(&out));
    let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["command"], "explain");
    assert_eq!(result["merge"], "append, unique");
    assert_eq!(
        result["value"],
        serde_json::json!(["curl", "nginx", "certbot"])
    );
    assert_eq!(result["layers"][1]["layer"], "environment");
    assert_eq!(result["layers"][1]["path"], "data/prod.yaml");
    assert_eq!(result["document"]["name"], "site");

    let out = bare(
        &dir,
        &[
            "explain", "nothing", ".", "--set", "env=prod", "--set", "node=a",
        ],
    );
    assert!(!out.status.success());
    assert!(text(&out).contains("data.nothing is not set by any layer"));
}

#[test]
fn the_rules_beside_the_data_document_are_held_by_compile() {
    let dir = layered("rules");
    fs::write(dir.join("rules.yaml"), "rulesVersion: 1\n").unwrap();
    fs::write(
        dir.join("data/common.yaml"),
        format!("{COMMON}variables: {{region: eu-west-1}}\n"),
    )
    .unwrap();
    fs::create_dir_all(dir.join("node")).unwrap();
    fs::write(
        dir.join("node/rogue.yaml"),
        "variables: {region: us-east-1}\n",
    )
    .unwrap();
    let out = meridian(
        &dir,
        &["compile", ".", "--set", "env=prod", "--set", "node=rogue"],
    );
    assert!(!out.status.success());
    let said = text(&out);
    assert!(
        said.contains("compile rules: 1 violation; nothing was compiled")
            && said.contains("[meridian/protect-variables]")
            && said.contains("node/rogue.yaml"),
        "{said}"
    );
    // The same document is what `rules check` reads as the hierarchy.
    let out = bare(
        &dir,
        &[
            "rules",
            "check",
            "--hierarchy",
            "data.yaml",
            "--set",
            "env=prod",
            "--set",
            "node=rogue",
        ],
    );
    assert!(!out.status.success());
    assert!(text(&out).contains("[meridian/protect-variables]"));
}

#[test]
fn adversarial_a_layer_cannot_set_meridians_own_key() {
    let dir = layered("reserved");
    fs::write(
        dir.join("data/prod.yaml"),
        "meridian: {run: {id: stolen}}\nnginx: {port: 443}\n",
    )
    .unwrap();
    let out = meridian(
        &dir,
        &["compile", ".", "--set", "env=prod", "--set", "node=a"],
    );
    assert!(!out.status.success());
    assert!(
        text(&out).contains(
            "the data layer \"data/prod.yaml\" sets meridian, which is Meridian's own key"
        ),
        "{}",
        text(&out)
    );
}

#[test]
fn adversarial_a_layer_cannot_climb_out_of_the_repository() {
    let dir = layered("climb");
    let out = meridian(
        &dir,
        &[
            "compile",
            ".",
            "--set",
            "env=../../etc/passwd",
            "--set",
            "node=a",
        ],
    );
    assert!(!out.status.success());
    assert!(
        text(&out).contains("inside the hierarchy root"),
        "{}",
        text(&out)
    );
}

#[test]
fn mistakes_in_a_data_document_are_plain_errors() {
    let cases: &[(&str, &str)] = &[
        (
            "spec:\n  layers: []\n",
            "spec.layers: give at least one layer",
        ),
        (
            "spec:\n  layers:\n    - {name: a, path: a.yaml}\n    - {name: a, path: b.yaml}\n",
            "\"a\" names two layers",
        ),
        (
            "spec:\n  layers:\n    - {name: a, path: a.yaml}\n  merge: {default: mergeByKey}\n",
            "mergeByKey needs a key, so it is given per key",
        ),
        (
            "spec:\n  layers:\n    - {name: a, path: a.yaml}\n  merge:\n    keys:\n      a..b: {strategy: deep}\n",
            "a key path has an empty part between dots",
        ),
        (
            "spec:\n  layers:\n    - {name: a, path: a.yaml, values: {x: 1}}\n",
            "give one of path, paths, values and from",
        ),
        (
            "spec:\n  layers:\n    - {name: a, path: a.yaml}\n  strict: true\n",
            "unknown field \"strict\"",
        ),
    ];
    for (i, (spec, expected)) in cases.iter().enumerate() {
        let data = format!("apiVersion: meridian/v1\nkind: Data\nmetadata: {{name: d}}\n{spec}");
        let dir = site(
            &format!("mistake-{i}"),
            &[
                ("site.yaml", SITE),
                ("data.yaml", &data),
                ("a.yaml", "x: 1\n"),
            ],
        );
        let out = bare(&dir, &["validate", "."]);
        assert!(!out.status.success(), "{spec}");
        assert!(text(&out).contains(expected), "{spec}: {}", text(&out));
    }

    let dir = layered("two");
    fs::write(
        dir.join("more.yaml"),
        DATA.replace("name: site", "name: more"),
    )
    .unwrap();
    let out = bare(&dir, &["validate", "."]);
    assert!(!out.status.success());
    assert!(
        text(&out).contains("hold 2 Data documents"),
        "{}",
        text(&out)
    );
}

#[test]
fn the_examples_compile_both_ways() {
    let root = repo_root();
    let layered = root.join("examples/data/layered-site");
    let out = bare(
        &root,
        &[
            "explain",
            "data.nginx",
            layered.to_str().unwrap(),
            "--data",
            root.join("examples/data/layered-site.data.yaml")
                .to_str()
                .unwrap(),
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        String::from_utf8_lossy(&out.stdout).starts_with(
            "data.nginx = {\"port\":443,\"tls\":{\"minimumVersion\":\"TLSv1.2\"},\
                 \"workers\":8}    merge: deep\n"
        ),
        "{}",
        text(&out)
    );
}

/// Part 2 (decision 0097): rules below the top level, `final`, and the
/// directives, in a run.
#[test]
fn a_final_path_stops_the_run_naming_both_layers() {
    let data = DATA.replace(
        "      nginx: {strategy: deep}\n",
        "      nginx: {strategy: deep}\n      nginx.port: {final: true}\n",
    );
    let dir = site(
        "final",
        &[
            ("site.yaml", SITE),
            ("data.yaml", &data),
            ("data/common.yaml", COMMON),
            ("data/prod.yaml", PROD),
        ],
    );
    let out = meridian(
        &dir,
        &[
            "compile",
            ".",
            "--set",
            "env=prod",
            "--set",
            "node=web01",
            "--out",
            "out",
        ],
    );
    assert!(!out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("nginx.port is final: layer environment changes what layer common set"),
        "{}",
        text(&out)
    );
    // The same value in the nearer layer is no change.
    fs::write(
        dir.join("data/prod.yaml"),
        "nginx: {port: 80, workers: 4}\n",
    )
    .unwrap();
    let out = meridian(
        &dir,
        &[
            "compile",
            ".",
            "--set",
            "env=prod",
            "--set",
            "node=web01",
            "--out",
            "out",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert!(playbook(&dir).contains("workers 4\n"));
}

#[test]
fn a_directive_in_a_layer_replaces_whatever_the_strategy() {
    let dir = site(
        "directive",
        &[
            ("site.yaml", SITE),
            ("data.yaml", DATA),
            ("data/common.yaml", COMMON),
            (
                "data/prod.yaml",
                "nginx: {port: 443, workers: {$unset: true}}\npackages: {$replace: [caddy]}\n",
            ),
        ],
    );
    let out = meridian(
        &dir,
        &[
            "compile",
            ".",
            "--set",
            "env=prod",
            "--set",
            "node=web01",
            "--out",
            "out",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let playbook = playbook(&dir);
    assert!(playbook.contains("workers unset\n"), "{playbook}");
    assert!(playbook.contains("packages caddy\n"), "{playbook}");
}

#[test]
fn explain_shows_the_rule_of_a_path_inside_a_key() {
    let data = DATA.replace(
        "      nginx: {strategy: deep}\n",
        "      nginx: {strategy: deep}\n      'nginx.*': {strategy: replace, final: true}\n",
    );
    let dir = site(
        "explain-path",
        &[
            ("site.yaml", SITE),
            ("data.yaml", &data),
            ("data/common.yaml", COMMON),
            ("data/prod.yaml", "nginx: {workers: 2}\n"),
        ],
    );
    let out = bare(
        &dir,
        &[
            "explain",
            "data.nginx.workers",
            ".",
            "--set",
            "env=prod",
            "--set",
            "node=web01",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .starts_with("data.nginx.workers = 2    merge: replace, final\n"),
        "{}",
        text(&out)
    );
}
