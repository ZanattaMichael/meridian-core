//! Exporting schemas against a stand-in `dsc` and `pwsh`: native resources
//! from `dsc resource schema`, module resources from the PowerShell script's
//! marked line, and what each failure does. The real tools are asked in
//! `real.rs`.

#![cfg(unix)]

use std::path::Path;

use meridian_plugin_testkit::{graph_from_text, scratch, stand_in, KeptLog};
use meridian_sdk::{ParamKind, SchemaRequest, SchemaSource};
use meridian_target_dsc::DscSchemas;

const TMP: &str = env!("CARGO_TARGET_TMPDIR");

const SITE: &str = "apiVersion: meridian/v1\nkind: ResourceSet\nmetadata:\n  name: web\nspec:\n  target: dsc\n  targetHost:\n    from: inline\n    host: web01\n  resources:\n    - id: reg\n      type: Microsoft.Windows/Registry\n      params:\n        keyPath: HKLM\\Software\\Meridian\n    - id: iis\n      type: PSDscResources/WindowsFeature\n      params:\n        Name: Web-Server\n    - id: gone\n      type: NoSuchModule/Thing\n      params:\n        Name: x\n";

const LIST: &str = r#"{"type":"Microsoft.Windows/Registry","version":"1.0.0","description":"Manage registry keys and values"}
{"type":"Microsoft/OSInfo","version":"","description":"Returns information about the operating system"}"#;

const REGISTRY_SCHEMA: &str = r#"{"type":"object","required":["keyPath"],"additionalProperties":false,"properties":{"keyPath":{"type":"string","description":"The path of the key"},"valueName":{"type":"string"},"_exist":{"type":"boolean"}}}"#;

const MODULES: &str = r#"MERIDIAN-SCHEMAS:{"PowerShell":"7.4.6","Resources":[{"Name":"WindowsFeature","Module":"PSDscResources","Version":"2.12.0.0","Properties":[{"Name":"Name","PropertyType":"[string]","IsMandatory":true,"Values":[]},{"Name":"Ensure","PropertyType":"[string]","IsMandatory":false,"Values":["Absent","Present"]},{"Name":"IncludeAllSubFeature","PropertyType":"[bool]","IsMandatory":false,"Values":[]},{"Name":"Source","PropertyType":"[string[]]","IsMandatory":false,"Values":[]}]}],"Problems":["Get-DscResource -Module NoSuchModule: not found",""]}"#;

fn request(dir: &Path) -> SchemaRequest {
    SchemaRequest::new(
        dir.join("work"),
        vec![graph_from_text("web.yaml", SITE, "dsc")],
    )
}

fn dsc(dir: &Path, body: &str) -> String {
    stand_in(dir, "dsc", body).display().to_string()
}

/// A `dsc` that lists two native resources and shows the registry's schema.
fn working_dsc(dir: &Path) -> String {
    dsc(
        dir,
        &format!(
            "case \"$*\" in\n\
             --version) echo 'dsc 3.1.0' ;;\n\
             'resource list --output-format json') printf '%s\\n' '{LIST}' ;;\n\
             'resource schema --resource Microsoft.Windows/Registry --output-format json') printf '%s\\n' '{REGISTRY_SCHEMA}' ;;\n\
             *) echo \"unexpected: $*\" >&2; exit 2 ;;\n\
             esac"
        ),
    )
}

fn pwsh(dir: &Path, body: &str) -> String {
    stand_in(dir, "pwsh", body).display().to_string()
}

#[test]
fn native_and_module_resources_are_described_and_the_rest_named() {
    let dir = scratch(TMP, "schemas-both");
    let script = dir.join("script.ps1");
    let schemas = DscSchemas {
        dsc: working_dsc(&dir),
        program: pwsh(
            &dir,
            &format!(
                "for a; do last=\"$a\"; done\n\
                 printf '%s' \"$last\" > '{}'\n\
                 echo 'WARNING: some noise first'\n\
                 printf '%s\\n' '{MODULES}'",
                script.display()
            ),
        ),
    };
    let log = KeptLog::default();
    let export = schemas
        .export(&request(&dir), &log)
        .unwrap_or_else(|e| panic!("{e}\n{}", log.text().join("\n")));
    assert_eq!(export.tool, "dsc");
    assert_eq!(export.tool_version, "3.1.0");

    let registry = export
        .schemas
        .iter()
        .find(|s| s.r#type == "Microsoft.Windows/Registry")
        .expect("the registry is described");
    assert_eq!(registry.description, "Manage registry keys and values");
    assert_eq!(registry.source, "dsc 1.0.0");
    assert!(!registry.open, "additionalProperties is false");
    let key = registry.find_param("keyPath").unwrap();
    assert!(key.required);
    assert_eq!(key.description, "The path of the key");
    assert!(registry
        .find_param("valueName")
        .is_some_and(|p| !p.required));
    assert_eq!(
        export
            .pins
            .get("Microsoft.Windows/Registry")
            .map(String::as_str),
        Some("1.0.0")
    );

    let os = export
        .schemas
        .iter()
        .find(|s| s.r#type == "Microsoft/OSInfo")
        .expect("an unused native resource is listed by name");
    assert!(os.open && os.params.is_empty());
    assert_eq!(os.source, "dsc", "no version, so the source is dsc alone");

    let feature = export
        .schemas
        .iter()
        .find(|s| s.r#type == "PSDscResources/WindowsFeature")
        .expect("the module resource is described");
    assert_eq!(feature.source, "PSDscResources 2.12.0.0");
    let names: Vec<&str> = feature.params.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["Ensure", "IncludeAllSubFeature", "Name", "Source"]);
    let param = |n: &str| feature.find_param(n).unwrap();
    assert!(param("Name").required && !param("Ensure").required);
    assert_eq!(param("Ensure").values, ["Absent", "Present"]);
    assert_eq!(param("IncludeAllSubFeature").kind, ParamKind::Bool);
    assert_eq!(param("Source").kind, ParamKind::List);
    assert_eq!(param("Name").description, "PowerShell type [string].");
    assert_eq!(
        export.pins.get("powershell").map(String::as_str),
        Some("7.4.6")
    );
    assert_eq!(
        export.pins.get("PSDscResources").map(String::as_str),
        Some("2.12.0.0")
    );

    let notes = export.notes.join("\n");
    assert!(
        notes.contains("PowerShell: Get-DscResource -Module NoSuchModule: not found"),
        "{notes}"
    );
    assert!(
        notes.contains("no DSC resources were found in module NoSuchModule"),
        "{notes}"
    );
    assert!(
        notes.contains("neither PowerShell nor dsc describes NoSuchModule/Thing"),
        "{notes}"
    );
    assert!(
        !notes.contains("PowerShell: \n"),
        "an empty problem is not a note"
    );

    // The script asks for exactly the modules the documents use, quoted.
    let script = std::fs::read_to_string(script).unwrap();
    assert!(
        script.contains("foreach ($m in @('NoSuchModule', 'PSDscResources'))"),
        "{script}"
    );
    assert!(script.contains("'MERIDIAN-SCHEMAS:'"), "{script}");
}

#[test]
fn without_dsc_only_powershell_is_asked_and_that_is_noted() {
    let dir = scratch(TMP, "schemas-no-dsc");
    let schemas = DscSchemas {
        dsc: dir.join("not-installed").display().to_string(),
        program: pwsh(&dir, &format!("printf '%s\\n' '{MODULES}'")),
    };
    let export = schemas.export(&request(&dir), &KeptLog::default()).unwrap();
    assert_eq!(export.tool_version, "");
    let notes = export.notes.join("\n");
    assert!(notes.contains("dsc (DSC v3) is not installed"), "{notes}");
    // The native resource now belongs to a "module" PowerShell did not find.
    assert!(
        notes.contains("no DSC resources were found in module Microsoft.Windows"),
        "{notes}"
    );
    assert!(export
        .schemas
        .iter()
        .any(|s| s.r#type == "PSDscResources/WindowsFeature"));
}

#[test]
fn a_native_list_written_as_one_array_is_read_too() {
    let dir = scratch(TMP, "schemas-array");
    let schemas = DscSchemas {
        dsc: dsc(
            &dir,
            "case \"$*\" in\n\
             --version) echo 'dsc 3.0.2' ;;\n\
             'resource list'*) echo '[{\"type\":\"Microsoft/OSInfo\",\"version\":\"0.1.0\"},{\"version\":\"no type\"},7]' ;;\n\
             *) exit 2 ;;\n\
             esac",
        ),
        program: pwsh(&dir, "echo 'MERIDIAN-SCHEMAS:{\"PowerShell\":\"7.4.0\",\"Resources\":{\"Name\":\"WindowsFeature\",\"Module\":\"PSDscResources\",\"Version\":\"\",\"Properties\":[]},\"Problems\":[]}'"),
    };
    let text = "apiVersion: meridian/v1\nkind: ResourceSet\nmetadata:\n  name: web\nspec:\n  target: dsc\n  targetHost:\n    from: inline\n    host: web01\n  resources:\n    - id: iis\n      type: PSDscResources/WindowsFeature\n      params:\n        Name: Web-Server\n";
    let request = SchemaRequest::new(
        dir.join("work"),
        vec![graph_from_text("web.yaml", text, "dsc")],
    );
    let export = schemas.export(&request, &KeptLog::default()).unwrap();
    let names: Vec<&str> = export.schemas.iter().map(|s| s.r#type.as_str()).collect();
    assert!(names.contains(&"Microsoft/OSInfo"), "{names:?}");
    let feature = export
        .schemas
        .iter()
        .find(|s| s.r#type == "PSDscResources/WindowsFeature")
        .expect("one resource, not in a list, is read");
    assert_eq!(
        feature.source, "PSDscResources",
        "no version, so the module alone"
    );
    assert!(!export.pins.contains_key("PSDscResources"));
}

/// Makes the two programs for one case, in that case's directory.
type Sources<'a> = dyn Fn(&Path) -> DscSchemas + 'a;

#[test]
fn each_failing_call_is_an_error_naming_what_failed() {
    let answering_list = |dir: &Path, schema: &str| {
        dsc(
            dir,
            &format!(
                "case \"$*\" in\n\
                 --version) echo 'dsc 3.1.0' ;;\n\
                 'resource list'*) printf '%s\\n' '{LIST}' ;;\n\
                 'resource schema'*) {schema} ;;\n\
                 esac"
            ),
        )
    };
    let fine_pwsh = |dir: &Path| pwsh(dir, &format!("printf '%s\\n' '{MODULES}'"));
    let cases: Vec<(&str, Box<Sources<'_>>, &str)> = vec![
        (
            "list",
            Box::new(|dir: &Path| {
                DscSchemas {
                dsc: dsc(dir, "case \"$1\" in --version) echo 'dsc 3.1.0' ;; *) echo nope >&2; exit 1 ;; esac"),
                program: fine_pwsh(dir),
            }
            }),
            "dsc resource list failed",
        ),
        (
            "schema-fails",
            Box::new(move |dir: &Path| DscSchemas {
                dsc: answering_list(dir, "exit 4"),
                program: fine_pwsh(dir),
            }),
            "dsc could not show the schema of Microsoft.Windows/Registry",
        ),
        (
            "schema-not-json",
            Box::new(move |dir: &Path| DscSchemas {
                dsc: answering_list(dir, "echo 'not json'"),
                program: fine_pwsh(dir),
            }),
            "the schema of Microsoft.Windows/Registry could not be read",
        ),
        (
            "pwsh-fails",
            Box::new(|dir: &Path| DscSchemas {
                dsc: working_dsc(dir),
                program: pwsh(dir, "echo broken >&2; exit 1"),
            }),
            "PowerShell could not list the DSC resources",
        ),
        (
            "pwsh-no-mark",
            Box::new(|dir: &Path| DscSchemas {
                dsc: working_dsc(dir),
                program: pwsh(dir, "echo 'all done'"),
            }),
            "PowerShell finished without reporting the resources",
        ),
        (
            "pwsh-bad-json",
            Box::new(|dir: &Path| DscSchemas {
                dsc: working_dsc(dir),
                program: pwsh(dir, "echo 'MERIDIAN-SCHEMAS:[1, 2'"),
            }),
            "what PowerShell reported could not be read",
        ),
        (
            "pwsh-not-object",
            Box::new(|dir: &Path| DscSchemas {
                dsc: working_dsc(dir),
                program: pwsh(dir, "echo 'MERIDIAN-SCHEMAS:[1, 2]'"),
            }),
            "not an object",
        ),
    ];
    for (case, schemas, says) in cases {
        let dir = scratch(TMP, &format!("schemas-fail-{case}"));
        let error = schemas(&dir)
            .export(&request(&dir), &KeptLog::default())
            .expect_err(case);
        assert!(error.msg.contains(says), "{case}: {}", error.msg);
    }
}

#[test]
fn the_work_directory_that_cannot_be_made_is_an_error() {
    let dir = scratch(TMP, "schemas-no-work");
    std::fs::write(dir.join("file"), "in the way").unwrap();
    let schemas = DscSchemas {
        dsc: working_dsc(&dir),
        program: pwsh(&dir, "exit 0"),
    };
    let request = SchemaRequest::new(
        dir.join("file").join("work"),
        vec![graph_from_text("web.yaml", SITE, "dsc")],
    );
    let error = schemas
        .export(&request, &KeptLog::default())
        .expect_err("no work dir");
    assert!(error.msg.starts_with("could not create"), "{}", error.msg);
}
