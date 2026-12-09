//! What the documentation states and the code can check: the shape of every
//! decision record, the common infrastructure type list, the commands exempt
//! from `--output json`, and the report formats. Each failure names the page
//! and what it and the code disagree on.
//!
//! These pages say what the product does in a sentence, which is exactly the
//! kind of statement that drifts when the code moves and nobody rereads it.
//! Nothing here rewrites a page: a disagreement fails the build, and a person
//! decides which of the two is right.

use std::collections::BTreeSet;
use std::fs;

use meridian_plugin_testkit::repo_root;

const TYPES_PAGE: &str = "docs/reference/dsl/common-infrastructure-types.md";
const IAC_PAGE: &str = "docs/reference/dsl/infrastructure-as-code.md";
const CLI_JSON_PAGE: &str = "docs/reference/cli-json.md";
const REPORTING_PAGE: &str = "docs/reference/reporting.md";
const TROUBLESHOOTING_PAGE: &str = "docs/operations/troubleshooting.md";
const DIAGNOSE_COMMAND: &str = "crates/meridian-cli/src/commands/diagnose.rs";
const DECISIONS: &str = "docs/decisions";

fn read(path: &str) -> String {
    let full = repo_root().join(path);
    fs::read_to_string(&full).unwrap_or_else(|err| panic!("{path}: {err}"))
}

/// Every `[text](target)` target on the page, in the order they appear.
fn links(page: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = page;
    while let Some(open) = rest.find("](") {
        let after = &rest[open + 2..];
        let Some(close) = after.find(')') else { break };
        found.push(after[..close].to_string());
        rest = &after[close..];
    }
    found
}

fn count_word(n: usize) -> &'static str {
    const WORDS: [&str; 13] = [
        "Zero", "One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight", "Nine", "Ten",
        "Eleven", "Twelve",
    ];
    WORDS
        .get(n)
        .copied()
        .unwrap_or_else(|| panic!("{n} common types: add a word to count_word"))
}

/// The decision records are indexed in `docs/decisions/README.md`, so that page
/// is the roster: every tracked record has a row there.
#[test]
fn every_decision_record_has_context_the_choice_and_alternatives() {
    let index = read(&format!("{DECISIONS}/README.md"));
    let roster: Vec<String> = links(&index)
        .into_iter()
        .filter(|target| target.ends_with(".md") && !target.contains('/'))
        .collect();
    assert!(
        roster.len() > 60,
        "{DECISIONS}/README.md lists {} records, which is fewer than the directory holds",
        roster.len()
    );

    for record in &roster {
        let path = format!("{DECISIONS}/{record}");
        let text = read(&path);
        let sections: Vec<&str> = text
            .lines()
            .filter_map(|line| line.strip_prefix("## "))
            .map(str::trim)
            .collect();
        assert_eq!(
            sections,
            ["Context", "The choice", "Alternatives"],
            "{path} must carry exactly these three `##` sections; anything else it has to say \
             belongs under one of them as a `###`"
        );
    }
}

#[test]
fn the_common_types_page_lists_exactly_what_the_sdk_declares() {
    let declared = meridian_sdk::infra::common_type_names();
    let page = read(TYPES_PAGE);
    let paragraph = page
        .split("\n\n")
        .nth(1)
        .unwrap_or_else(|| panic!("{TYPES_PAGE} must open with a paragraph naming the types"));
    let listed: BTreeSet<&str> = paragraph.split('`').skip(1).step_by(2).collect();
    let declared: BTreeSet<&str> = declared.iter().copied().collect();
    assert_eq!(
        listed, declared,
        "{TYPES_PAGE} lists a different set of types from `meridian_sdk::infra::common_type_names()`"
    );
    assert!(
        paragraph.starts_with(&format!("{} resource types", count_word(declared.len()))),
        "{TYPES_PAGE} opens with \"{}\", not the count of the types it lists",
        paragraph.lines().next().unwrap_or_default()
    );

    // The page that introduces the common types to a reader counts them too.
    let iac = read(IAC_PAGE);
    assert!(
        iac.contains(&format!(
            "{} resource types are Meridian's own",
            count_word(declared.len())
        )),
        "{IAC_PAGE} does not state that there are {} common types",
        declared.len()
    );
}

#[test]
fn the_commands_exempt_from_json_output_are_the_three_the_page_names() {
    let page = read(CLI_JSON_PAGE);
    let line = page
        .lines()
        .find(|line| line.contains("are unaffected"))
        .unwrap_or_else(|| {
            panic!("{CLI_JSON_PAGE} no longer says which commands `--output json` leaves alone")
        });
    for exempt in ["`meridian schema`", "`import`", "`lsp`"] {
        assert!(
            line.contains(exempt),
            "{CLI_JSON_PAGE} does not name {exempt} among the commands `--output json` leaves alone"
        );
    }
    for other in [
        "validate", "compile", "plan", "apply", "drift", "report", "lint", "mcp", "doctor",
    ] {
        assert!(
            !line.contains(other),
            "{CLI_JSON_PAGE} names {other} among the exemptions; there are three, and a command \
             that prints a result object is not one of them"
        );
    }
}

#[test]
fn the_reporting_page_does_not_call_sarif_missing() {
    let page = read(REPORTING_PAGE);
    let intro = page
        .split("\n## ")
        .next()
        .unwrap_or_else(|| panic!("{REPORTING_PAGE} must open with an introduction"));
    assert!(
        intro.contains("SARIF"),
        "{REPORTING_PAGE} does not list SARIF among the report formats, and `--report sarif=FILE` \
         writes one"
    );
    if let Some((_, rest)) = intro.split_once("Not yet:") {
        assert!(
            !rest.contains("SARIF"),
            "{REPORTING_PAGE} calls SARIF missing while its own `### sarif` section documents it"
        );
    }
}

/// The `--against` example shows the header the command prints. Its words are
/// taken from `diagnose.rs` rather than written again here, so changing one
/// without the other fails.
#[test]
fn the_against_example_quotes_the_header_diagnose_prints() {
    let source = read(DIAGNOSE_COMMAND);
    let printed = source
        .split('"')
        .find(|piece| piece.contains("the last run in which"))
        .unwrap_or_else(|| {
            panic!(
                "{DIAGNOSE_COMMAND} no longer says which run it compared with; \
                 {TROUBLESHOOTING_PAGE} shows that line"
            )
        });
    let page = read(TROUBLESHOOTING_PAGE);
    let example = page
        .lines()
        .find(|line| line.starts_with("against "))
        .unwrap_or_else(|| panic!("{TROUBLESHOOTING_PAGE} no longer shows a `--against` example"));
    assert!(
        example.ends_with(&format!("{printed}:")),
        "{TROUBLESHOOTING_PAGE} shows `{example}`, but the command prints \
         `against <run>{printed}:`"
    );
}
