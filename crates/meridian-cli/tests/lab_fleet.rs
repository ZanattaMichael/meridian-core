//! The fleet generator of the lifecycle lab (`tools/lab/generate.py --fleet`,
//! tier 2 of issue 240): the counts it is given are the files it writes, the
//! same seed writes the same bytes, and every document it writes compiles
//! with the real target it names.
//!
//! The documents name `ansible`, `kubernetes` and `cloudformation`, so the
//! compile below is the plugin's own, not a stand-in.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use meridian_plugin_testkit::{plugin_binary, repo_root};

/// A python interpreter; a Windows runner may call it `python`.
fn python() -> &'static str {
    ["python3", "python"]
        .into_iter()
        .find(|p| {
            Command::new(p)
                .arg("--version")
                .output()
                .is_ok_and(|o| o.status.success())
        })
        .expect("a python interpreter is on the PATH")
}

/// An empty directory under the test's own target directory.
fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Runs the generator with `args` and `out` appended, and returns what it
/// printed.
fn generate(out: &Path, args: &[&str]) -> String {
    let output = Command::new(python())
        .arg(repo_root().join("tools/lab/generate.py"))
        .args(args)
        .arg(out)
        .output()
        .expect("the generator runs");
    assert!(
        output.status.success(),
        "the generator failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Runs the generator with `args` and `out` appended, expects it to fail
/// with status 2, and returns what it wrote to stderr.
fn refused(out: &Path, args: &[&str]) -> String {
    let output = Command::new(python())
        .arg(repo_root().join("tools/lab/generate.py"))
        .args(args)
        .arg(out)
        .output()
        .expect("the generator runs");
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Every file under `dir`, by its path relative to it (always with forward
/// slashes), with its text.
fn files(dir: &Path) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(&directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let relative = path
                    .strip_prefix(dir)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .replace('\\', "/");
                found.insert(relative, fs::read_to_string(&path).unwrap());
            }
        }
    }
    found
}

/// The targets a generated document selects, as `meridian compile` reads it.
fn targets(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.strip_prefix("  target: "))
        .map(|target| target.trim().to_owned())
        .collect()
}

#[test]
fn a_small_fleet_writes_the_files_its_counts_name() {
    let out = scratch("lab_fleet_small");
    let said = generate(
        &out,
        &[
            "--fleet",
            "--ssh-endpoints",
            "3",
            "--kwok-nodes",
            "5",
            "--cfn-stacks",
            "2",
            "--seed",
            "4",
        ],
    );
    assert_eq!(
        said.trim(),
        format!(
            "wrote 3 endpoints, 5 nodes and 2 stacks to {}",
            out.join("fleet").display()
        )
    );
    let written = files(&out);
    let count = |dir: &str| {
        written
            .keys()
            .filter(|path| path.starts_with(dir) && path.ends_with(".yaml"))
            .count()
    };
    assert_eq!(count("fleet/endpoints/"), 3, "{:?}", written.keys());
    assert_eq!(count("fleet/stacks/"), 2, "{:?}", written.keys());
    assert_eq!(count("fleet/nodes/"), 1, "{:?}", written.keys());
    let nodes = &written["fleet/nodes/kwok-nodes.yaml"];
    assert_eq!(nodes.matches("type: v1/Node").count(), 5, "{nodes}");
    // KWOK's documented selector reads an annotation, not a label.
    let annotations = nodes
        .split("annotations:")
        .nth(1)
        .and_then(|rest| rest.split("labels:").next())
        .expect("a node carries annotations");
    assert!(annotations.contains("kwok.x-k8s.io/node: fake"), "{nodes}");
    assert!(
        annotations.contains("node.alpha.kubernetes.io/ttl: \"0\""),
        "{nodes}"
    );
    assert!(nodes.contains("type: cluster"));
    // An endpoint is a host reached over ssh, with the shared types.
    let endpoint = &written["fleet/endpoints/endpoint-1.yaml"];
    assert_eq!(targets(endpoint), ["ansible"]);
    assert!(endpoint.contains("    from: inline"), "{endpoint}");
    assert!(endpoint.contains("host: 10.44.0.2"), "{endpoint}");
    // A stack is one CloudFormation stack with a resource in it.
    let stack = &written["fleet/stacks/stack-1.yaml"];
    assert_eq!(targets(stack), ["cloudformation"]);
    assert!(stack.contains("name: lab-fleet-1"), "{stack}");
    assert!(stack.contains("type: AWS::S3::Bucket"), "{stack}");
}

#[test]
fn the_same_seed_writes_the_same_bytes_and_another_seed_does_not() {
    let args = [
        "--fleet",
        "--ssh-endpoints",
        "2",
        "--kwok-nodes",
        "2",
        "--cfn-stacks",
        "1",
        "--seed",
        "11",
    ];
    let first = scratch("lab_fleet_seed_a");
    let second = scratch("lab_fleet_seed_b");
    generate(&first, &args);
    generate(&second, &args);
    assert_eq!(
        files(&first),
        files(&second),
        "--seed 11 differs between runs"
    );
    let mut other = args;
    other[other.len() - 1] = "12";
    let third = scratch("lab_fleet_seed_c");
    generate(&third, &other);
    assert_ne!(
        files(&first),
        files(&third),
        "--seed 12 wrote the fleet of --seed 11"
    );
}

#[test]
fn a_count_of_zero_leaves_that_part_out() {
    let out = scratch("lab_fleet_zero");
    generate(
        &out,
        &["--fleet", "--ssh-endpoints", "0", "--kwok-nodes", "1"],
    );
    let written = files(&out);
    assert!(
        written
            .keys()
            .all(|path| !path.starts_with("fleet/endpoints")),
        "{:?}",
        written.keys()
    );
    assert!(written.contains_key("fleet/nodes/kwok-nodes.yaml"));
}

#[test]
fn the_default_fleet_is_the_documented_one() {
    let out = scratch("lab_fleet_default");
    let said = generate(&out, &["--fleet"]);
    assert_eq!(
        said.trim(),
        format!(
            "wrote 500 endpoints, 5000 nodes and 200 stacks to {}",
            out.join("fleet").display()
        )
    );
    let written = files(&out);
    let count = |dir: &str| {
        written
            .keys()
            .filter(|path| path.starts_with(dir) && path.ends_with(".yaml"))
            .count()
    };
    assert_eq!(count("fleet/endpoints/"), 500);
    assert_eq!(count("fleet/stacks/"), 200);
    assert_eq!(
        written["fleet/nodes/kwok-nodes.yaml"]
            .matches("type: v1/Node")
            .count(),
        5000
    );
}

#[test]
fn every_fleet_document_compiles_with_its_real_target() {
    let out = scratch("lab_fleet_compile");
    generate(
        &out,
        &[
            "--fleet",
            "--ssh-endpoints",
            "2",
            "--kwok-nodes",
            "3",
            "--cfn-stacks",
            "1",
        ],
    );
    let written = files(&out);
    let mut compiled = BTreeMap::new();
    for (relative, text) in &written {
        for target in targets(text) {
            let binary = plugin_binary(&format!("meridian-target-{target}"));
            let into = out.join("out").join(relative.replace('/', "-"));
            let output = Command::new(env!("CARGO_BIN_EXE_meridian"))
                .arg("compile")
                .arg(out.join(relative))
                .arg("--out")
                .arg(&into)
                .arg("--plugin-dir")
                .arg(binary.parent().unwrap())
                .env("MERIDIAN_ANNOTATIONS", "off")
                .output()
                .expect("meridian runs");
            assert!(
                output.status.success(),
                "compiling {relative} for {target} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            for (path, artifact) in files(&into) {
                compiled.insert(format!("{relative}/{path}"), artifact);
            }
        }
    }
    // The Kubernetes document is the fleet's nodes, all of them.
    let manifests = compiled
        .iter()
        .find(|(path, _)| path.contains("kwok-nodes") && path.ends_with("manifests.yaml"))
        .map(|(_, text)| text)
        .expect("the node document compiled to manifests");
    assert_eq!(manifests.matches("kind: Node").count(), 3, "{manifests}");
    // A stack compiles to one template carrying its resource.
    assert!(
        compiled
            .values()
            .any(|text| text.contains("AWS::S3::Bucket")),
        "{:?}",
        compiled.keys()
    );
    // An endpoint compiles to a playbook aimed at its host.
    let playbook = compiled
        .iter()
        .find(|(path, _)| path.ends_with("playbook.yml"))
        .map(|(_, text)| text)
        .expect("the endpoint compiled to a playbook");
    assert!(playbook.contains("lab-package-"), "{playbook}");
}

#[test]
fn a_fleet_is_not_written_over_an_earlier_one() {
    let out = scratch("lab_fleet_rerun");
    generate(
        &out,
        &[
            "--fleet",
            "--ssh-endpoints",
            "3",
            "--kwok-nodes",
            "0",
            "--cfn-stacks",
            "0",
        ],
    );
    let err = refused(
        &out,
        &[
            "--fleet",
            "--ssh-endpoints",
            "1",
            "--kwok-nodes",
            "0",
            "--cfn-stacks",
            "0",
        ],
    );
    assert!(err.contains("is not empty"), "{err}");
    // The earlier fleet is untouched.
    assert_eq!(files(&out).len(), 3);
}

#[test]
fn a_part_written_alone_is_that_part_of_the_full_fleet() {
    let full = scratch("lab_fleet_part_full");
    generate(
        &full,
        &[
            "--fleet",
            "--ssh-endpoints",
            "4",
            "--kwok-nodes",
            "2",
            "--cfn-stacks",
            "3",
        ],
    );
    let alone = scratch("lab_fleet_part_alone");
    generate(
        &alone,
        &[
            "--fleet",
            "--ssh-endpoints",
            "0",
            "--kwok-nodes",
            "0",
            "--cfn-stacks",
            "3",
        ],
    );
    let full = files(&full);
    for (path, text) in files(&alone) {
        assert_eq!(full.get(&path), Some(&text), "{path}");
    }
}

#[test]
fn what_the_fleet_cannot_take_is_refused() {
    let out = scratch("lab_fleet_refused");
    let err = refused(&out, &["--fleet", "--ssh-endpoints", "64001"]);
    assert!(err.contains("at most 64000"), "{err}");
    for flag in ["--endpoints", "--stages"] {
        let err = refused(&out, &["--fleet", flag, "2"]);
        assert!(err.contains(flag) && err.contains("project form"), "{err}");
    }
    assert!(files(&out).is_empty());
}
