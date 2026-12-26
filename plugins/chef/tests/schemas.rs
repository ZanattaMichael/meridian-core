//! Exporting schemas against a stand-in client and resource inspector: the
//! inspector's JSON becomes schemas, a missing inspector falls back, and
//! each failure is an error naming the program. The real client is asked
//! in `real.rs`.

#![cfg(unix)]

use std::path::Path;

use meridian_plugin_testkit::{graph_from_text, scratch, stand_in, KeptLog};
use meridian_sdk::{ParamKind, SchemaRequest, SchemaSource};
use meridian_target_chef::ChefSchemas;

const TMP: &str = env!("CARGO_TARGET_TMPDIR");

const SITE: &str = "apiVersion: meridian/v1\nkind: ResourceSet\nmetadata:\n  name: web\nspec:\n  target: chef\n  targetHost:\n    from: inline\n    host: localhost\n  resources:\n    - id: apt\n      type: apt_update\n      params:\n        frequency: 86400\n    - id: motd\n      type: native/file\n      params:\n        path: /etc/motd\n    - id: mine\n      type: my_cookbook_thing\n      params:\n        x: 1\n    - id: shared\n      type: file\n      params:\n        path: /etc/issue\n        content: hi\n";

const INSPECTED: &str = r#"{"apt_update": {"description": "Use the apt_update resource to manage APT repository updates.\n\nMore text.", "actions": {"periodic": "Update the repository", "update": "Update now", "nothing": ""}, "properties": [{"name": "frequency", "is": ["Integer"], "description": "How often, in seconds.", "required": false}, {"name": "name", "is": "String", "required": true}, {"name": "frequency", "is": ["Integer"]}]}, "file": {"description": "Manage files.", "actions": ["create", "delete", "nothing"], "properties": [{"name": "path", "is": "String", "required": ["create"]}, {"name": "force_unlink", "is": ["true", "false"]}, {"name": "content", "is": "String, NilClass"}]}, "cron": {"description": "Manage cron entries.", "actions": {"create": ""}}, "broken": 7}"#;

fn request(dir: &Path) -> SchemaRequest {
    SchemaRequest::new(
        dir.join("work"),
        vec![graph_from_text("web.yaml", SITE, "chef")],
    )
}

fn client(dir: &Path) -> String {
    stand_in(dir, "chef-client", "echo 'Chef Infra Client: 18.5.0'")
        .display()
        .to_string()
}

fn inspector(dir: &Path, body: &str) -> String {
    stand_in(dir, "chef-resource-inspector", body)
        .display()
        .to_string()
}

#[test]
fn the_inspector_describes_used_resources_and_names_the_rest() {
    let dir = scratch(TMP, "schemas-inspected");
    let schemas = ChefSchemas {
        client: client(&dir),
        inspector: inspector(&dir, &format!("printf '%s\\n' '{INSPECTED}'")),
    };
    let log = KeptLog::default();
    let export = schemas
        .export(&request(&dir), &log)
        .unwrap_or_else(|e| panic!("{e}\n{}", log.text().join("\n")));
    assert_eq!(export.tool, "chef");
    assert_eq!(export.tool_version, "18.5.0");
    assert_eq!(export.pins.get("chef").map(String::as_str), Some("18.5.0"));

    let apt = export
        .schemas
        .iter()
        .find(|s| s.r#type == "apt_update")
        .unwrap();
    assert_eq!(
        apt.description,
        "Use the apt_update resource to manage APT repository updates."
    );
    assert_eq!(apt.source, "chef 18.5.0");
    assert_eq!(
        apt.actions,
        ["periodic", "update"],
        "nothing is not an action to offer"
    );
    let names: Vec<&str> = apt.params.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        ["frequency", "name"],
        "sorted, and the repeat dropped"
    );
    assert_eq!(
        apt.find_param("frequency").unwrap().kind,
        ParamKind::Integer
    );
    assert!(
        !apt.find_param("name").unwrap().required,
        "the id is the name"
    );

    // A Chef resource whose bare name a shared type has taken is native/<name>.
    let file = export
        .schemas
        .iter()
        .find(|s| s.r#type == "native/file")
        .unwrap();
    assert_eq!(file.actions, ["create", "delete"]);
    assert_eq!(
        file.find_param("force_unlink").unwrap().kind,
        ParamKind::Bool
    );
    assert_eq!(
        file.find_param("content").unwrap().kind,
        ParamKind::Any,
        "two types"
    );

    let cron = export
        .schemas
        .iter()
        .find(|s| s.r#type == "native/cron")
        .unwrap();
    assert!(cron.open && cron.params.is_empty(), "named only");

    let notes = export.notes.join("\n");
    assert!(
        notes.contains("my_cookbook_thing is not a resource"),
        "{notes}"
    );
    assert!(
        notes.contains("1 other resource listed by name only"),
        "{notes}"
    );
    assert!(!notes.contains("file is not a resource"), "{notes}");
}

#[test]
fn an_inspector_that_does_not_run_is_an_error_saying_where_it_comes_from() {
    for (case, body, says) in [
        // A failing inspector is followed by the fallbacks; the last one
        // tried (not on PATH here) is what the error reports.
        (
            "fails",
            Some("echo 'ruby crashed' >&2; exit 1"),
            "could not run cinc-resource-inspector",
        ),
        (
            "not-json",
            Some("echo 'Loading...'"),
            "output could not be read",
        ),
        ("missing", None, "could not be run"),
    ] {
        let dir = scratch(TMP, &format!("schemas-inspector-{case}"));
        let inspector = match body {
            Some(body) => inspector(&dir, body),
            None => dir.join("no-such-inspector").display().to_string(),
        };
        let schemas = ChefSchemas {
            client: client(&dir),
            inspector,
        };
        let log = KeptLog::default();
        let error = schemas.export(&request(&dir), &log).expect_err(case);
        assert!(error.msg.contains(says), "{case}: {}", error.msg);
        if case != "not-json" {
            assert!(
                error.msg.ends_with("it comes with the Chef or Cinc client"),
                "{case}: {}",
                error.msg
            );
            assert!(
                log.text()
                    .iter()
                    .any(|l| l.contains("does not run; trying cinc-resource-inspector")),
                "{case}: {:?}",
                log.text()
            );
        }
    }
}

#[test]
fn a_client_that_cannot_say_its_version_stops_the_export() {
    let dir = scratch(TMP, "schemas-no-client");
    let schemas = ChefSchemas {
        client: stand_in(&dir, "chef-client", "exit 1")
            .display()
            .to_string(),
        inspector: inspector(&dir, "echo '{}'"),
    };
    let error = schemas
        .export(&request(&dir), &KeptLog::default())
        .expect_err("no version");
    assert!(error.msg.contains("--version failed"), "{}", error.msg);
}
