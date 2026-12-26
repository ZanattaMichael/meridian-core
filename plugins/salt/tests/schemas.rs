//! Exporting schemas against a stand-in `salt-call`: what each of its
//! answers becomes, and what a failure of each call does. The real Salt is
//! asked in `real_salt.rs`.

#![cfg(unix)]

use std::path::Path;

use meridian_plugin_testkit::{graph_from_text, scratch, stand_in, KeptLog};
use meridian_sdk::{SchemaRequest, SchemaSource};
use meridian_target_salt::SaltSchemas;

const TMP: &str = env!("CARGO_TARGET_TMPDIR");

const SITE: &str = "apiVersion: meridian/v1\nkind: ResourceSet\nmetadata:\n  name: site\nspec:\n  target: salt\n  targetHost:\n    from: inline\n    host: localhost\n  resources:\n    - id: motd\n      type: file\n      params:\n        path: /etc/motd\n        content: hi\n    - id: line\n      type: file.append\n      params:\n        name: /etc/motd\n        text: hi\n    - id: svc\n      type: service.running\n      params:\n        name: sshd\n    - id: nowhere\n      type: example.missing\n      params:\n        x: 1\n";

const ARGSPEC: &str = r#"{"local": {"file.append": {"args": ["name", "text", "makedirs", "source"], "defaults": [false, null]}}}"#;

const DOC: &str = r#"{"local": {"file.append": "\n    .. versionadded:: 0.9.5\n    Ensure that some text appears at the end of a file.\n\n    name\n        The location of the file to append to.\n\n    text\n        The text to be appended, which can be a single string or a list\n        of strings.\n\n    CLI Example:\n"}}"#;

/// A `salt-call` that answers each query with `answers`, a `case` body.
fn salt_call(dir: &Path, answers: &str) -> SaltSchemas {
    let script = format!(
        "case \"$*\" in\n\
         --version) echo 'salt-call 3007.1 (Chlorine)' ;;\n\
         {answers}\n\
         *) echo \"unexpected: $*\" >&2; exit 2 ;;\n\
         esac"
    );
    SaltSchemas {
        program: stand_in(dir, "salt-call", &script).display().to_string(),
        extra_args: vec!["--config-dir=/srv/conf".to_owned()],
    }
}

fn request(dir: &Path) -> SchemaRequest {
    SchemaRequest::new(
        dir.join("schemas"),
        vec![graph_from_text("site.yaml", SITE, "salt")],
    )
}

const LISTED: &str = "*sys.list_state_functions*) echo '{\"local\": [\"file.append\", \"file.managed\", \"pkg.installed\", \"service.running\"]}' ;;";

#[test]
fn a_used_function_is_described_from_its_argspec_and_doc_and_the_rest_by_name() {
    let dir = scratch(TMP, "schemas-described");
    let answers = format!(
        "{LISTED}\n\
         *'sys.state_argspec file.append') echo '{ARGSPEC}' ;;\n\
         *'sys.state_doc file.append') printf '%s\n' '{DOC}' ;;\n\
         *'sys.state_argspec service.running') echo boom >&2; exit 1 ;;\n\
         *'sys.state_doc'*) echo '{{\"local\": {{}}}}' ;;"
    );
    let log = KeptLog::default();
    let export = salt_call(&dir, &answers)
        .export(&request(&dir), &log)
        .unwrap_or_else(|e| panic!("{e}\n{}", log.text().join("\n")));

    assert_eq!(export.tool, "salt");
    assert_eq!(export.tool_version, "3007.1");
    assert_eq!(export.pins.get("salt").map(String::as_str), Some("3007.1"));

    let append = export
        .schemas
        .iter()
        .find(|s| s.r#type == "file.append")
        .expect("file.append is described");
    assert_eq!(
        append.description,
        "Ensure that some text appears at the end of a file."
    );
    assert_eq!(append.source, "salt 3007.1");
    assert!(append.open, "a state takes requisites too");
    assert_eq!(append.actions, ["watch"]);
    let names: Vec<&str> = append.params.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        ["makedirs", "name", "source", "text"],
        "sorted by name"
    );
    let param = |n: &str| append.find_param(n).unwrap();
    assert!(!param("name").required, "the id supplies the name");
    assert!(param("text").required, "no default");
    assert!(
        !param("makedirs").required && !param("source").required,
        "have defaults"
    );
    assert_eq!(
        param("name").description,
        "The location of the file to append to."
    );
    assert!(
        param("text").description.ends_with("a list of strings."),
        "{:?}",
        param("text")
    );

    for by_name in ["file.managed", "pkg.installed"] {
        let schema = export.schemas.iter().find(|s| s.r#type == by_name).unwrap();
        assert!(schema.open && schema.params.is_empty(), "{by_name}");
        assert_eq!(schema.source, "salt 3007.1");
    }
    let notes = export.notes.join("\n");
    assert!(
        notes.contains("example.missing is not a state function"),
        "{notes}"
    );
    assert!(
        notes.contains("sys.state_argspec service.running failed: boom"),
        "{notes}"
    );
    assert!(
        notes.contains("other state functions listed by name only"),
        "{notes}"
    );
    // service.running failed to describe, so it is listed by name.
    assert!(export.schemas.iter().any(|s| s.r#type == "service.running"));
    // The meridian type `file` is not a Salt function and is not asked about.
    assert!(!notes.contains("file is not"), "{notes}");
}

#[test]
fn an_argspec_without_the_function_is_noted_and_one_other_function_is_singular() {
    let dir = scratch(TMP, "schemas-empty-argspec");
    let answers = "*sys.list_state_functions*) echo '{\"local\": [\"file.append\", \"service.running\"]}' ;;\n\
         *'sys.state_argspec'*) echo '{\"local\": {}}' ;;\n\
         *'sys.state_doc'*) exit 1 ;;";
    let export = salt_call(&dir, answers)
        .export(&request(&dir), &KeptLog::default())
        .unwrap();
    let notes = export.notes.join("\n");
    assert!(
        notes.contains("sys.state_argspec file.append printed no arguments"),
        "{notes}"
    );
    assert!(
        notes.contains("sys.state_argspec service.running printed no arguments"),
        "{notes}"
    );
    assert!(notes.contains("2 other state functions"), "{notes}");

    let one = scratch(TMP, "schemas-one-other");
    let answers = format!(
        "*sys.list_state_functions*) echo '{{\"local\": [\"file.append\", \"pkg.installed\"]}}' ;;\n\
         *'sys.state_argspec file.append') echo '{ARGSPEC}' ;;\n\
         *'sys.state_doc file.append') printf '%s\n' '{DOC}' ;;"
    );
    let export = salt_call(&one, &answers)
        .export(&request(&one), &KeptLog::default())
        .unwrap();
    assert!(
        export
            .notes
            .iter()
            .any(|n| n.starts_with("1 other state function listed")),
        "{:?}",
        export.notes
    );
}

#[test]
fn a_list_that_fails_or_is_not_salt_output_is_an_error_naming_the_call() {
    for (case, answer, says) in [
        (
            "fails",
            "echo 'minion is down' >&2; exit 1",
            "minion is down",
        ),
        (
            "not-json",
            "echo 'this is not json'",
            "sys.list_state_functions failed",
        ),
        (
            "no-local",
            "echo '{\"remote\": []}'",
            "the answer has no `local` entry",
        ),
    ] {
        let dir = scratch(TMP, &format!("schemas-list-{case}"));
        let answers = format!("*sys.list_state_functions*) {answer} ;;");
        let error = salt_call(&dir, &answers)
            .export(&request(&dir), &KeptLog::default())
            .expect_err(case);
        assert!(error.msg.contains(says), "{case}: {}", error.msg);
        assert!(
            error.msg.contains("salt-call"),
            "{case}: names the program: {}",
            error.msg
        );
    }
}

#[test]
fn a_salt_call_that_cannot_say_its_version_stops_the_export() {
    let dir = scratch(TMP, "schemas-no-version");
    let schemas = SaltSchemas {
        program: stand_in(&dir, "salt-call", "exit 3").display().to_string(),
        extra_args: Vec::new(),
    };
    let error = schemas
        .export(&request(&dir), &KeptLog::default())
        .expect_err("no version");
    assert!(error.msg.contains("--version failed"), "{}", error.msg);
}

#[test]
fn every_call_passes_the_local_json_flags_and_the_configured_arguments() {
    let dir = scratch(TMP, "schemas-arguments");
    let seen = dir.join("seen");
    let answers = format!(
        "*sys.list_state_functions*) echo \"$*\" >> '{0}'; echo '{{\"local\": [\"file.append\"]}}' ;;\n\
         *'sys.state_argspec file.append') echo \"$*\" >> '{0}'; echo '{ARGSPEC}' ;;\n\
         *'sys.state_doc file.append') printf '%s\n' '{DOC}' ;;",
        seen.display()
    );
    salt_call(&dir, &answers)
        .export(&request(&dir), &KeptLog::default())
        .unwrap();
    let seen = std::fs::read_to_string(seen).unwrap();
    for line in seen.lines() {
        assert!(
            line.starts_with("--local --out=json --log-level=quiet --config-dir=/srv/conf "),
            "{line}"
        );
    }
    assert_eq!(seen.lines().count(), 2, "{seen}");
}
