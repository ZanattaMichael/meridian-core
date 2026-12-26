//! The store on its own: what it takes, what it refuses, how it orders and
//! prunes runs, and that it reads only inside its data directory.

use std::fs;
use std::path::PathBuf;

use meridian_orchestrator::{event, Event};
use meridian_report_server::store::{is_name, Appended, Reject, Store};

fn root(test: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("store")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn an_event(run: &str, seq: u64) -> Event {
    Event {
        run: run.to_owned(),
        seq,
        time: format!("2026-11-17T09:14:{seq:02}.000Z"),
        kind: if seq == 1 {
            "run.started"
        } else {
            "step.started"
        }
        .to_owned(),
        workflow: String::new(),
        step: String::new(),
        instance: String::new(),
        endpoint: String::new(),
        target: String::new(),
        attempt: 0,
        detail: Default::default(),
    }
}

fn lines(run: &str, seqs: &[u64]) -> String {
    let events: Vec<Event> = seqs.iter().map(|&s| an_event(run, s)).collect();
    event::to_jsonl(&events)
}

fn run_id(n: usize) -> String {
    format!("2026-11-17T09-00-00Z-{n:04}")
}

#[test]
fn a_name_is_plain_ascii_of_at_most_64_characters_not_starting_with_a_dash() {
    for name in ["shop", "a", "web_01", "a-b-c", "A9", &"x".repeat(64)] {
        assert!(is_name(name), "{name:?} is a name");
    }
    for name in [
        "",
        "-shop",
        "../etc",
        "a/b",
        "a.b",
        "with space",
        "naïve",
        &"x".repeat(65),
    ] {
        assert!(!is_name(name), "{name:?} is not a name");
    }
}

#[test]
fn appended_events_are_counted_and_a_repeat_is_ignored() {
    let store = Store::new(root("append"), 10);
    let run = run_id(1);
    assert_eq!(
        store.append("shop", &run, &lines(&run, &[1, 2])),
        Ok(Appended {
            accepted: 2,
            ignored: 0
        })
    );
    assert_eq!(
        store.append("shop", &run, &lines(&run, &[2, 3, 3])),
        Ok(Appended {
            accepted: 1,
            ignored: 2
        }),
        "a sequence number already held, or twice in one batch, is kept once"
    );
    let seqs: Vec<u64> = store
        .events("shop", &run)
        .unwrap()
        .iter()
        .map(|e| e.seq)
        .collect();
    assert_eq!(seqs, [1, 2, 3]);
}

#[test]
fn nothing_is_stored_when_any_line_is_wrong() {
    let dir = root("all-or-nothing");
    let store = Store::new(&dir, 10);
    let run = run_id(1);
    let mut body = lines(&run, &[1]);
    body.push_str(&lines(&run_id(2), &[2]));
    match store.append("shop", &run, &body) {
        Err(Reject::Invalid(why)) => assert!(why.starts_with("line 2:"), "{why}"),
        other => panic!("{other:?}"),
    }
    assert!(store.projects().is_empty());
    assert!(store.events("shop", &run).is_none());
}

#[test]
fn names_that_are_not_plain_are_refused_and_never_read() {
    let store = Store::new(root("names"), 10);
    let run = run_id(1);
    assert!(matches!(
        store.append("../x", &run, &lines(&run, &[1])),
        Err(Reject::Invalid(_))
    ));
    assert!(matches!(
        store.append("shop", "a/b", &lines("a/b", &[1])),
        Err(Reject::Invalid(_))
    ));
    assert!(store.runs("../x").is_empty());
    assert!(store.events("shop", "../../x").is_none());
    assert!(store.events("..", &run).is_none());
}

#[test]
fn a_project_keeps_only_its_newest_runs_and_other_projects_are_untouched() {
    let store = Store::new(root("prune"), 2);
    for n in 1..=4 {
        let run = run_id(n);
        store.append("shop", &run, &lines(&run, &[1])).unwrap();
    }
    let other = run_id(1);
    store.append("blog", &other, &lines(&other, &[1])).unwrap();
    assert_eq!(store.runs("shop"), [run_id(3), run_id(4)]);
    assert_eq!(store.runs("blog"), [run_id(1)]);
    assert_eq!(store.projects(), ["blog", "shop"]);
    // More events for a run already held prune nothing.
    store
        .append("shop", &run_id(3), &lines(&run_id(3), &[2]))
        .unwrap();
    assert_eq!(store.runs("shop").len(), 2);
}

#[test]
fn keeping_zero_runs_keeps_one() {
    let store = Store::new(root("keep-zero"), 0);
    for n in 1..=3 {
        let run = run_id(n);
        store.append("shop", &run, &lines(&run, &[1])).unwrap();
    }
    assert_eq!(store.runs("shop"), [run_id(3)]);
}

#[test]
fn what_is_in_the_data_directory_but_not_a_run_is_not_listed() {
    let dir = root("strays");
    let store = Store::new(&dir, 10);
    let run = run_id(1);
    store.append("shop", &run, &lines(&run, &[1])).unwrap();
    let runs = dir.join("projects/shop/runs");
    fs::write(runs.join("2026-11-17T00-00-00Z-file"), "not a directory").unwrap();
    fs::create_dir_all(runs.join("not_a_run_id")).unwrap();
    fs::create_dir_all(dir.join("projects/.hidden")).unwrap();
    assert_eq!(store.runs("shop"), std::slice::from_ref(&run));
    assert_eq!(store.projects(), ["shop"]);
    // A run directory without its events file is not a run that can be read.
    let empty = run_id(2);
    fs::create_dir_all(runs.join(&empty)).unwrap();
    assert!(store.events("shop", &empty).is_none());
}

#[test]
fn a_store_whose_directory_is_missing_is_empty() {
    let store = Store::new(root("missing").join("not-there"), 10);
    assert!(store.projects().is_empty());
    assert!(store.runs("shop").is_empty());
    assert!(store.events("shop", &run_id(1)).is_none());
}

#[test]
fn a_disk_that_says_no_is_an_io_rejection() {
    let dir = root("io");
    fs::write(dir.join("projects"), "a file where the directory goes").unwrap();
    let store = Store::new(&dir, 10);
    let run = run_id(1);
    assert!(matches!(
        store.append("shop", &run, &lines(&run, &[1])),
        Err(Reject::Io(_))
    ));
}
