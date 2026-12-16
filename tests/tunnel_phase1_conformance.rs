use mockito::{Matcher, Server};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

#[path = "support/cases.rs"]
mod cases;

#[path = "support/ux.rs"]
mod ux;

const ACCESS_TOKEN: &str = "phase1-conformance-access-token";
const ORGANIZATION_ID: &str = "phase1-conformance-organization";

struct TestHome {
    _temp: TempDir,
    root: PathBuf,
    config_root: PathBuf,
}

impl TestHome {
    fn new() -> Self {
        let temp = TempDir::new().expect("create isolated CLI home");
        let root = temp.path().to_path_buf();

        #[cfg(target_os = "windows")]
        let config_root = root.join("AppData").join("Roaming");
        #[cfg(target_os = "macos")]
        let config_root = root.join("Library").join("Application Support");
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        let config_root = root.join("config");

        fs::create_dir_all(config_root.join("hooklistener")).expect("create config directory");
        fs::write(
            config_root.join("hooklistener").join("config.json"),
            serde_json::to_vec_pretty(&json!({
                "access_token": ACCESS_TOKEN,
                "token_expires_at": "2099-01-01T00:00:00Z",
                "refresh_token": null,
                "refresh_token_expires_at": null,
                "selected_organization_id": ORGANIZATION_ID,
                "last_update_check": "2099-01-01T00:00:00Z",
                "latest_known_version": null
            }))
            .expect("serialize config"),
        )
        .expect("write config");

        Self {
            _temp: temp,
            root,
            config_root,
        }
    }

    fn command(&self, api_url: &str, args: &[&str]) -> Output {
        self.prepare(api_url, args)
            .output()
            .expect("run Hooklistener CLI")
    }

    fn prepare(&self, api_url: &str, args: &[&str]) -> Command {
        let binary = std::env::var_os("HOOKLISTENER_CONFORMANCE_BINARY")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hooklistener")));
        let mut command = Command::new(binary);
        command
            .args(["--color", "never", "--log-dir"])
            .arg(self.root.join("logs"))
            .args(args)
            .env_remove("HOOKLISTENER_TOKEN")
            .env_remove("HOOKLISTENER_ORG")
            .env("HOOKLISTENER_API_URL", api_url)
            .env("HOME", &self.root)
            .env("USERPROFILE", &self.root)
            .env("APPDATA", &self.config_root)
            .env("LOCALAPPDATA", &self.config_root)
            .env("XDG_CONFIG_HOME", &self.config_root)
            .env("NO_COLOR", "1");

        command
    }
}

fn assert_success(output: &Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        output.status.success(),
        "CLI failed with {}\nstdout:\n{}\nstderr:\n{}",
        output.status,
        stdout,
        stderr
    );
    assert!(!stdout.contains(ACCESS_TOKEN));
    assert!(!stderr.contains(ACCESS_TOKEN));
    stdout
}

fn assert_json_error(output: &Output, exit: i32, code: &str) -> Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(exit),
        "stdout={stdout}\nstderr={stderr}"
    );
    assert!(!stdout.contains(ACCESS_TOKEN));
    assert!(!stderr.contains(ACCESS_TOKEN));
    assert!(stderr.is_empty());
    let value: Value = serde_json::from_str(stdout.trim()).expect("JSON error");
    assert_eq!(value["$schema"], "hooklistener.cli.error/1");
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["type"], "error");
    assert_eq!(value["ok"], false);
    assert_eq!(value["error"]["code"], code);
    value
}

fn assert_json_receipt(stdout: &str, operation: &str) -> Value {
    let receipt: Value = serde_json::from_str(stdout.trim()).expect("one valid NDJSON receipt");
    assert_eq!(receipt["$schema"], "hooklistener.tunnel.receipt/1");
    assert_eq!(receipt["schema_version"], 1);
    assert_eq!(receipt["type"], "receipt");
    assert_eq!(receipt["operation"], operation);
    assert_eq!(receipt["organization_id"], ORGANIZATION_ID);
    receipt
}

fn write_platform_receipt(path: &Path) {
    let platform = std::env::var("HOOKLISTENER_CONFORMANCE_PLATFORM")
        .unwrap_or_else(|_| std::env::consts::OS.to_string());
    let service_git_sha = std::env::var("HOOKLISTENER_SERVICE_GIT_SHA").ok();
    let cli_git_sha = std::env::var("HOOKLISTENER_CLI_GIT_SHA").ok();
    let run_attempt = std::env::var("GITHUB_RUN_ATTEMPT").unwrap_or_else(|_| "1".to_string());
    let evidence_id = std::env::var("GITHUB_RUN_ID")
        .map(|run| format!("{run}-{run_attempt}-{platform}"))
        .unwrap_or_else(|_| format!("local-{platform}"));
    let receipt = json!({
        "$schema": "hooklistener.tunnel.cli-platform-evidence/1",
        "platform": platform,
        "status": "passed",
        "authenticated": true,
        "flows": {"human": "passed", "json": "passed"},
        "commands": ["tunnel prepare", "tunnel list"],
        "contract_schema_major": 1,
        "evidence_id": evidence_id,
        "provenance": {
            "service_git_sha": service_git_sha,
            "cli_git_sha": cli_git_sha
        }
    });

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create receipt directory");
    }
    fs::write(
        path,
        serde_json::to_vec_pretty(&receipt).expect("serialize receipt"),
    )
    .expect("write platform receipt");
}

#[tokio::test(flavor = "multi_thread")]
async fn authenticated_human_and_json_lifecycle_flows_emit_platform_evidence() {
    let mut server = Server::new_async().await;
    let contract = server
        .mock("GET", "/api/v1/tunnel/contract")
        .match_header("authorization", format!("Bearer {ACCESS_TOKEN}").as_str())
        .match_header("x-organization-id", ORGANIZATION_ID)
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            r#"{"data":{"id":"hooklistener.tunnel.lifecycle","version":"1.0.0","schema":{"major":1,"minor":0},"receipts":{},"events":{},"resources":{},"lifecycle":{},"exit_codes":{}}}"#,
        )
        .expect(4)
        .create_async()
        .await;
    let sessions = server
        .mock("GET", "/api/v1/tunnel/sessions")
        .match_query(Matcher::Any)
        .match_header("authorization", format!("Bearer {ACCESS_TOKEN}").as_str())
        .match_header("x-organization-id", ORGANIZATION_ID)
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"data":[],"meta":{"count":0}}"#)
        .expect(2)
        .create_async()
        .await;
    let home = TestHome::new();

    let human_prepare = assert_success(&home.command(
        &server.url(),
        &["tunnel", "prepare", "--port", "3000", "--host", "127.0.0.1"],
    ));
    assert!(human_prepare.contains("TUNNEL PREPARED"));
    assert!(human_prepare.contains("1.0.0"));
    assert!(human_prepare.contains("Assigned when available"));
    assert!(human_prepare.contains("rejected while offline"));

    let json_prepare = assert_success(&home.command(
        &server.url(),
        &[
            "--json",
            "tunnel",
            "prepare",
            "--port",
            "3000",
            "--host",
            "127.0.0.1",
        ],
    ));
    let prepared = assert_json_receipt(&json_prepare, "prepare");
    assert_eq!(prepared["status"], "prepared");
    let activation = &prepared["data"]["activation"];
    assert_eq!(activation["url_preference"], "automatic");
    assert_eq!(activation["replay_buffered"], false);

    let human_list =
        assert_success(&home.command(&server.url(), &["tunnel", "list", "--limit", "50"]));
    assert!(human_list.contains("NO TUNNEL SESSIONS"));

    let json_list = assert_success(&home.command(
        &server.url(),
        &["--json", "tunnel", "list", "--limit", "50"],
    ));
    let list_receipt = assert_json_receipt(&json_list, "list");
    assert_eq!(list_receipt["status"], "succeeded");
    assert_eq!(list_receipt["data"]["data"], json!([]));

    contract.assert_async().await;
    sessions.assert_async().await;

    if let Some(path) = std::env::var_os("HOOKLISTENER_CONFORMANCE_OUTPUT") {
        write_platform_receipt(Path::new(&path));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_receipts_keep_the_http_result_and_replay_origin() {
    let mut server = Server::new_async().await;
    let contract = server.mock("GET", "/api/v1/tunnel/contract")
        .with_header("content-type","application/json")
        .with_body(r#"{"data":{"id":"hooklistener.tunnel.lifecycle","version":"1.0.0","schema":{"major":1,"minor":0},"receipts":{},"events":{},"resources":{},"lifecycle":{},"exit_codes":{}}}"#)
        .expect(6).create_async().await;
    let home = TestHome::new();
    for case in ["replay", "legacy", "interrupted"] {
        let mut data = json!({
            "id": "delivery-1", "organization_id": ORGANIZATION_ID, "capture_id":"event-1",
            "session_id":"session-1", "attempt_number":2, "fence":1, "status":"completed",
            "deadline_at":"2026-01-01T10:00:30Z", "created_at":"2026-01-01T10:00:00Z",
            "updated_at":"2026-01-01T10:00:01Z"
        });
        if case == "replay" {
            data["delivery_kind"] = json!("replay");
            data["response_status"] = json!(500);
            data["replay_of_delivery_id"] = json!("delivery-0");
        } else if case == "interrupted" {
            data["status"] = json!("outcome_unknown");
            data["error_code"] = json!("owner_lost_after_forward\nforged");
        } else {
            data["session_id"] = Value::Null;
        }
        let delivery = server
            .mock("GET", "/api/v1/tunnel/deliveries/delivery-1")
            .match_header("x-organization-id", ORGANIZATION_ID)
            .with_header("content-type", "application/json")
            .with_body(json!({"data":data}).to_string())
            .expect(2)
            .create_async()
            .await;
        let output = assert_success(&home.command(
            &server.url(),
            &["--json", "tunnel", "attempt", "delivery-1"],
        ));
        let result = assert_json_receipt(&output, "attempt");
        assert_eq!(result["data"]["status"], data["status"]);
        assert_eq!(result["data"]["session_id"], data["session_id"]);
        for key in ["delivery_kind", "response_status", "replay_of_delivery_id"] {
            assert_eq!(result["data"][key], data[key]);
        }
        let human =
            assert_success(&home.command(&server.url(), &["tunnel", "attempt", "delivery-1"]));
        match case {
            "replay" => {
                assert!(
                    human.contains("HTTP 500") && human.contains("delivery-0"),
                    "{human}"
                );
            }
            "interrupted" => {
                assert!(human.contains("DELIVERY OUTCOME UNKNOWN"), "{human}");
                assert!(human.contains("Check its logs before retrying"), "{human}");
                assert!(!human.contains("\nforged"));
            }
            _ => assert!(human.contains("WITHOUT A RECORDED HTTP STATUS"), "{human}"),
        }
        delivery.assert_async().await;
    }
    contract.assert_async().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn subprocess_error_exit_contracts_are_stable_and_redacted() {
    let mut server = Server::new_async().await;
    let api = server
        .mock("GET", "/api/v1/endpoints")
        .match_header("authorization", format!("Bearer {ACCESS_TOKEN}").as_str())
        .match_header("x-organization-id", ORGANIZATION_ID)
        .with_status(503)
        .with_body("temporary failure")
        .expect(1)
        .create_async()
        .await;
    let home = TestHome::new();
    let error = assert_json_error(
        &home.command(&server.url(), &["--json", "endpoint", "list"]),
        1,
        "command_failed",
    );
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("HTTP 503")
    );
    api.assert_async().await;

    let incompatible = server.mock("GET", "/api/v1/tunnel/contract")
        .with_status(200).with_header("content-type", "application/json")
        .with_body(r#"{"data":{"id":"lifecycle","version":"2.0.0","schema":{"major":2,"minor":0},"receipts":{},"events":{},"resources":{},"lifecycle":{},"exit_codes":{}}}"#)
        .expect(1).create_async().await;
    let error = assert_json_error(
        &home.command(&server.url(), &["--json", "tunnel", "list"]),
        3,
        "incompatible_schema",
    );
    assert_eq!(error["error"]["details"]["actual_major"], 2);
    incompatible.assert_async().await;

    assert_json_error(
        &home.command("http://unused.invalid", &["--json", "login"]),
        1,
        "unsupported_output_mode",
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn expired_events_cursor_exits_four_with_resync_details() {
    let mut server = Server::new_async().await;
    let contract = server.mock("GET", "/api/v1/tunnel/contract")
        .with_status(200).with_header("content-type", "application/json")
        .with_body(r#"{"data":{"id":"lifecycle","version":"1.0.0","schema":{"major":1,"minor":0},"receipts":{},"events":{},"resources":{},"lifecycle":{},"exit_codes":{}}}"#)
        .expect(1).create_async().await;
    let events = server.mock("GET", "/api/v1/tunnel/events")
        .match_query(Matcher::AllOf(vec![Matcher::UrlEncoded("cursor".into(), "expired".into()), Matcher::UrlEncoded("limit".into(), "50".into())]))
        .with_status(410).with_header("content-type", "application/json")
        .with_body(r#"{"error":{"code":"cursor_expired","message":"expired","earliest_cursor":"earliest","resync":{"sessions":"/api/v1/tunnel/sessions"}}}"#)
        .expect(1).create_async().await;
    let error = assert_json_error(
        &TestHome::new().command(
            &server.url(),
            &["--json", "tunnel", "events", "--cursor", "expired"],
        ),
        4,
        "cursor_expired",
    );
    assert_eq!(error["error"]["details"]["earliest_cursor"], "earliest");
    contract.assert_async().await;
    events.assert_async().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn destructive_endpoint_dispatches_no_request_until_yes_then_exactly_one() {
    let mut server = Server::new_async().await;
    let delete = server
        .mock("DELETE", "/api/v1/endpoints/ep_123")
        .match_header("authorization", format!("Bearer {ACCESS_TOKEN}").as_str())
        .match_header("x-organization-id", ORGANIZATION_ID)
        .with_status(204)
        .expect(1)
        .create_async()
        .await;
    let home = TestHome::new();
    assert_json_error(
        &home.command(&server.url(), &["--json", "endpoint", "delete", "ep_123"]),
        1,
        "confirmation_required",
    );
    let stdout = assert_success(&home.command(
        &server.url(),
        &["--json", "--yes", "endpoint", "delete", "ep_123"],
    ));
    let result: Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(result["status"], "deleted");
    assert_eq!(result["organization_id"], ORGANIZATION_ID);
    delete.assert_async().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn endpoint_create_dispatches_scoped_body_with_human_and_json_output() {
    let mut server = Server::new_async().await;
    let create = server.mock("POST", "/api/v1/endpoints")
        .match_header("authorization", format!("Bearer {ACCESS_TOKEN}").as_str())
        .match_header("x-organization-id", ORGANIZATION_ID)
        .match_body(Matcher::Json(json!({"debug_endpoint":{"name":"Orders","slug":"orders"}})))
        .with_status(200).with_header("content-type", "application/json")
        .with_body(r#"{"data":{"id":"ep_123","name":"Orders","slug":"orders","status":"active","webhook_url":"https://example.test/orders"}}"#)
        .expect(2).create_async().await;
    let home = TestHome::new();
    let human = assert_success(&home.command(
        &server.url(),
        &["endpoint", "create", "Orders", "--slug", "orders"],
    ));
    assert!(human.contains("ENDPOINT CREATED") && human.contains("ep_123"));
    let stdout = assert_success(&home.command(
        &server.url(),
        &["--json", "endpoint", "create", "Orders", "--slug", "orders"],
    ));
    let result: Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(result["organization_id"], ORGANIZATION_ID);
    assert_eq!(result["endpoint"]["id"], "ep_123");
    create.assert_async().await;
}

#[test]
fn every_top_level_command_exposes_help_without_loading_runtime_state() {
    let home = TestHome::new();
    for command in [
        "login",
        "logout",
        "listen",
        "tunnel",
        "endpoint",
        "cases",
        "static-tunnel",
        "anon",
        "share",
        "monitor",
        "org",
        "config",
        "diagnostics",
        "clean-logs",
        "completions",
        "update",
    ] {
        let output = home.command("http://unused.invalid", &[command, "--help"]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "{command} --help failed\nstdout={stdout}\nstderr={stderr}"
        );
        assert!(stdout.contains("Usage:"), "missing usage for {command}");
        assert!(!stdout.contains(ACCESS_TOKEN));
        assert!(!stderr.contains(ACCESS_TOKEN));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn static_creation_is_explicit_about_offline_delivery() {
    let home = TestHome::new();
    let mut server = Server::new_async().await;
    for policy in ["reject", "buffer"] {
        let path = format!("/api/v1/organizations/{ORGANIZATION_ID}/static-tunnels");
        let reserve = server.mock("POST", path.as_str())
            .match_header("authorization", format!("Bearer {ACCESS_TOKEN}").as_str())
            .match_body(Matcher::Json(json!({"slug":"invoice-demo", "offline_behavior":policy})))
            .with_status(201)
            .with_header("content-type", "application/json")
            .with_body(json!({"static_tunnel":{"id":"a", "slug":"invoice-demo", "offline_behavior":policy, "buffered_count":0}}).to_string())
            .create_async().await;
        let mut args = vec!["static-tunnel", "create", "invoice-demo"];
        if policy == "buffer" {
            args.extend(["--offline-behavior", policy]);
        }
        let output = assert_success(&home.command(&server.url(), &args));
        assert!(
            output.contains(if policy == "buffer" {
                "HTTP 202"
            } else {
                "Reject requests"
            }),
            "{output}"
        );
        assert!(output.contains("QUEUED"));
        reserve.assert_async().await;
    }
    let path = format!("/api/v1/organizations/{ORGANIZATION_ID}/static-tunnels");
    let list = server.mock("GET", path.as_str())
        .with_header("content-type", "application/json")
        .with_body(json!({"static_tunnels":[{"id":"a","slug":"invoice-demo","offline_behavior":"reject","buffered_count":3}],"limit":-1,"used":1}).to_string())
        .create_async().await;
    let output = assert_success(&home.command(&server.url(), &["static-tunnel", "list"]));
    assert!(
        output.contains("Queued")
            && output.contains("--no-replay-buffered")
            && output.contains("1/unlimited"),
        "{output}"
    );
    list.assert_async().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn assigned_url_is_discoverable_without_a_paid_slot() {
    let home = TestHome::new();
    let mut server = Server::new_async().await;
    let path = format!("/api/v1/organizations/{ORGANIZATION_ID}/static-tunnels");
    let list = server.mock("GET", path.as_str())
        .with_header("content-type", "application/json")
        .with_body(json!({"static_tunnels":[],"assigned_url_enabled":true,
            "assigned_url":{"id":"b","slug":"dev-demo","offline_behavior":"reject","buffered_count":0},
            "limit":0,"used":0}).to_string())
        .expect(2).create_async().await;
    let human = assert_success(&home.command(&server.url(), &["static-tunnel", "list"]));
    assert!(
        human.contains("https://dev-demo.hook.events")
            && human.contains("hooklistener tunnel 3000"),
        "{human}"
    );
    assert!(!human.contains("NO STATIC TUNNELS") && !human.contains("0/0"));
    let machine =
        assert_success(&home.command(&server.url(), &["--json", "static-tunnel", "list"]));
    let receipt: serde_json::Value = serde_json::from_str(&machine).unwrap();
    assert_eq!(receipt["tunnels"]["assigned_url"]["slug"], "dev-demo");
    assert_eq!(receipt["tunnels"]["used"], 0);
    list.assert_async().await;

    let selected = "9f98e78c-ae08-41d7-b5ff-cde2b5594a8f";
    let path = format!("/api/v1/organizations/{selected}/static-tunnels");
    let paused = server
        .mock("GET", path.as_str())
        .with_header("content-type", "application/json")
        .with_body(
            json!({"static_tunnels":[],"assigned_url_enabled":false,
          "assigned_url":{"id":"b","slug":"dev-demo","offline_behavior":"reject"},
          "limit":0,"used":0})
            .to_string(),
        )
        .expect(1)
        .create_async()
        .await;
    let human =
        assert_success(&home.command(&server.url(), &["static-tunnel", "list", "--org", selected]));
    assert!(
        human.contains(&format!(
            "hooklistener tunnel 3000 --slug dev-demo --org {selected}"
        )),
        "{human}"
    );
    paused.assert_async().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn guest_handoff_omits_secrets_and_keeps_the_claim_until_success() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    use std::time::Duration;

    let home = TestHome::new();
    let mut server = Server::new_async().await;
    let route = "00000000-0000-4000-8000-000000000001";
    let create = server.mock("POST", "/api/v1/tunnel/anonymous-routes")
        .match_header("authorization", Matcher::Missing)
        .match_body(Matcher::PartialJson(json!({"target":{"host":"127.0.0.1","scheme":"https","port":9443,"path":"/hooks"}})))
        .with_status(201)
        .with_header("content-type", "application/json")
        .with_body(json!({"data":{
            "id": route, "slug": "invoice-demo", "url": "https://invoice-demo.hook.events",
            "stable_name": true, "expires_at":"2099-01-01T00:01:00Z",
            "route_token":"hkar_route_secret", "claim_token":"hkac_claim_secret",
            "relay_ticket": { "ticket": "hktr_ticket_secret", "scope":"relay:tunnel", "plan_fingerprint":"fingerprint","expires_at":"2099-01-01T00:01:00Z" },
            "limits":{ "body_bytes":1048576 }
        }}).to_string()).create_async().await;
    // The bootstrap and the later claim deliberately run in separate processes.
    let mut child = home
        .prepare(
            &server.url(),
            &[
                "--json",
                "anon",
                "tunnel",
                "--save-claim",
                "--target",
                "https://127.0.0.1:9443/hooks",
            ],
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut line = String::new();
        BufReader::new(stdout).read_line(&mut line).unwrap();
        let _ = tx.send(line);
    });
    let receipt = rx.recv_timeout(Duration::from_secs(10));
    let _ = child.kill();
    let output = child.wait_with_output().unwrap();
    reader.join().unwrap();
    let line = receipt.expect("bootstrap receipt in time");
    for secret in ["hkar_", "hkac_", "hktr_"] {
        assert!(!line.contains(secret));
        assert!(!String::from_utf8_lossy(&output.stderr).contains(secret));
    }
    let receipt: Value = serde_json::from_str(&line).expect("bootstrap JSON");
    assert_eq!(receipt["schema"], "hooklistener.tunnel.anonymous-route/2");
    assert_eq!(receipt["claim_saved"], true);
    assert_eq!(receipt["route"]["id"], route);
    assert!(receipt.get("credentials").is_none());
    create.assert_async().await;

    let path = format!("/api/v1/tunnel/anonymous-routes/{route}/claim");
    let claim_command = ["--json", "anon", "claim", route];
    let denied = server
        .mock("POST", path.as_str())
        .match_body(Matcher::Json(json!({"claim_token":"hkac_claim_secret"})))
        .with_status(409)
        .with_header("content-type", "application/json")
        .with_body(
            json!({"error":{"code":"static_tunnel_limit","message":"No available slot"}})
                .to_string(),
        )
        .create_async()
        .await;
    let failed = home.command(&server.url(), &claim_command);
    assert!(!failed.status.success());
    assert!(!String::from_utf8_lossy(&failed.stdout).contains("hkac_claim_secret"));
    denied.assert_async().await;
    denied.remove_async().await;

    let claim = server.mock("POST", path.as_str())
        .match_header("authorization", format!("Bearer {ACCESS_TOKEN}").as_str())
        .match_body(Matcher::Json(json!({"claim_token":"hkac_claim_secret"})))
        .with_header("content-type","application/json")
        .with_body(json!({"data":{"id":route, "slug":"invoice-demo","kind":"static","status":"active","claimed_at":"2026-07-14T20:03:00Z","privacy":{"pre_claim_captures_discarded":true, "captures_transferred":0}}}).to_string())
        .create_async().await;
    let result = assert_success(&home.command(&server.url(), &claim_command));
    assert!(!result.contains("hkac_claim_secret"));
    assert_eq!(
        serde_json::from_str::<Value>(&result).unwrap()["route"]["privacy"]["captures_transferred"],
        0
    );
    claim.assert_async().await;
    let again = home.command(&server.url(), &claim_command);
    assert!(!again.status.success());
    assert!(String::from_utf8_lossy(&again.stdout).contains("No saved claim"));
}
