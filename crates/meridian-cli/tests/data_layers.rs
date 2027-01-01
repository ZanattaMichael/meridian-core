//! A `Data` document's layers read several files (`paths`, with globs) and
//! take part only when their `when` holds (issue 448 part 6). A layer's
//! paths and conditions read only the command line's values, never data.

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
    let dir = scratch(env!("CARGO_TARGET_TMPDIR"), &format!("data-layers-{name}"));
    for (path, body) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    dir
}

const SITE: &str = "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: site
spec:
  target: ansible
  targetHost: {from: inline, host: web1}
  resources:
    - id: conf
      type: file
      params:
        path: /etc/site.conf
        content: \"packages ${{ join(data.packages, ' ') }}; port ${{ data.port }}\"
";

fn data(layers: &str) -> String {
    format!(
        "apiVersion: meridian/v1
kind: Data
metadata:
  name: site
spec:
  layers:
{layers}  merge:
    keys:
      packages: {{strategy: append, unique: true}}
"
    )
}

fn content(dir: &Path) -> String {
    let book = fs::read_to_string(dir.join("out/site/playbook.yml")).unwrap();
    book.lines()
        .find_map(|l| l.trim().strip_prefix("content: "))
        .unwrap_or_default()
        .to_owned()
}

const ROLES: &[(&str, &str)] = &[
    ("data/common.yaml", "packages: [curl]\nport: 80\n"),
    ("data/role/db.yaml", "packages: [postgres]\nport: 5432\n"),
    ("data/role/web.yaml", "packages: [nginx]\nport: 443\n"),
    ("data/role/.hidden.yaml", "packages: [never]\n"),
];

fn roles(name: &str, layers: &str) -> PathBuf {
    let mut files: Vec<(&str, String)> = ROLES.iter().map(|(p, b)| (*p, (*b).to_owned())).collect();
    files.push(("site.yaml", SITE.to_owned()));
    files.push(("data.yaml", data(layers)));
    let files: Vec<(&str, &str)> = files.iter().map(|(p, b)| (*p, b.as_str())).collect();
    site(name, &files)
}

#[test]
fn a_glob_takes_every_file_in_name_order_and_passes_hidden_ones_over() {
    let dir = roles(
        "glob",
        "    - name: common\n      path: data/common.yaml\n    - name: roles\n      paths: data/role/*.yaml\n",
    );
    let out = meridian(&dir, &["compile", ".", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    // db then web: web, later, wins the port.
    assert_eq!(content(&dir), "packages curl postgres nginx; port 443");
}

#[test]
fn a_list_of_paths_is_taken_in_its_own_order_and_reads_the_command_line() {
    let dir = roles(
        "list",
        "    - name: common\n      path: data/common.yaml\n    - name: roles\n      paths: [data/role/web.yaml, \"data/role/%{second}.yaml\"]\n",
    );
    let out = meridian(
        &dir,
        &["compile", ".", "--set", "second=db", "--out", "out"],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(content(&dir), "packages curl nginx postgres; port 5432");
    let out = meridian(&dir, &["explain", "data.port", ".", "--set", "second=db"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("roles"), "{}", text(&out));
}

#[test]
fn a_layer_takes_part_only_when_its_condition_holds() {
    let dir = roles(
        "when",
        "    - name: common\n      path: data/common.yaml\n    - name: web\n      path: data/role/web.yaml\n      when: input.role == 'web'\n",
    );
    let out = meridian(&dir, &["compile", ".", "--set", "role=db", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(content(&dir), "packages curl; port 80");
    let out = meridian(&dir, &["compile", ".", "--set", "role=web", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(content(&dir), "packages curl nginx; port 443");
}

/// The owner's both ways: `when` works on layers written in the one file.
#[test]
fn a_values_layer_in_one_file_takes_a_condition_too() {
    let one = format!(
        "{}---\n{SITE}",
        data("    - name: base\n      values: {packages: [curl], port: 80}\n    - name: prod\n      values: {packages: [audit], port: 8443}\n      when: input.env == 'prod'\n")
    );
    let dir = site("one-file", &[("site.yaml", &one)]);
    let out = meridian(
        &dir,
        &["compile", "site.yaml", "--set", "env=prod", "--out", "out"],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(content(&dir), "packages curl audit; port 8443");
}

#[test]
fn every_mistake_with_paths_and_when_is_named() {
    for (name, layers, want) in [
        (
            "no-match",
            "    - name: roles\n      paths: data/none/*.yaml\n",
            "spec.layers[0] (roles): \"data/none/*.yaml\" matches no file",
        ),
        (
            "climb",
            "    - name: roles\n      paths: \"../*.yaml\"\n",
            "a glob is relative to the document's directory and stays in it",
        ),
        (
            "double-star",
            "    - name: roles\n      paths: \"data/**/x.yaml\"\n",
            "** is not taken",
        ),
        (
            "reads-data",
            "    - name: roles\n      path: data/common.yaml\n      when: data.port == 80\n",
            "a layer's when reads the command line's values as input.<key> and the endpoint as endpoint.<field>, not data",
        ),
        (
            "not-bool",
            "    - name: roles\n      path: data/common.yaml\n      when: input.env\n",
            "when gives",
        ),
        (
            "both",
            "    - name: roles\n      path: data/common.yaml\n      paths: [data/common.yaml]\n",
            "give one of path, paths, values and from",
        ),
        (
            "missing-listed",
            "    - name: roles\n      paths: [data/role/nope.yaml]\n",
            "does not exist",
        ),
    ] {
        let dir = roles(name, layers);
        let out = meridian(&dir, &["compile", ".", "--set", "env=prod", "--out", "out"]);
        assert!(!out.status.success(), "{name}: {}", text(&out));
        assert!(text(&out).contains(want), "{name}: {}", text(&out));
    }
}

/// A glob passes a link over, so a layer cannot read a file outside the
/// repository through one.
#[cfg(unix)]
#[test]
fn adversarial_a_glob_does_not_follow_a_link_out() {
    let outside = scratch(env!("CARGO_TARGET_TMPDIR"), "data-layers-outside");
    fs::write(outside.join("secret.yaml"), "packages: [stolen]\n").unwrap();
    let dir = roles(
        "link",
        "    - name: common\n      path: data/common.yaml\n    - name: roles\n      paths: data/role/*.yaml\n",
    );
    std::os::unix::fs::symlink(outside.join("secret.yaml"), dir.join("data/role/zz.yaml")).unwrap();
    let out = meridian(&dir, &["compile", ".", "--out", "out"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(!content(&dir).contains("stolen"), "{}", content(&dir));
}
