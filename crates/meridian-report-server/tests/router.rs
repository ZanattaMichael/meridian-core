//! The routes in-process, without a socket: every answer the server gives,
//! each refusal and each page, driven through the router itself. The
//! process tests in `server.rs` cover starting, the sink and the network.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use axum::Router;
use base64::Engine as _;
use meridian_orchestrator::{event, Event};
use meridian_report_server::store::Store;
use meridian_report_server::{router, App, LIST_LIMIT, MAX_BODY};
use meridian_sdk::Value;
use tower::ServiceExt as _;

const WRITE: &str = "write-token-0123456789";
const READ: &str = "read-token-0123456789";
const RUN: &str = "2026-11-17T09-14-03Z-7f3a";

fn data(test: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("router")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn app(test: &str, read_token: Option<&str>, keep: usize) -> Router {
    router(Arc::new(App {
        store: Store::new(data(test), keep),
        write_token: WRITE.to_owned(),
        read_token: read_token.map(str::to_owned),
    }))
}

struct Answer {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: String,
}

async fn send(app: &Router, method: &str, path: &str, auth: Option<&str>, body: Vec<u8>) -> Answer {
    let mut request = Request::builder().method(method).uri(path);
    if let Some(auth) = auth {
        request = request.header(header::AUTHORIZATION, auth);
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::from(body)).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    Answer {
        status,
        headers,
        body: String::from_utf8_lossy(&bytes).into_owned(),
    }
}

async fn get(app: &Router, path: &str, auth: Option<&str>) -> Answer {
    send(app, "GET", path, auth, Vec::new()).await
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

fn basic(user: &str, password: &str) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"));
    format!("Basic {encoded}")
}

fn an_event(run: &str, seq: u64, kind: &str, step: &str, detail: &[(&str, &str)]) -> Event {
    let mut detail: BTreeMap<String, Value> = detail
        .iter()
        .map(|(key, value)| ((*key).to_owned(), Value::from(*value)))
        .collect();
    if !step.is_empty() {
        detail.insert("kind".to_owned(), Value::from("ResourceSet"));
    }
    Event {
        run: run.to_owned(),
        seq,
        time: format!("2026-11-17T09:14:{seq:02}.000Z"),
        kind: kind.to_owned(),
        workflow: String::new(),
        step: step.to_owned(),
        instance: step.to_owned(),
        endpoint: String::new(),
        target: if step.is_empty() { "" } else { "ansible" }.to_owned(),
        attempt: u32::from(!step.is_empty()),
        detail,
    }
}

/// A run of one step that succeeds, in `mode`.
fn finished(run: &str, mode: &str) -> String {
    event::to_jsonl(&[
        an_event(run, 1, "run.started", "", &[("mode", mode)]),
        an_event(run, 2, "step.started", "base", &[]),
        an_event(run, 3, "step.succeeded", "base", &[]),
        an_event(run, 4, "run.succeeded", "", &[]),
    ])
}

/// A run that has started and not finished.
fn running(run: &str) -> String {
    event::to_jsonl(&[
        an_event(run, 1, "run.started", "", &[("mode", "apply")]),
        an_event(run, 2, "step.started", "base", &[]),
    ])
}

/// A run whose only step fails.
fn failed(run: &str) -> String {
    event::to_jsonl(&[
        an_event(run, 1, "run.started", "", &[("mode", "apply")]),
        an_event(run, 2, "step.started", "app", &[]),
        an_event(run, 3, "step.failed", "app", &[("reason", "tool-failed")]),
        an_event(run, 4, "run.failed", "", &[]),
    ])
}

async fn post(app: &Router, project: &str, run: &str, body: &str) -> Answer {
    send(
        app,
        "POST",
        &format!("/v1/projects/{project}/runs/{run}/events"),
        Some(&bearer(WRITE)),
        body.as_bytes().to_vec(),
    )
    .await
}

#[tokio::test]
async fn health_answers_ok_without_any_token() {
    let app = app("health", Some(READ), 10);
    let answer = get(&app, "/healthz", None).await;
    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.body, "ok\n");
}

#[tokio::test]
async fn adding_events_takes_only_the_write_token_as_a_bearer_or_basic_password() {
    let app = app("write-auth", Some(READ), 10);
    let path = format!("/v1/projects/shop/runs/{RUN}/events");
    let body = finished(RUN, "apply").into_bytes();
    for refused in [
        None,
        Some(bearer(READ)),
        Some(bearer("write-token-012345678")),
        Some(bearer("write-token-01234567890")),
        Some(basic("anyone", READ)),
        Some("Basic not-base64!".to_owned()),
        Some(format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode("no colon here")
        )),
        Some(format!("Token {WRITE}")),
    ] {
        let answer = send(&app, "POST", &path, refused.as_deref(), body.clone()).await;
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{refused:?}");
        assert!(answer.body.contains("write token"), "{}", answer.body);
    }
    let answer = send(&app, "POST", &path, Some(&basic("ci", WRITE)), body.clone()).await;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    assert_eq!(answer.body, "{\"accepted\":4,\"ignored\":0}\n");
    // Surrounding blanks in a bearer token are not part of it.
    let answer = send(
        &app,
        "POST",
        &path,
        Some(&format!("Bearer  {WRITE} ")),
        body,
    )
    .await;
    assert_eq!(answer.body, "{\"accepted\":0,\"ignored\":4}\n");
}

#[tokio::test]
async fn with_a_read_token_every_reading_route_asks_for_it_and_the_write_token_also_reads() {
    let app = app("read-auth", Some(READ), 10);
    assert_eq!(
        post(&app, "shop", RUN, &finished(RUN, "apply"))
            .await
            .status,
        StatusCode::OK
    );
    let routes = [
        "/".to_owned(),
        "/projects/shop".to_owned(),
        format!("/projects/shop/runs/{RUN}"),
        "/v1/projects/shop/runs".to_owned(),
        format!("/v1/projects/shop/runs/{RUN}/events"),
        format!("/v1/projects/shop/runs/{RUN}/report/json"),
    ];
    for route in &routes {
        let answer = get(&app, route, None).await;
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{route}");
        assert_eq!(
            answer.headers[header::WWW_AUTHENTICATE],
            "Basic realm=\"Meridian reports\", charset=\"UTF-8\"",
            "{route}"
        );
        let wrong = get(&app, route, Some(&bearer("not-the-token-at-all"))).await;
        assert_eq!(wrong.status, StatusCode::UNAUTHORIZED, "{route}");
        for token in [bearer(READ), bearer(WRITE), basic("me", READ)] {
            let answer = get(&app, route, Some(&token)).await;
            assert_eq!(answer.status, StatusCode::OK, "{route} with {token}");
        }
    }
}

#[tokio::test]
async fn without_a_read_token_anyone_reads() {
    let app = app("open-read", None, 10);
    post(&app, "shop", RUN, &finished(RUN, "apply")).await;
    let answer = get(&app, "/v1/projects/shop/runs", None).await;
    assert_eq!(answer.status, StatusCode::OK);
}

#[tokio::test]
async fn what_cannot_be_stored_is_refused_with_the_reason() {
    let app = app("refusals", None, 10);
    let path = format!("/v1/projects/shop/runs/{RUN}/events");
    let not_utf8 = send(
        &app,
        "POST",
        &path,
        Some(&bearer(WRITE)),
        vec![0xff, 0xfe, b'\n'],
    )
    .await;
    assert_eq!(not_utf8.status, StatusCode::BAD_REQUEST);
    assert_eq!(not_utf8.body, "the body is not UTF-8\n");

    for (project, run, body, says) in [
        ("shop", RUN, "\n  \n", "the request holds no events"),
        ("shop", RUN, "{not json}\n", "line 1:"),
        (
            "shop",
            RUN,
            &finished("2026-11-17T09-14-03Z-0000", "apply"),
            "belongs to run",
        ),
        (
            "-shop",
            RUN,
            &finished(RUN, "apply"),
            "is not a project name",
        ),
        ("shop", "run_id", &finished(RUN, "apply"), "is not a run id"),
    ] {
        let answer = post(&app, project, run, body).await;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{project}/{run}");
        assert!(answer.body.contains(says), "{says}: {}", answer.body);
        assert!(answer.body.ends_with('\n'));
    }
    // Nothing that was refused left a project behind.
    assert_eq!(
        get(&app, "/v1/projects/shop/runs", None).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn a_body_over_the_limit_is_refused_before_it_is_read() {
    let app = app("too-large", None, 10);
    let answer = send(
        &app,
        "POST",
        &format!("/v1/projects/shop/runs/{RUN}/events"),
        Some(&bearer(WRITE)),
        vec![b' '; MAX_BODY + 1],
    )
    .await;
    assert_eq!(answer.status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn a_store_that_cannot_write_answers_500_and_does_not_name_the_path() {
    let dir = data("io-error");
    // The projects directory is a file, so creating a run under it fails.
    fs::write(dir.join("projects"), "in the way").unwrap();
    let app = router(Arc::new(App {
        store: Store::new(&dir, 10),
        write_token: WRITE.to_owned(),
        read_token: None,
    }));
    let answer = post(&app, "shop", RUN, &finished(RUN, "apply")).await;
    assert_eq!(answer.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(answer.body, "the events could not be stored\n");
    assert!(!answer.body.contains(dir.to_str().unwrap()));
}

#[tokio::test]
async fn every_report_format_has_its_own_content_type_and_an_unknown_one_is_not_found() {
    let app = app("formats", None, 10);
    post(&app, "shop", RUN, &finished(RUN, "apply")).await;
    for (format, content_type) in [
        ("json", "application/json"),
        ("junit", "application/xml"),
        ("markdown", "text/markdown; charset=utf-8"),
        ("html", "text/html; charset=utf-8"),
        ("sarif", "application/sarif+json"),
    ] {
        let answer = get(
            &app,
            &format!("/v1/projects/shop/runs/{RUN}/report/{format}"),
            None,
        )
        .await;
        assert_eq!(answer.status, StatusCode::OK, "{format}");
        assert_eq!(
            answer.headers[header::CONTENT_TYPE],
            content_type,
            "{format}"
        );
        assert_eq!(answer.headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(answer.headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert!(answer.headers[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .starts_with("default-src 'none'"));
        assert_eq!(answer.headers["referrer-policy"], "no-referrer");
        assert!(!answer.body.is_empty(), "{format}");
    }
    let unknown = get(
        &app,
        &format!("/v1/projects/shop/runs/{RUN}/report/pdf"),
        None,
    )
    .await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    assert_eq!(unknown.body, "not found\n");
}

#[tokio::test]
async fn what_does_not_exist_is_not_found_on_every_route() {
    let app = app("missing", None, 10);
    post(&app, "shop", RUN, &finished(RUN, "apply")).await;
    let other = "2026-11-18T00-00-00Z-0000";
    for route in [
        "/projects/nowhere".to_owned(),
        format!("/projects/shop/runs/{other}"),
        format!("/projects/nowhere/runs/{RUN}"),
        "/v1/projects/nowhere/runs".to_owned(),
        format!("/v1/projects/shop/runs/{other}/events"),
        format!("/v1/projects/shop/runs/{other}/report/json"),
        "/v1/projects/..%2F..%2Fetc/runs".to_owned(),
    ] {
        let answer = get(&app, &route, None).await;
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{route}");
    }
}

#[tokio::test]
async fn the_events_read_back_are_the_events_sent_in_sequence_order() {
    let app = app("events", None, 10);
    let events = [
        an_event(RUN, 1, "run.started", "", &[("mode", "plan")]),
        an_event(RUN, 2, "step.started", "base", &[]),
        an_event(RUN, 3, "step.succeeded", "base", &[]),
    ];
    // The later half first, as a retrying sender can.
    post(&app, "shop", RUN, &event::to_jsonl(&events[1..])).await;
    post(&app, "shop", RUN, &event::to_jsonl(&events[..1])).await;
    let answer = get(&app, &format!("/v1/projects/shop/runs/{RUN}/events"), None).await;
    assert_eq!(answer.headers[header::CONTENT_TYPE], "application/x-ndjson");
    assert_eq!(answer.body, event::to_jsonl(&events));
}

#[tokio::test]
async fn the_list_of_runs_is_newest_first_and_says_how_each_went() {
    let app = app("list", None, 10);
    let first = "2026-11-17T09-14-03Z-0001";
    let second = "2026-11-17T10-00-00Z-0002";
    post(&app, "shop", first, &failed(first)).await;
    post(&app, "shop", second, &finished(second, "plan")).await;
    let answer = get(&app, "/v1/projects/shop/runs", None).await;
    assert_eq!(answer.status, StatusCode::OK);
    let list = meridian_sdk::decode_value(answer.body.as_bytes()).unwrap();
    let runs = list.as_map().unwrap()["runs"].as_list().unwrap().to_vec();
    assert_eq!(runs.len(), 2);
    let field = |n: usize, key: &str| runs[n].as_map().unwrap()[key].clone();
    assert_eq!(field(0, "run").as_str(), Some(second));
    assert_eq!(field(0, "mode").as_str(), Some("plan"));
    assert_eq!(field(0, "status").as_str(), Some("succeeded"));
    assert_eq!(field(1, "run").as_str(), Some(first));
    assert_eq!(field(1, "status").as_str(), Some("failed"));
    assert_eq!(field(1, "failed"), Value::Int(1));
    assert_eq!(field(1, "steps"), Value::Int(1));
}

#[tokio::test]
async fn the_home_page_lists_each_project_with_its_latest_run() {
    let app = app("home", None, 10);
    let empty = get(&app, "/", None).await;
    assert!(
        empty.body.contains("No run has been sent here yet"),
        "{}",
        empty.body
    );
    assert!(empty.body.starts_with("<!doctype html>"));

    post(&app, "shop", RUN, &failed(RUN)).await;
    post(&app, "blog", RUN, &finished(RUN, "apply")).await;
    let page = get(&app, "/", None).await;
    assert_eq!(
        page.headers[header::CONTENT_TYPE],
        "text/html; charset=utf-8"
    );
    let blog = page
        .body
        .find("href=\"/projects/blog\"")
        .expect("blog is listed");
    let shop = page
        .body
        .find("href=\"/projects/shop\"")
        .expect("shop is listed");
    assert!(blog < shop, "projects are listed by name");
    assert!(page.body.contains("class=\"bad\""), "{}", page.body);
    assert!(page.body.contains("class=\"ok\""), "{}", page.body);
}

#[tokio::test]
async fn a_project_page_counts_runs_by_mode_and_links_each_run() {
    let app = app("project", None, 10);
    let runs = [
        ("2026-11-17T09-00-00Z-0001", "plan", false),
        ("2026-11-17T09-10-00Z-0002", "apply", true),
        ("2026-11-17T09-20-00Z-0003", "apply", false),
    ];
    for (run, mode, fails) in runs {
        let body = if fails {
            failed(run)
        } else {
            finished(run, mode)
        };
        post(&app, "shop", run, &body).await;
    }
    let page = get(&app, "/projects/shop", None).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(
        page.body
            .contains("<b>2</b><span>apply runs, 1 failed</span>"),
        "{}",
        page.body
    );
    assert!(
        page.body
            .contains("<b>1</b><span>plan runs, 0 failed</span>"),
        "{}",
        page.body
    );
    for (run, _, _) in runs {
        assert!(
            page.body
                .contains(&format!("href=\"/projects/shop/runs/{run}\"")),
            "{run}"
        );
    }
    let newest = page.body.find(runs[2].0).unwrap();
    let oldest = page.body.find(runs[0].0).unwrap();
    assert!(newest < oldest, "newest first");
    assert!(
        page.body.contains(" s</td>"),
        "a duration is shown: {}",
        page.body
    );
    assert!(!page.body.contains("<footer>"), "every run is shown");
}

#[tokio::test]
async fn a_run_page_is_the_html_report_with_links_and_refreshes_only_while_running() {
    let app = app("run-page", None, 10);
    let done = "2026-11-17T09-00-00Z-0001";
    let going = "2026-11-17T09-10-00Z-0002";
    post(&app, "shop", done, &finished(done, "apply")).await;
    post(&app, "shop", going, &running(going)).await;

    let page = get(&app, &format!("/projects/shop/runs/{done}"), None).await;
    assert_eq!(page.status, StatusCode::OK);
    for link in ["report/json", "report/junit", "report/markdown", "events"] {
        assert!(
            page.body
                .contains(&format!("href=\"/v1/projects/shop/runs/{done}/{link}\"")),
            "{link}: {}",
            page.body
        );
    }
    assert!(page.body.contains("href=\"/projects/shop\""));
    assert!(!page.body.contains("http-equiv=\"refresh\""));

    let live = get(&app, &format!("/projects/shop/runs/{going}"), None).await;
    assert!(
        live.body
            .contains("<meta http-equiv=\"refresh\" content=\"3\">"),
        "{}",
        live.body
    );
}

#[tokio::test]
async fn a_project_page_shows_only_the_newest_runs_and_says_so() {
    // Keep more runs than a page lists.
    let app = app("limit", None, LIST_LIMIT + 5);
    for n in 0..(LIST_LIMIT + 2) {
        let run = format!("2026-11-17T09-00-00Z-{n:04}");
        post(&app, "shop", &run, &finished(&run, "plan")).await;
    }
    let page = get(&app, "/projects/shop", None).await;
    assert!(
        page.body.contains(&format!(
            "<footer>Showing the newest {LIST_LIMIT} of {} runs.</footer>",
            LIST_LIMIT + 2
        )),
        "{}",
        &page.body[page.body.len().saturating_sub(400)..]
    );
    let list = get(&app, "/v1/projects/shop/runs", None).await;
    let list = meridian_sdk::decode_value(list.body.as_bytes()).unwrap();
    assert_eq!(
        list.as_map().unwrap()["runs"].as_list().unwrap().len(),
        LIST_LIMIT
    );
}
