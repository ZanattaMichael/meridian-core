//! Every unary call has a deadline: a plugin that hangs on one is answered,
//! in the shape that call already fails in, and `meridian` is not left
//! waiting with the target's lock held. Each test sets the call's deadline
//! short and switches the fake to hang on it; the fake sleeps for
//! [`HANG`], so an answer before that is the deadline's.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use meridian_plugin_host::{
    Client, Deadlines, EmitError, Error, ImportFailure, RunFailure, StartOptions, EMIT_TIMEOUT,
    EXPORT_SCHEMAS_TIMEOUT, IDENTIFIERS_TIMEOUT, IMPORT_TIMEOUT, INSPECT_TIMEOUT, OUTPUTS_TIMEOUT,
};
use meridian_sdk::{Artifact, Data, ImportSource, ResourceGraph, RunContext, SchemaRequest};
use meridian_target_fake::HANG;

const SHORT: Duration = Duration::from_millis(200);

/// The fake, hanging on the call `switch` names, with every deadline short.
fn start(switch: &str) -> Client {
    let mut env: Vec<(String, String)> = std::env::vars().collect();
    env.push((switch.to_owned(), "hang".to_owned()));
    let options = StartOptions {
        env: Some(env),
        deadlines: Deadlines {
            emit: SHORT,
            import: SHORT,
            export_schemas: SHORT,
            outputs: SHORT,
            identifiers: SHORT,
            inspect: SHORT,
        },
        ..StartOptions::default()
    };
    let path = meridian_target_fake::plugin_path();
    Client::start(&path.to_string_lossy(), &options).expect("the fake plugin starts")
}

fn context(test: &str) -> RunContext {
    let work_dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("deadlines")
        .join(test);
    let _ = fs::remove_dir_all(&work_dir);
    fs::create_dir_all(&work_dir).unwrap();
    RunContext {
        document: "web".to_owned(),
        work_dir,
        ..RunContext::default()
    }
}

/// The answer names the call, the target and the time waited, says the
/// tool may still be running, and came before the plugin would have.
fn assert_deadline(err: &Error, call: &str, started: Instant) {
    let waited = started.elapsed();
    assert!(waited < HANG, "the host waited {waited:?} for the plugin");
    let line = err.to_string();
    assert!(
        line.starts_with(&format!("plugin \"fake\": no answer to {call} after 0.")),
        "the call and the target are named: {line}"
    );
    assert!(
        line.contains("past its 200 ms deadline"),
        "the deadline is named: {line}"
    );
    assert!(
        line.contains("may still be running"),
        "the operator is told the tool may not have stopped: {line}"
    );
}

#[test]
fn a_hung_emit_is_an_emit_error() {
    let client = start("FAKE_EMIT");
    let started = Instant::now();
    match client.emit(&ResourceGraph::default(), &Data::new()) {
        Err(EmitError::Plugin(e)) => assert_deadline(&e, "emit", started),
        other => panic!("expected the deadline, got {other:?}"),
    }
}

#[test]
fn a_hung_import_is_an_import_failure() {
    let client = start("FAKE_IMPORT");
    let started = Instant::now();
    match client.import(&ImportSource::default()) {
        Err(ImportFailure::Plugin(e)) => assert_deadline(&e, "import", started),
        other => panic!("expected the deadline, got {other:?}"),
    }
}

#[test]
fn a_hung_schema_export_is_a_run_failure() {
    let client = start("FAKE_SCHEMAS");
    let request = SchemaRequest {
        work_dir: context("schemas").work_dir,
        ..SchemaRequest::default()
    };
    let started = Instant::now();
    match client.export_schemas(&request) {
        Err(RunFailure::Plugin(e)) => assert_deadline(&e, "export_schemas", started),
        other => panic!("expected the deadline, got {other:?}"),
    }
}

#[test]
fn a_hung_outputs_read_is_a_run_failure() {
    let client = start("FAKE_OUTPUTS");
    let started = Instant::now();
    match client.outputs(&context("outputs")) {
        Err(RunFailure::Plugin(e)) => assert_deadline(&e, "outputs", started),
        other => panic!("expected the deadline, got {other:?}"),
    }
}

#[test]
fn a_hung_identifiers_read_is_a_run_failure() {
    let client = start("FAKE_IDENTIFIERS");
    let started = Instant::now();
    match client.identifiers(&context("identifiers")) {
        Err(RunFailure::Plugin(e)) => assert_deadline(&e, "identifiers", started),
        other => panic!("expected the deadline, got {other:?}"),
    }
}

#[test]
fn a_hung_inspect_is_a_run_failure() {
    let client = start("FAKE_INSPECT");
    let started = Instant::now();
    match client.inspect(&context("inspect"), &Artifact::default(), "a", "web01") {
        Err(RunFailure::Plugin(e)) => assert_deadline(&e, "inspect", started),
        other => panic!("expected the deadline, got {other:?}"),
    }
}

/// The numbers the owner chose (decision 0077): the pure calls are tight,
/// the calls that run the tool sit above the SDK's own 600 s fetch limit.
#[test]
fn the_default_deadlines_are_the_chosen_numbers() {
    let secs = |d: Duration| d.as_secs();
    assert_eq!(secs(EMIT_TIMEOUT), 120);
    assert_eq!(secs(IMPORT_TIMEOUT), 120);
    assert_eq!(secs(EXPORT_SCHEMAS_TIMEOUT), 900);
    assert_eq!(secs(OUTPUTS_TIMEOUT), 60);
    assert_eq!(secs(IDENTIFIERS_TIMEOUT), 600);
    assert_eq!(secs(INSPECT_TIMEOUT), 600);
    let d = Deadlines::default();
    assert_eq!(
        [
            d.emit,
            d.import,
            d.export_schemas,
            d.outputs,
            d.identifiers,
            d.inspect
        ],
        [
            EMIT_TIMEOUT,
            IMPORT_TIMEOUT,
            EXPORT_SCHEMAS_TIMEOUT,
            OUTPUTS_TIMEOUT,
            IDENTIFIERS_TIMEOUT,
            INSPECT_TIMEOUT
        ]
    );
}

/// No unary call waits outside the one helper that carries its deadline:
/// every `block_on` in the client is the helper's, the handshake's (bounded
/// by its own timeout) or a streaming run's (bounded by its stop
/// conditions), and none of them names a unary call.
#[test]
fn no_unary_call_is_awaited_outside_the_helper() {
    let source = include_str!("../src/client.rs");
    let unary = [
        "emit",
        "import",
        "export_schemas",
        "outputs",
        "identifiers",
        "inspect",
        "check",
        "probe",
        "facts",
    ];
    let mut helper = 0;
    for (at, _) in source.match_indices("block_on(") {
        let window: String = source[at..].chars().take(200).collect();
        if window.contains("call(request)") {
            helper += 1;
            continue;
        }
        for name in unary {
            assert!(
                !window.contains(&format!(".{name}(")),
                "a {name} call is awaited outside the helper:\n{window}"
            );
        }
    }
    assert_eq!(helper, 1, "there is one helper");
}
