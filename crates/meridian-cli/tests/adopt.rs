//! A resource's `adopt` through the real command: the first plan reports
//! an adoption and an apply records it, a target that cannot adopt is
//! refused before its plugin is asked, and one that keeps no state of its
//! own compiles with a warning. Run against the fake target, which adopts
//! as a stateful tool does, or as the other two kinds under `FAKE_ADOPT`.

#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const SITE: &str = r#"apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
spec:
  target: fake
  targetHost:
    from: inline
    host: web01.example.com
  resources:
    - id: motd
      type: file
      adopt: "${{ data.motd_id }}"
      params:
        content: "welcome\n"
    - id: banner
      type: file
      params:
        content: "hello\n"
"#;

/// A document that takes over by replacing: `adopt: replace` on a target that
/// replaces (`FAKE_ADOPT=replace`).
const SITE_REPLACE: &str = r#"apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
spec:
  target: fake
  targetHost:
    from: inline
    host: web01.example.com
  resources:
    - id: motd
      type: file
      adopt: replace
      params:
        content: "welcome\n"
"#;

fn scratch(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("adopt")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("site.yaml"), SITE).unwrap();
    dir
}

/// The same, with a document that takes over by replacing.
fn scratch_replacing(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("adopt")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("site.yaml"), SITE_REPLACE).unwrap();
    dir
}

/// A pipeline: an Infrastructure document whose output a ResourceSet reads,
/// so the ResourceSet is deferred until the infrastructure is applied. Its
/// `file` takes over by replacing, so an unconfirmed apply must ask even
/// though the preview cannot see the adoption (the stage is deferred and
/// reports no change).
const PIPELINE_REPLACE: &str = r#"apiVersion: meridian/v1
kind: Infrastructure
metadata:
  name: net
spec:
  target: fake
  resources:
    - id: vm
      type: file
      params:
        content: 10.0.0.5
  outputs:
    - name: address
      value: "${vm.content}"
---
apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
spec:
  target: fake
  targetHost:
    from: infrastructure
    ref: net
    output: address
  resources:
    - id: motd
      type: file
      adopt: replace
      params:
        content: "welcome\n"
"#;

/// The same, with the deferred pipeline that takes over by replacing.
fn scratch_pipeline_replacing(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("adopt")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("site.yaml"), PIPELINE_REPLACE).unwrap();
    dir
}

fn meridian(dir: &Path, adopt: &str, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_meridian"));
    command
        .env("MERIDIAN_ANNOTATIONS", "off")
        .env("MERIDIAN_PLUGIN_DIR", meridian_target_fake::plugin_dir())
        .env("FAKE_ADOPT", adopt)
        .env_remove("MERIDIAN_STATE_DIR")
        .env_remove("MERIDIAN_BACKEND")
        .args(args)
        .current_dir(dir);
    if args[0] != "validate" {
        command.arg("--set").arg("motd_id=motd-0042");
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

fn ok(output: &Output) -> String {
    assert!(
        output.status.success(),
        "exit {:?}\n{}",
        output.status.code(),
        text(output)
    );
    text(output)
}

#[test]
fn the_first_plan_adopts_and_after_an_apply_nothing_is_left_to_do() {
    let dir = scratch("import");
    let plan = ok(&meridian(&dir, "import", &["plan", "site.yaml"]));
    assert!(plan.contains("= adopt files/motd"), "{plan}");
    assert!(plan.contains("+ create files/banner"), "{plan}");

    // The identifier is placed from data, and the tool is handed it.
    ok(&meridian(
        &dir,
        "import",
        &["compile", "site.yaml", "--out", "build"],
    ));
    assert_eq!(
        fs::read_to_string(dir.join("build/web/adopt/motd")).unwrap(),
        "motd-0042"
    );

    ok(&meridian(&dir, "import", &["apply", "site.yaml"]));
    let again = ok(&meridian(&dir, "import", &["plan", "site.yaml"]));
    assert!(!again.contains("adopt files/motd"), "{again}");
    assert!(!again.contains("create"), "{again}");
}

#[test]
fn an_adoption_is_its_own_action_in_json() {
    let dir = scratch("json");
    let output = meridian(&dir, "import", &["plan", "site.yaml", "--output", "json"]);
    let out = ok(&output);
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let changes = report["stages"][0]["changes"]
        .as_array()
        .unwrap_or_else(|| panic!("{out}"));
    assert!(
        changes
            .iter()
            .any(|c| c["action"] == "adopt" && c["resource"] == "files/motd"),
        "{out}"
    );
}

#[test]
fn a_target_that_cannot_adopt_is_refused_before_its_plugin_is_asked() {
    let dir = scratch("none");
    let output = meridian(&dir, "none", &["compile", "site.yaml", "--out", "build"]);
    assert!(!output.status.success(), "{}", text(&output));
    let said = text(&output);
    assert!(
        said.contains(
            "resource \"motd\" adopts \"motd-0042\", and target \"fake\" cannot take a thing"
        ),
        "{said}"
    );
    assert!(!dir.join("build/web").exists());
}

#[test]
fn a_target_that_keeps_no_state_compiles_and_warns_that_adopt_changes_nothing() {
    let dir = scratch("converge");
    let said = ok(&meridian(
        &dir,
        "converge",
        &["compile", "site.yaml", "--out", "build"],
    ));
    assert!(
        said.contains("adopt \"motd-0042\" changes nothing"),
        "{said}"
    );
    assert!(!dir.join("build/web/adopt").exists());
}

#[test]
fn adopting_a_resource_and_asking_for_it_to_be_absent_is_refused() {
    let dir = scratch("absent");
    fs::write(
        dir.join("site.yaml"),
        SITE.replace(
            "      adopt: \"${{ data.motd_id }}\"\n",
            "      adopt: x\n      state: absent\n",
        ),
    )
    .unwrap();
    let output = meridian(&dir, "import", &["validate", "site.yaml"]);
    assert!(!output.status.success());
    assert!(
        text(&output).contains("adopts a thing and asks for it to be absent"),
        "{}",
        text(&output)
    );
}

#[test]
fn an_apply_that_takes_over_by_replacing_asks_first() {
    let dir = scratch_replacing("replacing");
    // A plan changes nothing, so it never asks.
    ok(&meridian(&dir, "replace", &["plan", "site.yaml"]));
    // Without a terminal (this run's standard input is not one) and without
    // --yes, the apply is refused before anything runs.
    let refused = meridian(&dir, "replace", &["apply", "site.yaml"]);
    assert!(!refused.status.success(), "{}", text(&refused));
    let said = text(&refused);
    assert!(said.contains("takes over"), "{said}");
    assert!(said.contains("apply --yes"), "{said}");
    // --yes confirms it, and the apply runs.
    ok(&meridian(&dir, "replace", &["apply", "site.yaml", "--yes"]));
    // The takeover is done: nothing is left to adopt, so a second apply of
    // the same document is not asked again.
    ok(&meridian(&dir, "replace", &["apply", "site.yaml"]));
}

#[test]
fn an_apply_asks_when_a_replacing_stage_is_deferred() {
    // The `web` stage reads the infrastructure's output, so the preview plan
    // defers it: it reports no `adopt` change, yet the document declares
    // `adopt: replace`. The apply must still ask, or it removes the container
    // unasked once the infrastructure is applied and the stage really runs.
    let dir = scratch_pipeline_replacing("deferred");
    let refused = meridian(&dir, "replace", &["apply", "site.yaml"]);
    assert!(!refused.status.success(), "{}", text(&refused));
    let said = text(&refused);
    assert!(said.contains("takes over"), "{said}");
    assert!(said.contains("apply --yes"), "{said}");
    // --yes confirms it, and the apply runs to the end.
    ok(&meridian(&dir, "replace", &["apply", "site.yaml", "--yes"]));
}

/// Two documents applied in one run: `a.yaml` is already in place with an
/// `adopt: replace` done, and `b.yaml` adds a stage that a preview defers —
/// a resource set on an infrastructure document that has not been applied.
const IN_PLACE_THEN_DEFERRED_A: &str = r#"apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
spec:
  target: fake
  targetHost:
    from: inline
    host: web01.example.com
  resources:
    - id: motd
      type: file
      adopt: replace
      params:
        content: "welcome\n"
"#;

const IN_PLACE_THEN_DEFERRED_B: &str = r#"apiVersion: meridian/v1
kind: Infrastructure
metadata:
  name: net2
spec:
  target: fake
  resources:
    - id: vm2
      type: file
      params:
        content: 10.0.0.6
  outputs:
    - name: address2
      value: "${vm2.content}"
---
apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web2
spec:
  target: fake
  targetHost:
    from: infrastructure
    ref: net2
    output: address2
  resources:
    - id: banner
      type: file
      adopt: replace
      params:
        content: "hello\n"
"#;

/// The two documents above, written side by side.
fn scratch_in_place_then_deferred(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("adopt")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("a.yaml"), IN_PLACE_THEN_DEFERRED_A).unwrap();
    fs::write(dir.join("b.yaml"), IN_PLACE_THEN_DEFERRED_B).unwrap();
    dir
}

#[test]
fn an_apply_does_not_name_a_replacing_stage_that_is_already_in_place() {
    // Two selected stages declare `adopt: replace`. `web` (a.yaml) is already
    // in place, so its preview reaches `Planned` and reports no adoption;
    // `web2` (b.yaml) is deferred, because it reads an infrastructure output
    // the preview has not applied. The confirmation must name what the
    // deferred stage would take over, and must not name the one already done:
    // the apply will not touch `web`'s container.
    let dir = scratch_in_place_then_deferred("in_place_then_deferred");
    // Apply `web` once, so its takeover is done and a later plan reports no
    // adoption for it.
    ok(&meridian(&dir, "replace", &["apply", "a.yaml", "--yes"]));
    let refused = meridian(&dir, "replace", &["apply", "a.yaml", "b.yaml"]);
    assert!(!refused.status.success(), "{}", text(&refused));
    let said = text(&refused);
    assert!(
        said.contains("banner"),
        "the deferred stage is named: {said}"
    );
    assert!(
        !said.contains("motd"),
        "the stage already in place is not named: {said}"
    );
    // --yes confirms it, and the apply runs to the end.
    ok(&meridian(
        &dir,
        "replace",
        &["apply", "a.yaml", "b.yaml", "--yes"],
    ));
}
