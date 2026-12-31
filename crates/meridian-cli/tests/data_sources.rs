//! `from:` layers of a `Data` document: values read from the environment,
//! built in, or from a plugin's data source (issue 448, decision 0114).
//! What a source gives is data: placed literally, never evaluated.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use meridian_plugin_testkit::{plugin_binary, scratch};

fn plugin_dirs() -> String {
    let ansible = plugin_binary("meridian-target-ansible");
    let fake = plugin_binary("meridian-target-fake");
    std::env::join_paths([ansible.parent().unwrap(), fake.parent().unwrap()])
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

fn meridian(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_meridian"));
    command
        .env("MERIDIAN_ANNOTATIONS", "off")
        .env("MERIDIAN_PLUGIN_DIR", plugin_dirs())
        .args(args)
        .current_dir(dir);
    for (k, v) in env {
        command.env(k, v);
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
    let dir = scratch(env!("CARGO_TARGET_TMPDIR"), &format!("data-sources-{name}"));
    for (path, body) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    dir
}

const DOCUMENT: &str = "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
spec:
  target: ansible
  targetHost: {from: inline, host: web1}
  resources:
    - id: motd
      type: file
      params:
        path: /etc/motd
        content: \"${{ data.banner }} ${{ data.port ?? '-' }}\"
";

fn data(layers: &str) -> String {
    format!(
        "apiVersion: meridian/v1
kind: Data
metadata:
  name: site
spec:
  layers:
    - name: common
      values: {{banner: common, port: 80}}
{layers}"
    )
}

fn content(dir: &Path) -> String {
    fs::read_to_string(dir.join("out/web/playbook.yml"))
        .unwrap_or_default()
        .lines()
        .find_map(|l| l.trim().strip_prefix("content: ").map(str::to_owned))
        .unwrap_or_default()
}

fn compile(dir: &Path, env: &[(&str, &str)]) -> Output {
    meridian(dir, &["compile", ".", "--out", "out"], env)
}

#[test]
fn env_gives_the_variables_under_a_prefix() {
    let layers = "    - name: env\n      from: env\n      settings: {prefix: ZZQ_SITE_}\n";
    let dir = site(
        "env",
        &[("data.yaml", &data(layers)), ("web.yaml", DOCUMENT)],
    );
    let out = compile(
        &dir,
        &[("ZZQ_SITE_banner", "from-env"), ("ZZQ_OTHER_port", "1")],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(content(&dir), "from-env 80");
}

#[test]
fn a_plugins_data_source_gives_its_values() {
    let layers = "    - name: store\n      from: fake\n      settings:\n        values: {banner: from-plugin, port: 9000}\n";
    let dir = site(
        "plugin",
        &[("data.yaml", &data(layers)), ("web.yaml", DOCUMENT)],
    );
    let out = compile(&dir, &[]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(content(&dir), "from-plugin 9000");
    let out = meridian(&dir, &["explain", "data.port", "."], &[]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("store"), "{}", text(&out));
    assert!(text(&out).contains("9000"), "{}", text(&out));
}

#[test]
fn from_layers_work_in_one_file_and_with_when() {
    let layers = "    - name: store\n      from: fake\n      when: input.env == 'prod'\n      settings:\n        values: {banner: prod}\n";
    let one = format!("{}---\n{DOCUMENT}", data(layers));
    let dir = site("one-file", &[("site.yaml", &one)]);
    let out = meridian(
        &dir,
        &["compile", "site.yaml", "--out", "out", "--set", "env=prod"],
        &[],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(content(&dir), "prod 80");
    let out = meridian(
        &dir,
        &["compile", "site.yaml", "--out", "out", "--set", "env=dev"],
        &[],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(content(&dir), "common 80");
}

#[test]
fn a_sources_values_never_run() {
    let layers = "    - name: store\n      from: fake\n      settings:\n        values: {banner: \"${{ env('ZZQ_CANARY') }} {{ lookup('pipe', 'id') }} $(id)\"}\n    - name: env\n      from: env\n      settings: {prefix: ZZQ_RUN_}\n";
    let dir = site(
        "no-execution",
        &[("data.yaml", &data(layers)), ("web.yaml", DOCUMENT)],
    );
    let out = compile(
        &dir,
        &[
            ("ZZQ_CANARY", "zzq-canary"),
            ("ZZQ_RUN_port", "${{ env('ZZQ_CANARY') }}"),
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let book = fs::read_to_string(dir.join("out/web/playbook.yml")).unwrap();
    assert!(!book.contains("zzq-canary"), "evaluated:\n{book}");
    assert!(book.contains("{{ '{{' }} lookup"), "Jinja is live:\n{book}");
}

/// A layer, the environment, and the error it gives.
type Mistake = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
    &'static str,
);

#[test]
fn every_data_source_mistake_is_a_plain_error() {
    // Each: the layer, the environment, and the error.
    let cases: &[Mistake] = &[
        ("env-no-prefix", "    - name: e\n      from: env\n", &[], "from: env needs a prefix"),
        (
            "env-empty-prefix",
            "    - name: e\n      from: env\n      settings: {prefix: ''}\n",
            &[],
            "must be letters, digits and _",
        ),
        (
            "env-extra",
            "    - name: e\n      from: env\n      settings: {prefix: A_, all: true}\n",
            &[],
            "settings.all: from: env takes only prefix",
        ),
        (
            "unknown-source",
            "    - name: e\n      from: vault\n",
            &[],
            "no plugin serves the data source \"vault\"",
        ),
        (
            "source-off",
            "    - name: e\n      from: fake\n",
            &[("FAKE_DATA", "none")],
            "no plugin serves the data source \"fake\"",
        ),
        (
            "source-fails",
            "    - name: e\n      from: fake\n      settings: {fail: the store is down}\n",
            &[],
            "spec.layers[1] (e): from: fake: the store is down",
        ),
        (
            "reserved-key",
            "    - name: e\n      from: fake\n      settings:\n        values: {meridian: {param: {x: 1}}}\n",
            &[],
            "gives meridian, which is Meridian's own key",
        ),
        (
            "bad-name",
            "    - name: e\n      from: \"../x\"\n",
            &[],
            "from names env or a plugin's data source",
        ),
        (
            "settings-without-from",
            "    - name: e\n      path: x.yaml\n      settings: {a: 1}\n",
            &[],
            "settings are a from layer's",
        ),
        (
            "optional-from",
            "    - name: e\n      from: fake\n      optional: true\n",
            &[],
            "a values or from layer is always there",
        ),
        (
            "two-sources",
            "    - name: e\n      from: fake\n      path: x.yaml\n",
            &[],
            "give one of path, paths, values and from",
        ),
    ];
    for (name, layers, env, want) in cases {
        let dir = site(
            &format!("mistake-{name}"),
            &[("data.yaml", &data(layers)), ("web.yaml", DOCUMENT)],
        );
        let out = compile(&dir, env);
        assert!(!out.status.success(), "{name}: {}", text(&out));
        assert!(text(&out).contains(want), "{name}: {}", text(&out));
    }
}
