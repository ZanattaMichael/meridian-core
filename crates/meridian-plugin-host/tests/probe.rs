//! `Runner.Probe`: what a host asks of a plugin, and what it does with the
//! answer. A probe is `Check`'s call in everything but its name — the same
//! result shape, the same deadline, the same masker and the same evidence cap
//! — so these cases are the check cases again, against the probe path, plus
//! the declarations that decide whether a plugin is asked at all.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use meridian_plugin_host::{Client, StartOptions, EVIDENCE_LIMIT};
use meridian_sdk::{
    Artifact, CheckStatus, Credential, HeldCredential, RunContext, SecretRef, SecretValue, Secrets,
};

fn fake() -> String {
    meridian_target_fake::plugin_path()
        .to_string_lossy()
        .into_owned()
}

/// The fake plugin in the mode that stands in for a plugin which does this
/// one thing wrong.
fn start(mode: &str) -> Client {
    let mut env: Vec<(String, String)> = std::env::vars().collect();
    env.push(("FAKE_PROBE".to_owned(), mode.to_owned()));
    let options = StartOptions {
        env: Some(env),
        ..StartOptions::default()
    };
    Client::start(&fake(), &options).expect("the fake plugin starts")
}

/// A fresh work directory per test, so they can run side by side.
fn context(test: &str) -> RunContext {
    let work_dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("probe")
        .join(test);
    let _ = fs::remove_dir_all(&work_dir);
    fs::create_dir_all(&work_dir).unwrap();
    RunContext {
        document: "web".to_owned(),
        host: "web01.example.com".to_owned(),
        work_dir,
        ..RunContext::default()
    }
}

fn secret(text: &str) -> SecretValue {
    SecretValue::from_reader(text.as_bytes(), 4096).expect("a secret")
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| (*n).to_owned()).collect()
}

#[test]
fn the_declared_probes_are_read_from_describe() {
    let client = start("ok");
    let declared = client.info().probes.clone();
    let by_name: Vec<(&str, bool)> = declared
        .iter()
        .map(|p| (p.name.as_str(), p.default_set))
        .collect();
    assert_eq!(by_name, vec![("status", true), ("evidence", false)]);
    assert!(
        declared.iter().all(|p| !p.purpose.is_empty()),
        "a probe is listed without saying what it answers"
    );
}

#[test]
fn a_plugin_that_declares_no_probe_is_never_asked() {
    let client = start("off");
    assert!(client.info().probes.is_empty());
    let refused = client
        .probe(&context("none"), &Artifact::default(), "web01", &[], false)
        .expect_err("a plugin with no probes answered one");
    assert!(
        refused.to_string().contains("does not probe"),
        "the refusal does not say what the target cannot do"
    );
}

#[test]
fn the_default_set_runs_and_a_named_probe_answers_alone() {
    let client = start("ok");

    // No name: the default set, which is `status` only.
    let default = client
        .probe(
            &context("default-set"),
            &Artifact::default(),
            "web01",
            &[],
            false,
        )
        .expect("the fake probes");
    let answered: Vec<&str> = default.checks.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(answered, vec!["status"]);

    // One name: that probe, and nothing else.
    let one = client
        .probe(
            &context("one"),
            &Artifact::default(),
            "web01",
            &names(&["evidence"]),
            false,
        )
        .expect("the fake probes");
    let answered: Vec<&str> = one.checks.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(answered, vec!["evidence"]);
}

#[test]
fn a_probe_name_the_plugin_never_declared_is_refused() {
    let client = start("ok");
    let refused = client
        .probe(
            &context("undeclared"),
            &Artifact::default(),
            "web01",
            &names(&["status", "evidnce"]),
            false,
        )
        .expect_err("a mistyped probe name was answered");
    let said = refused.to_string();
    assert!(
        said.contains("no probe named evidnce") && !said.contains("named status"),
        "the refusal does not name the unknown probe alone: {said}"
    );
    assert!(
        said.contains("status, evidence"),
        "the refusal does not list the declared probes: {said}"
    );
}

#[test]
fn a_probe_that_fails_says_what_to_do() {
    let client = start("ok");
    let mut artifact = Artifact::default();
    artifact
        .files
        .insert("site.yml".to_owned(), "UNREACHABLE".to_owned());

    let checked = client
        .probe(
            &context("failing"),
            &artifact,
            "web01",
            &names(&["status"]),
            false,
        )
        .expect("the fake probes");
    let status = &checked.checks[0];
    assert_eq!(status.status, CheckStatus::Fail);
    assert!(!status.fix.is_empty(), "a failing probe gave no fix");
}

#[test]
fn a_probe_is_handed_the_credential_and_none_of_the_documents_secrets() {
    let client = start("report-secrets");

    let mut context = context("credential");
    context.secrets = Secrets::from_values(vec![(
        SecretRef::new(1),
        "db_password".to_owned(),
        secret("hunter2-but-long-enough"),
    )]);
    context.credential = Some(HeldCredential::from_values(
        Credential {
            name: "deploy".to_owned(),
            kind: "ssh".to_owned(),
            ambient: false,
            text: BTreeMap::from([("user".to_owned(), "deploy".to_owned())]),
            flags: BTreeMap::new(),
            secret_fields: vec!["privateKey".to_owned()],
        },
        vec![(
            "privateKey".to_owned(),
            secret("-----BEGIN KEY-----but-long-enough"),
        )],
    ));

    let checked = client
        .probe(&context, &Artifact::default(), "web01", &[], false)
        .expect("the fake probes");
    let credential = checked
        .checks
        .iter()
        .find(|c| c.name == "credential")
        .expect("the fake says what credential it was handed");
    assert_eq!(
        credential.detail, "deploy privateKey",
        "the credential did not reach the probe, so it cannot read with it"
    );
    let secrets = checked
        .checks
        .iter()
        .find(|c| c.name == "secrets")
        .expect("the fake says what else it was handed");
    assert_eq!(secrets.detail, "none", "the step's secret was sent");
}

#[test]
fn a_probe_that_never_answers_is_reported_not_waited_on() {
    let client = start("hang");
    let started = Instant::now();

    let checked = client
        .probe_with_timeout(
            &context("deadline"),
            &Artifact::default(),
            "web01",
            &names(&["status"]),
            false,
            Duration::from_millis(200),
        )
        .expect("a deadline is an answer, not a failure");

    assert!(started.elapsed() < Duration::from_secs(5), "it hung");
    assert_eq!(checked.checks.len(), 1);
    let probe = &checked.checks[0];
    assert_eq!(
        probe.name, "status",
        "the one probe asked for is the one reported"
    );
    assert_eq!(probe.status, CheckStatus::Fail);
    assert!(probe.detail.contains("200 ms"), "{}", probe.detail);
    assert!(!probe.fix.is_empty());
}

#[test]
fn the_host_masks_a_secret_the_plugin_echoes() {
    let client = start("leak");
    let mut context = context("masked");
    context.secrets = Secrets::from_values(vec![(
        SecretRef::new(1),
        "db_password".to_owned(),
        secret(meridian_target_fake::CHECK_LEAK),
    )]);

    let checked = client
        .probe(&context, &Artifact::default(), "web01", &[], true)
        .expect("the fake probes");

    let mut shown = String::new();
    for check in &checked.checks {
        shown.push_str(&check.name);
        shown.push_str(&check.detail);
        shown.push_str(&check.fix);
    }
    shown.push_str(&String::from_utf8_lossy(&checked.evidence));

    assert!(
        !shown.contains(meridian_target_fake::CHECK_LEAK),
        "a secret the plugin echoed reached the host: {shown}"
    );
    assert!(
        shown.contains("(sensitive)"),
        "nothing was masked at all: {shown}"
    );
}

#[test]
fn the_host_cuts_evidence_at_the_limit() {
    let client = start("flood");

    let checked = client
        .probe(&context("capped"), &Artifact::default(), "web01", &[], true)
        .expect("the fake probes");

    assert!(
        checked.evidence.len() <= EVIDENCE_LIMIT.saturating_add(64),
        "kept {} bytes",
        checked.evidence.len()
    );
    assert!(checked.evidence.ends_with(b"[evidence truncated]\n"));
}

#[test]
fn a_status_the_plugin_never_gave_is_a_warning() {
    let client = start("unstated");

    let checked = client
        .probe(
            &context("unstated"),
            &Artifact::default(),
            "web01",
            &[],
            false,
        )
        .expect("the fake probes");

    assert_eq!(checked.checks[0].status, CheckStatus::Warn);
    assert_eq!(checked.checks[0].detail, "the plugin reported no status");
}
