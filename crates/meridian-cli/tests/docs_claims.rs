//! What the documentation states and the code can check: the shape of every
//! decision record, the common infrastructure type list, the commands exempt
//! from `--output json`, the report formats, and the words a file diff prints.
//! Each failure names the page and what it and the code disagree on.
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
const COMPARE_SOURCE: &str = "crates/meridian-orchestrator/src/compare.rs";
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

/// Every backticked span in a line, in the order they appear.
fn backticked(line: &str) -> Vec<&str> {
    line.split('`').skip(1).step_by(2).collect()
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
/// is the roster: every tracked record has a row there, and every row a file.
#[test]
fn every_decision_record_has_context_the_choice_and_alternatives() {
    let index = read(&format!("{DECISIONS}/README.md"));
    let roster: BTreeSet<String> = links(&index)
        .into_iter()
        .filter(|target| target.ends_with(".md") && !target.contains('/'))
        .collect();

    // A record that nobody added to the roster would otherwise go unchecked.
    let mut on_disk: BTreeSet<String> = BTreeSet::new();
    let entries = fs::read_dir(repo_root().join(DECISIONS))
        .unwrap_or_else(|err| panic!("{DECISIONS}: {err}"));
    for entry in entries {
        let name = entry.expect("a readable directory entry").file_name();
        if name != "README.md" {
            on_disk.insert(name.to_string_lossy().into_owned());
        }
    }
    assert_eq!(
        roster, on_disk,
        "{DECISIONS}/README.md lists a different set of records from the directory: a record \
         missing from the roster is never checked, and a row with no file is a broken link"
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
    // The exact set, so a fourth command cannot join the list unnoticed: a
    // negative list only rejects the names somebody thought of.
    assert_eq!(
        backticked(line),
        ["meridian schema", "import", "--out", "lsp"],
        "{CLI_JSON_PAGE} names a different set of commands `--output json` leaves alone: the \
three are `meridian schema`, `import` without `--out`, and `lsp`, and a command that prints \
a result object is not one of them"
    );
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

/// The row that explains a file diff names every kind of change the tool prints,
/// and no other: the words are read from `FileChange::as_str`, so adding one
/// without the page, or naming one the tool cannot print, fails here.
#[test]
fn the_file_change_row_names_every_word_compare_prints() {
    let source = read(COMPARE_SOURCE);
    let block = source
        .split_once("impl FileChange")
        .and_then(|(_, rest)| rest.split_once("\n}\n"))
        .map(|(block, _)| block)
        .unwrap_or_else(|| panic!("{COMPARE_SOURCE} no longer implements FileChange"));
    let mut printed: Vec<&str> = block
        .lines()
        .filter_map(|line| line.split_once("=> \""))
        .filter_map(|(_, rest)| rest.split_once('"'))
        .map(|(word, _)| word)
        .collect();
    let count = printed.len();
    assert_eq!(
        count, 3,
        "{COMPARE_SOURCE} prints {count} kinds of file change, so {TROUBLESHOOTING_PAGE} \
names three"
    );
    printed.sort_unstable();

    let page = read(TROUBLESHOOTING_PAGE);
    let row = page
        .lines()
        .find(|line| line.starts_with("| `<path>: "))
        .unwrap_or_else(|| {
            panic!("{TROUBLESHOOTING_PAGE} no longer explains a `<path>: <change>` line")
        });
    let mut named: Vec<&str> = row
        .split("`<path>: ")
        .skip(1)
        .filter_map(|rest| rest.split_once('`'))
        .map(|(word, _)| word)
        .collect();
    named.sort_unstable();
    assert_eq!(
        named, printed,
        "{TROUBLESHOOTING_PAGE} names a different set of file changes from the ones \
{COMPARE_SOURCE} prints"
    );
}

/// The pages that describe the stored teardown say what makes `destroy` refuse
/// an edited one — its source having changed. An edited teardown whose source is
/// unchanged runs (`an_edited_teardown_runs_while_its_source_is_unchanged`), so a
/// page that leaves the condition out reads as though it always refuses.
#[test]
fn every_configuration_management_page_says_when_destroy_refuses_an_edited_teardown() {
    const CLAIM: &str = "if its source has changed, `destroy` refuses it";
    for page in [
        "docs/targets/ansible.md",
        "docs/targets/chef.md",
        "docs/targets/dsc.md",
        "docs/targets/puppet.md",
        "docs/targets/salt.md",
    ] {
        // The pages hard-wrap, so compare on the words alone.
        let text = read(page).split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            text.contains(CLAIM),
            "{page} does not say {CLAIM}: without the condition it reads as though \
`destroy` always refused an edited teardown, and one whose source is unchanged runs"
        );
    }
}
