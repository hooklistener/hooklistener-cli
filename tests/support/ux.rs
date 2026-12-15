//! Exercise the real CLI with a private home and local HTTP stubs.
use super::{ACCESS_TOKEN, ORGANIZATION_ID, TestHome, assert_json_error, assert_success};
use mockito::{Matcher, Server};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::process::Stdio;

#[test]
fn json_usage_errors_and_interactive_help_are_distinct() {
    let home = TestHome::new();
    let url = "http://127.0.0.1:1";
    let guide = assert_success(&home.command(url, &[]));
    assert!(guide.contains("Usage:") && guide.contains("hooklistener anon tunnel 3000"));
    assert!(guide.contains("hooklistener --help") && !guide.contains("Commands:"));
    let reference = assert_success(&home.command(url, &["--help"]));
    assert!(reference.contains("Usage:") && reference.contains("Commands:"));
    for args in [
        &["--json"][..],
        &["--json", "tunnel", "0"],
        &[
            "--json",
            "tunnel",
            "--target",
            "http://localhost:3000",
            "prepare",
            "--port",
            "4000",
        ],
        &["--json", "tunnel", "--slug", "one", "start", "--ephemeral"],
        &["tunnel", "--json", "--port", "0"],
        &["--json", "tunnel", "--check", "list"],
        &["--json", "tunnel", "--slug", "demo", "status", "abc"],
        &["org", "list", "--ids", "--json"],
        &["--json", "endpoint", "list", "--ids"],
        &["--json", "org", "list", "--ids"],
        &["endpoint", "list", "--ids", "--json"],
    ] {
        assert_json_error(&home.command(url, args), 2, "usage_error");
    }
    for args in [
        &["--json", "login"][..],
        &["--json", "completions", "bash"],
        &["--json", "inbox", "wait", "test", "--code"],
        &["--json", "inbox", "wait", "test", "--link"],
        &["--json", "tunnel", "3000", "--capture-replay"],
        &["anon", "tunnel", "3000", "--capture-replay", "--json"],
    ] {
        assert_json_error(&home.command(url, args), 1, "unsupported_output_mode");
    }
    let typo = assert_json_error(
        &home.command(url, &["--json", "tunnel", "stauts"]),
        2,
        "usage_error",
    );
    assert!(
        typo["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Did you mean 'status'")
    );
    assert!(assert_success(&home.command(url, &["--json", "--help"])).contains("Usage:"));
}

#[test]
fn missing_and_expired_credentials_have_distinct_recovery() {
    let home = TestHome::new();
    let path = home.config_root.join("hooklistener/config.json");
    std::fs::write(&path, "{}").unwrap();
    for family in ["org", "endpoint"] {
        let fresh = assert_json_error(
            &home.command("http://127.0.0.1:1", &["--json", family, "list"]),
            1,
            "authentication_required",
        );
        let hint = fresh["error"]["hint"].as_str().unwrap();
        assert!(
            hint.contains("org list")
                && hint.contains("HOOKLISTENER_ORG")
                && hint.contains("HOOKLISTENER_TOKEN")
        );
        assert!(!fresh.to_string().contains("expired"));
    }
    std::fs::write(
        &path,
        r#"{"access_token":"old","token_expires_at":"2020-01-01T00:00:00Z"}"#,
    )
    .unwrap();
    for family in ["org", "endpoint"] {
        let expired = assert_json_error(
            &home.command("http://127.0.0.1:1", &["--json", family, "list"]),
            1,
            "authentication_required",
        );
        assert!(
            expired["error"]["message"]
                .as_str()
                .unwrap()
                .contains("expired")
        );
    }
}

#[test]
fn org_feedback_matches_effective_scope_and_id_projection_is_raw() {
    let home = TestHome::new();
    let mut server = Server::new();
    let orgs = server
        .mock("GET", "/api/v1/organizations")
        .with_body(
            json!([{"id":ORGANIZATION_ID,"name":"Saved"},{"id":"other","name":""}]).to_string(),
        )
        .expect(3)
        .create();
    let endpoints = server.mock("GET","/api/v1/endpoints")
        .match_header("x-organization-id","other")
        .with_body(json!({"data":[{"id":"ep-1","slug":"abc","status":"active","webhook_url":"https://example.test","name":"orders"}]}).to_string()).create();
    let run = |args: &[&str]| {
        let output = home
            .prepare(&server.url(), args)
            .env("HOOKLISTENER_ORG", "other")
            .output()
            .unwrap();
        assert_success(&output)
    };
    for args in [["org", "list", "--json"], ["config", "show", "--json"]] {
        let v: Value = serde_json::from_str(&run(&args)).unwrap();
        assert_eq!(v["organization_source"], "HOOKLISTENER_ORG");
        assert_eq!(v["saved_organization_id"], ORGANIZATION_ID);
        assert_eq!(
            v[if args[0] == "org" {
                "selected_organization_id"
            } else {
                "organization_id"
            }],
            "other"
        );
    }
    let human = run(&["org", "list"]);
    assert!(
        human
            .lines()
            .any(|line| line.contains('*') && line.contains("other") && line.contains('-')),
        "{human}"
    );
    assert!(human.contains("SAVED DEFAULT"));
    assert_eq!(
        run(&["org", "list", "--ids"]),
        format!("{ORGANIZATION_ID}\nother\n")
    );
    assert_eq!(run(&["endpoint", "list", "--ids"]), "ep-1\n");
    orgs.assert();
    endpoints.assert();
}

#[test]
fn scoped_tunnel_actions_honor_parent_and_leaf_organization() {
    let home = TestHome::new();
    let mut server = Server::new();
    // Reject the contract locally before any lifecycle mutation can run.
    let contract = server.mock("GET","/api/v1/tunnel/contract")
        .match_header("x-organization-id","northwind")
        .with_status(200)
        .with_body(r#"{"data":{"id":"lifecycle","version":"2.0.0","schema":{"major":2,"minor":0},"receipts":{},"events":{},"resources":{},"lifecycle":{},"exit_codes":{}}}"#)
        .expect(9).create();
    for action in [
        &["--org", "northwind", "list"][..],
        &["list", "--org", "northwind"],
        &["--org", "earlier", "status", "sample", "--org", "northwind"],
        &["--org", "northwind", "stop", "sample"],
        &["--org", "northwind", "detach", "sample"],
        &["--org", "northwind", "capture", "sample"],
        &["--org", "northwind", "attempt", "sample"],
        &["--org", "northwind", "events"],
        &["--org", "northwind", "prepare", "3000"],
    ] {
        let mut args = vec!["--json", "tunnel"];
        args.extend_from_slice(action);
        let output = home
            .prepare(&server.url(), &args)
            .env("HOOKLISTENER_ORG", "other")
            .output()
            .unwrap();
        assert_json_error(&output, 3, "incompatible_schema");
    }
    contract.assert();
}

fn device(server: &mut mockito::ServerGuard, expires_in: u64, interval: u64) -> mockito::Mock {
    server.mock("POST","/api/v1/device").with_status(200)
        .with_body(json!({"device_code":"test-device","user_code":"ABCD1234","expires_in":expires_in,"interval":interval}).to_string())
        .create()
}

#[test]
fn redirected_forced_login_keeps_previous_session_after_denial_and_expiry() {
    let home = TestHome::new();
    let path = home.config_root.join("hooklistener/config.json");
    let original = std::fs::read(&path).unwrap();
    for expires in [0, 60] {
        let mut server = Server::new();
        let start = device(&mut server, expires, 0);
        let denied = server
            .mock("GET", "/api/v1/device")
            .match_query(Matcher::Any)
            .with_status(400)
            .with_body(r#"{"error":"access_denied"}"#)
            .expect(usize::from(expires != 0))
            .create();
        let output = home.command(&server.url(), &["login", "--force", "--copy"]);
        assert!(!output.status.success());
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(
            stdout.matches("Waiting for approval").count(),
            1,
            "{stdout}"
        );
        assert!(!stdout.contains(['\r', '\x1b']) && !stdout.contains("copied"));
        assert_eq!(std::fs::read(&path).unwrap(), original);
        start.assert();
        denied.assert();
    }
}

#[test]
fn interrupting_login_leaves_the_previous_session_intact() {
    let home = TestHome::new();
    let path = home.config_root.join("hooklistener/config.json");
    let original = std::fs::read(&path).unwrap();
    let mut server = Server::new();
    let start = device(&mut server, 60, 30);
    let mut child = home
        .prepare(&server.url(), &["login", "--force"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let waiting = lines
        .map_while(Result::ok)
        .any(|line| line.contains("Waiting for approval"));
    let _ = child.kill();
    child.wait().unwrap();
    assert!(waiting);
    assert_eq!(std::fs::read(&path).unwrap(), original);
    start.assert();
}

#[test]
fn successful_forced_login_replaces_the_session_once() {
    let home = TestHome::new();
    let mut server = Server::new();
    let start = device(&mut server, 60, 0);
    let approved = server
        .mock("GET", "/api/v1/device")
        .match_query(Matcher::Any)
        .with_body(r#"{"access_token":"new-local-session","expires_in":3600}"#)
        .create();
    let output = assert_success(&home.command(&server.url(), &["login", "--force"]));
    assert!(!output.contains("new-local-session"));
    let saved: Value = serde_json::from_slice(
        &std::fs::read(home.config_root.join("hooklistener/config.json")).unwrap(),
    )
    .unwrap();
    assert_ne!(saved["access_token"], ACCESS_TOKEN);
    assert_eq!(saved["access_token"], "new-local-session");
    assert_eq!(saved["selected_organization_id"], ORGANIZATION_ID);
    start.assert();
    approved.assert();
}

#[cfg(unix)]
#[test]
fn closed_stdout_preserves_the_original_exit_status() {
    let home = TestHome::new();
    for (args, expected) in [
        (&["--json", "config", "show"][..], 0),
        (&["config", "show"], 0),
        (&["--json", "login"], 1),
        (&["--json"], 2),
        (&["completions", "bash"], 0),
    ] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let output = home
            .prepare("http://127.0.0.1:1", args)
            .stdout(writer)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(expected), "{args:?} {output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
    }
}
