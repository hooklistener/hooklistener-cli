// Compiled only inside ui::tests of a disposable copy. See build.py.
mod ux_audit {
    use super::*;
    use crate::{api, commands, models};
    use crossterm::event::KeyCode::*;
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    const UUID: &str = "9f8e7d6c-5b4a-4c3d-8e2f-1a0b9c8d7e6f";
    const MAIL: &str = "bartholomew.fitzgerald@northwind-industries-holdings.example.com";
    const ROUTE: &str =
        "/workspaces/northwind-industries/projects/q3-launch/webhooks/customers/subscriptions";
    const NAMES: &[&str] = &[
        "Aleksandra Wiśniewska-Kowalczyk",
        "J",
        "王秀英",
        "نور الهدى عبد الرحمن",
        "👩🏽‍💻 Priya",
        "Đặng Thị Ngọc Hân",
        "  Sam   Lee ",
        "",
        "Jo",
        "Ólafur Darri Ólafsson",
        "Seán O'Brien-Ó Súilleabháin",
        "Christopher Alexander Montgomery III",
        "Konstantin Oberhauser-Wettstein",
        "María José de la Cruz y Fernández",
        "dana",
        "🦊 Fox",
        "Benachrichtigungseinstellungen",
        "Paramètres de confidentialité et de sécurité",
        "Line one\nLine two",
        "   ",
        "Jo",
    ];
    const CASES: &[(&str, usize)] = &[
        ("Demo data", 3),
        ("Worst case", 21),
        ("Empty", 0),
        ("One", 1),
        ("1,284 events", 1284),
    ];
    const SIZES: &[(u16, u16)] = &[(80, 24), (40, 12), (60, 18), (92, 24), (120, 36), (240, 60)];
    fn key(a: &mut App, code: KeyCode) {
        a.handle_key_event(KeyEvent::new(code, KeyModifiers::NONE))
            .unwrap();
    }
    fn type_in(a: &mut App, text: &str) {
        for c in text.chars() {
            key(a, Char(c))
        }
    }
    fn id(i: usize) -> String {
        format!("9f8e7d6c-5b4a-4c3d-8e2f-{:012x}", 0x1a0b9c8d7e6f_usize + i)
    }
    fn batch(count: usize) -> String {
        let orders: Vec<_>=(0..count).map(|i|json!({"order":i,"customer":NAMES[i%NAMES.len()],"event":"invoice.updated","amount":12345678.9,"currency":"EUR"})).collect();
        json!({"orders":orders,"result":"END-OF-BATCH"}).to_string()
    }
    fn fixture(n: usize, tunnel: bool) -> App {
        let worst = n == 21;
        let mut a = base_tunnel_app();
        if !tunnel {
            a.state = AppState::Listening;
        }
        a.listening_connected = true;
        a.listening_endpoint = if worst {
            "northwind-customer-feedback-from-enterprise-onboarding"
        } else {
            "orders"
        }
        .into();
        a.listening_target = if worst {
            format!("http://localhost:3000{ROUTE}")
        } else {
            "http://localhost:3000".into()
        };
        a.tunnel_target_url = a.listening_target.clone();
        a.tunnel_subdomain = Some(
            if worst {
                "northwind-industries-europe-payments-staging.example.test"
            } else {
                "orders.example.test"
            }
            .into(),
        );
        if worst {
            a.tunnel_connected_at = Some(Instant::now() - Duration::from_secs(1284 * 3600));
        }
        if n == 0 {
            a.logo_frame = Some(crate::logo::animation_frame(std::time::Duration::ZERO));
        }
        for k in 0..n {
            let i = if tunnel { n - k - 1 } else { k };
            let path = if worst && i < 2 {
                format!("{ROUTE}/{}", if i == 0 { "created" } else { "deleted" })
            } else {
                format!("/orders/{}", 1000 + i)
            };
            let method = if worst {
                ["POST", "POST", "OPTIONS", "DELETE", "PATCH", "HEAD", "GET"][i % 7]
            } else {
                "POST"
            };
            let source = if worst {
                "2001:db8:85a3:1234:5678:8a2e:370:7334"
            } else {
                "192.0.2.10"
            };
            let status = if worst {
                [
                    Some(503),
                    Some(503),
                    None,
                    None,
                    Some(302),
                    Some(404),
                    Some(204),
                ][i % 7]
            } else {
                Some(202)
            };
            let ms = if worst { 12345 } else { 42 };
            let rid = if worst {
                id(i)
            } else {
                format!("{:06}-order", k + 1)
            };
            let mut r =
                tunnel_request_fixture(&rid, method, &path, status, status.map(|_| ms), source);
            r.received_at = Instant::now() - Duration::from_secs(60 + i as u64);
            r.duration_ms = status.map(|_| ms);
            r.captured_at = UtcDateTime::now() - time::Duration::seconds(60 + i as i64);
            if worst && i == 3 {
                r.error = Some("Connection refused by local handler".into());
                r.duration_ms = None;
            }
            if worst && i == 0 {
                r.query_string = (0..23)
                    .map(|j| format!("include%5B%5D=subscription.items.{j}.price.product"))
                    .collect::<Vec<_>>()
                    .join("&");
                r.body = Some(batch(32));
                r.headers.insert(
                    "x-webhook-delivery-signature".into(),
                    format!(
                        "t=1797339200,{}",
                        (0..14)
                            .map(|j| format!("v1={:x}", Sha256::digest(format!("order-{j}"))))
                            .collect::<Vec<_>>()
                            .join(",")
                    ),
                );
                r.headers
                    .insert("x-workspace".into(), "END-OF-HEADERS".into());
                r.response_body = Some(
                    (1..=31)
                        .map(|n| format!("validation issue {n:02}"))
                        .collect::<Vec<_>>()
                        .join("\n"),
                );
                r.response_headers = Some(HashMap::from([
                    ("content-type".into(), "text/plain".into()),
                    ("retry-after".into(), "60".into()),
                ]));
            }
            if i == 1 && worst {
                r.body = None;
                r.headers.clear();
            }
            if n == 1 {
                r.headers.remove("x-forwarded-for");
            }
            r.body_size = Some(r.body.as_ref().map_or(0, |s| s.len() as u64));
            r.response_body_size = r.response_body.as_ref().map(|s| s.len() as u64);
            if tunnel {
                a.tunnel_stats.total += 1;
                if let Some(s) = status {
                    a.tunnel_stats.record_response(s, ms)
                }
                if r.error.is_some() {
                    a.tunnel_stats.failed += 1;
                }
                a.push_tunnel_request(r);
            } else {
                let mut l = listening_request_fixture(
                    &rid,
                    method,
                    &path,
                    "Tunnel",
                    r.body_size.unwrap() as i64,
                    &[],
                );
                l.headers = r.headers;
                l.body = r.body;
                l.body_preview = l.body.clone();
                l.query_params.insert("tenant".into(), "northwind".into());
                l.created_at = if worst {
                    [
                        "2025-12-31T23:30:00-08:00",
                        "1970-01-01T00:00:00Z",
                        "2027-01-01T12:00:00Z",
                    ][i % 3]
                        .into()
                } else {
                    crate::timestamps::rfc3339(UtcDateTime::now() - time::Duration::minutes(12))
                };
                a.push_listening_request(l);
                a.listening_activity.get_mut(&rid).unwrap().received_at = r.received_at;
                if status.is_some() || r.error.is_some() {
                    a.record_delivery(
                        &rid,
                        crate::app::Delivery {
                            target: format!("{}{}", a.listening_target, path),
                            status,
                            error: r.error,
                            duration_ms: ms,
                        },
                    );
                }
            }
        }
        a
    }
    // Encode actual backend cells, including their starting column and ANSI roles.
    fn capture(a: &App, w: u16, h: u16) -> Value {
        let b = render_app_to_buffer(a, w, h);
        let mut rows = Vec::new();
        for y in 0..h {
            let mut runs = Vec::new();
            let mut x = 0;
            while x < w {
                let start = x;
                let first = &b[(x, y)];
                let mut s = String::new();
                while x < w {
                    let c = &b[(x, y)];
                    if c.style() != first.style() {
                        break;
                    }
                    s.push_str(c.symbol());
                    x += Span::raw(c.symbol()).width().max(1) as u16;
                }
                if !s.trim().is_empty()
                    || first.bg != Color::Reset
                    || first.modifier.contains(ratatui::style::Modifier::REVERSED)
                {
                    runs.push(json!([
                        start,
                        s.trim_end(),
                        format!("{:?}", first.fg),
                        format!("{:?}", first.bg),
                        first.modifier.bits()
                    ]));
                }
            }
            rows.push(runs);
        }
        json!(rows)
    }
    #[tokio::test]
    async fn screens() {
        let mut data = serde_json::Map::new();
        for &(w, h) in SIZES {
            for &(label, n) in CASES {
                let mut screens = serde_json::Map::new();
                let worst = n == 21;
                let mut a = fixture(n, true);
                a.set_viewport(w, h);
                let mut save = |name: &str, a: &App| {
                    screens.insert(name.into(), capture(a, w, h));
                };
                save("Tunnel", &a);
                key(&mut a, Char('?'));
                save("Keyboard help", &a);
                key(&mut a, Esc);
                crate::tui::apply_event(
                    &mut a,
                    crate::tunnel::TunnelEvent::StreamGap { dropped_events: 42 },
                );
                a.tunnel_status_message = None;
                save("History gap", &a);
                key(&mut a, Char('!'));
                a.monochrome = true;
                save("Monochrome", &a);
                a.monochrome = false;
                let previous = a.tunnel_connected_at;
                a.tunnel_connected_at =
                    Some(Instant::now() - Duration::from_secs(if worst { 900 } else { 300 }));
                a.guest_route_id = Some(uuid::Uuid::parse_str(UUID).unwrap());
                a.guest_expires_at =
                    Some(UtcDateTime::now() + time::Duration::seconds(if worst { 0 } else { 600 }));
                a.config.access_token = None;
                save("Guest", &a);
                a.tunnel_connected_at = previous;
                a.guest_route_id = None;
                a.guest_expires_at = None;
                a.config = valid_test_config();
                key(&mut a, Char('a'));
                save("Actions", &a);
                key(&mut a, Esc);
                key(&mut a, Enter);
                if label == "Demo data" {
                    // Show two failed invoices and a success for the same route.
                    let mut invoices = invoice_history();
                    invoices.set_viewport(w, h);
                    save("Expanded", &invoices);
                } else {
                    save("Expanded", &a);
                }
                key(&mut a, Enter);
                key(&mut a, Tab);
                save("Pins", &a);
                key(&mut a, Tab);
                a.tunnel_status_message = None;
                type_in(
                    &mut a,
                    if worst {
                        "/path:/workspaces/northwind-industries/projects/q3-launch/webhooks/customers/subscriptions/deleted"
                    } else {
                        "/method:POST"
                    },
                );
                save("Filter", &a);
                key(&mut a, Esc);
                type_in(&mut a, "/status:418");
                key(&mut a, Enter);
                save("No matches", &a);
                key(&mut a, Esc);
                if n > 0 {
                    key(&mut a, Char('d'));
                    save("Info", &a);
                    apply_detail_search(&mut a, "Request ID", false);
                    save("Find ID", &a);
                    key(&mut a, Esc);
                    key(&mut a, Tab);
                    key(&mut a, End);
                    save("Headers · End", &a);
                    key(&mut a, Tab);
                    key(&mut a, End);
                    save("Body · End", &a);
                    key(&mut a, Tab);
                    key(&mut a, End);
                    save("Response · End", &a);
                    key(&mut a, Esc);
                    if worst {
                        for _ in 0..3 {
                            key(&mut a, Down)
                        }
                    }
                    key(&mut a, Char('d'));
                    key(&mut a, Left);
                    save("Delivery status", &a);
                    key(&mut a, Esc);
                }
                a.tunnel_connected = false;
                a.tunnel_error =
                    worst.then(|| "Reconnecting (attempt 12/20)... next retry in 30s".into());
                a.available_update = Some("9.99.9".into());
                save("Connection", &a);
                let mut a = fixture(n, false);
                a.set_viewport(w, h);
                save("Listen", &a);
                type_in(&mut a, "/POST");
                save("Listen search", &a);
                key(&mut a, Esc);
                if n > 0 {
                    key(&mut a, Enter);
                    save("Listener detail", &a);
                    let mut unicode = fixture(1, false);
                    unicode.set_viewport(w, h);
                    let line = if worst {
                        "Payment received for Northwind Industries · European processing desk, by 👩🏽‍💻 Priya, 王秀英 and Đặng Thị Ngọc Hân. نور الهدى عبد الرحمن"
                    } else {
                        "Payment received by Jo"
                    };
                    let r = unicode.listening_requests.back_mut().unwrap();
                    r.body = Some(line.to_owned());
                    r.body_preview = r.body.clone();
                    r.content_length = line.len() as i64;
                    key(&mut unicode, Enter);
                    key(&mut unicode, Left);
                    save("Text wrap", &unicode);
                    let mut clipped = fixture(1, false);
                    let mut r = clipped.listening_requests.pop_front().unwrap();
                    if worst {
                        r.body = Some(batch(3000));
                        r.body_preview = r.body.clone();
                        r.content_length = r.body.as_ref().unwrap().len() as i64;
                    }
                    clipped.push_listening_request(r);
                    clipped.set_viewport(w, h);
                    key(&mut clipped, Enter);
                    key(&mut clipped, Left);
                    save("Stored body", &clipped);
                    key(&mut clipped, Char('e'));
                    save("Stored export", &clipped);
                    key(&mut a, Char('e'));
                    save("Export", &a);
                    key(&mut a, Esc);
                    key(&mut a, Char('f'));
                    type_in(
                        &mut a,
                        if worst {
                            "http://localhost:3000/workspaces/northwind-industries/projects/q3-launch/webhooks?region=eu"
                        } else {
                            "http://localhost:3000/webhook"
                        },
                    );
                    save("Forward", &a);
                    key(&mut a, Esc);
                    save("After cancel", &a);
                    key(&mut a, Char('r'));
                    assert!(matches!(a.state, AppState::ShowRequestDetail));
                    save("Replay after cancel", &a);
                    type_in(&mut a, "fhttp://localhost:3000/orders");
                    key(&mut a, Enter);
                    save("Forwarding state", &a);
                    a.state=AppState::Error{message:"Failed to forward request: target_query_forbidden: Target URLs must not contain a query string".into(),hint:None};
                    save("Error", &a);
                    a.state = AppState::ForwardResult;
                    a.forward_result = Some(models::ForwardResponse {
                        success: !worst,
                        status_code: Some(if worst { 503 } else { 202 }),
                        duration_ms: 52,
                        headers: if worst {
                            (1..=7).map(|i| (format!("x-trace-{i}"), id(i))).collect()
                        } else {
                            HashMap::from([("server".into(), "local".into())])
                        },
                        body: if worst { batch(15) } else { "accepted".into() },
                        error_message: None,
                        target_url: a.listening_target.clone(),
                    });
                    a.set_viewport(w, h);
                    save("Forward result", &a);
                    key(&mut a, End);
                    save("Forward result · End", &a);
                }
                data.insert(format!("{w}x{h}/{label}"), Value::Object(screens));
            }
        }
        std::fs::write("frames.json", serde_json::to_vec(&data).unwrap()).unwrap();
    }
    #[test]
    fn cli_tables() {
        let n = std::env::var("AUDIT_COUNT")
            .unwrap()
            .parse::<usize>()
            .unwrap();
        let mut endpoints = vec![];
        let mut inboxes = vec![];
        let mut orgs = vec![];
        let mut requests = vec![];
        for i in 0..n {
            let worst = n == 21;
            let name = if worst {
                NAMES[i % NAMES.len()].into()
            } else {
                format!("Orders {}", i + 1)
            };
            let slug = if worst {
                format!("northwind-industries-enterprise-notifications-{i}")
            } else {
                format!("orders-{i}")
            };
            let rid = if worst || n > 100 {
                id(i)
            } else {
                format!("ep-{:04}", i + 1)
            };
            endpoints.push(api::DebugEndpointSummary {
                id: rid.clone(),
                name: name.clone(),
                slug: slug.clone(),
                status: "active".into(),
                webhook_url: format!("https://example.test/{slug}"),
                created_at: None,
                updated_at: None,
            });
            inboxes.push(api::EmailInbox {
                id: rid.clone(),
                name: name.clone(),
                slug: slug.clone(),
                email_address: format!("{slug}@example.test"),
                email_count: if worst {
                    [Some(0), None, Some(1000000), Some(1284)][i % 4]
                } else {
                    Some(1)
                },
                created_at: None,
            });
            orgs.push(api::Organization {
                id: rid.clone(),
                name,
            });
            if i < 50 {
                requests.push(api::DebugRequestSummary {
                    id: rid,
                    method: "POST".into(),
                    url: if worst {
                        format!("https://example.test{ROUTE}?id={i}")
                    } else {
                        "/orders".into()
                    },
                    remote_addr: if worst {
                        "2001:db8:85a3:1234:5678:8a2e:370:7334"
                    } else {
                        "192.0.2.10"
                    }
                    .into(),
                    created_at: None,
                    timestamp: None,
                });
            }
        }
        let mut monitors = vec![];
        let mut shares = vec![];
        let mut sessions = vec![];
        let mut anon = vec![];
        let mut routes = vec![];
        let mut cases = vec![];
        for (i, e) in endpoints.iter().enumerate() {
            let when = "2025-12-31T23:30:00-08:00";
            let url = if n == 21 {
                format!("https://example.test{ROUTE}/region-{i}")
            } else {
                format!("https://example.test/{i}")
            };
            monitors.push(
                serde_json::from_value(json!({
                    "id":e.id, "url":url, "name":e.name, "check_interval":5,
                    "current_status":([Some("up"),Some("down"),None][i%3]), "enabled":i%3!=2
                }))
                .unwrap(),
            );
            shares.push(serde_json::from_value(json!({
                "id":e.id,"share_token":format!("demo-share-{i:08}"),"view_count":if n==21 {1284}else{1},
                "password_protected":i%2==0,"debug_request_id":e.id,"expires_at":(i%2==0).then_some(when)
            })).unwrap());
            if i < 50 {
                sessions.push(serde_json::from_value(json!({
                    "id":e.id,"organization_id":"org-1","status":if i%2==0{"active"}else{"stopped"},
                    "fence":1,"created_at":when,"updated_at":when,
                    "route":(i%2==0).then(||json!({"id":e.id,"slug":e.slug,"kind":"static","mode":"http","status":"active"}))
                })).unwrap());
                anon.push(serde_json::from_value(json!({
                    "id":e.id,"method":"POST","endpoint_id":"ep-1","inserted_at":(i%2==0).then_some(when)
                })).unwrap());
            }
            routes.push(
                serde_json::from_value(json!({
                    "id":e.id,"slug":e.slug,"name":(i%2==0).then_some(&e.name),
                    "offline_behavior":(["reject","buffer"][i%2]),"buffered_count":i%2
                }))
                .unwrap(),
            );
            cases.push(serde_json::from_value(json!({
                "id":e.id,"endpoint_id":"ep-1","name":e.name,"method":"POST",
                "path":if n==21{ROUTE}else{"/orders"},"source_debug_request_id":e.id,"assertion_config":{"status":200}
            })).unwrap());
        }
        println!("@@monitor list");
        commands::monitor::print_monitors(&monitors);
        println!("@@share list");
        commands::share::print_shared_requests(&shares);
        println!("@@tunnel list");
        commands::tunnel::print_tunnel_sessions(&sessions, "org-1");
        println!("@@anon events");
        commands::anon::print_anon_events(&api::AnonEventsResponse {
            data: anon,
            pagination: api::Pagination {
                page: 1,
                page_size: 50,
                total_count: n as u64,
                total_pages: n.div_ceil(50) as u64,
            },
        });
        println!("@@static-tunnel list");
        commands::static_tunnel::print_static_tunnels(
            &api::StaticTunnelsResponse {
                assigned_url: None,
                assigned_url_enabled: false,
                static_tunnels: routes,
                limit: -1,
                used: n as u64,
            },
            None,
        );
        println!("@@cases list");
        commands::cases::print_cases(&cases);
        println!("@@endpoint list");
        commands::endpoint::print_endpoints(&endpoints);
        println!("@@inbox list");
        commands::inbox::print_inboxes(&inboxes);
        println!("@@org list");
        commands::org::print_organizations(&orgs, Some(UUID));
        println!("@@endpoint requests");
        commands::endpoint::print_endpoint_requests(&api::EndpointRequestsResponse {
            data: requests,
            pagination: api::Pagination {
                page: 1,
                page_size: 50,
                total_count: n as u64,
                total_pages: n.div_ceil(50) as u64,
            },
        });
        println!("@@inbox email");
        let email:api::InboxEmail=serde_json::from_value(match n {
  0=>json!({"id":UUID}),
  21=>json!({"id":UUID,"from":MAIL,"recipients":["a@b.test","first.last+billing-notifications@example.com","ops@sub.department.region.example.test"],"subject":"<script>alert(1)</script> &amp; **bold**\n通知 👩🏽‍💻","created_at":"2025-12-31T23:30:00-08:00","code":"012345","codes":["012345","098765"],"verification_link":format!("https://example.test{ROUTE}?tab=comments&filter=unresolved"),"attachments":[{"filename":"Q3 Board Deck — FINAL (revised) v12 [approved by legal].pdf"},{"filename":"IMG_20250914_183022_HDR_portrait_edited_edited.HEIC"},{}]}),
  _=>json!({"id":"em-1","from":"a@b.test","recipients":["ops@example.test"],"subject":"Verify account","code":"012345"})
 }).unwrap();
        for f in commands::inbox::email_detail_fields(&email) {
            crate::render::print_field(f.label, f.value)
        }
        println!("@@end");
    }
    fn measure(name: &str, mut work: impl FnMut()) {
        for _ in 0..4 {
            work()
        }
        let mut times = vec![];
        for _ in 0..60 {
            let start = Instant::now();
            work();
            times.push(start.elapsed().as_micros())
        }
        times.sort();
        println!("BENCH {name} p50={}us p95={}us", times[29], times[56]);
    }
    #[tokio::test]
    async fn performance() {
        let mut t = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let mut a = fixture(500, true);
        measure("tunnel 500", || {
            t.draw(|f| draw(f, &a)).unwrap();
        });
        let text = batch(550);
        println!("PREVIEW {} bytes", text.len());
        assert!(text.len() <= 65536);
        {
            let mut wide = fixture(500, true);
            wide.set_viewport(120, 32);
            key(&mut wide, Enter);
            assert!(wide.split_open());
            let mut term = Terminal::new(TestBackend::new(120, 32)).unwrap();
            for body in [batch(1), text.clone()] {
                for index in 0..2 {
                    let id = wide.tunnel_requests[index].request_id.clone();
                    wide.update_tunnel_request(&id, |r| {
                        r.response_body_size = Some(body.len() as u64);
                        r.response_body = Some(body.clone());
                    });
                }
                measure(
                    &format!("split 500 {} bytes move + draw", body.len()),
                    || {
                        let code = if wide.tunnel_selected_index == 0 {
                            Down
                        } else {
                            Up
                        };
                        key(&mut wide, code);
                        term.draw(|f| draw(f, &wide)).unwrap();
                    },
                );
                assert!(wide.split_open());
            }
        }
        for i in 0..500 {
            let id = a.tunnel_requests[i].request_id.clone();
            a.update_tunnel_request(&id, |r| r.body = Some(text.clone()));
        }
        a.search_query = "body:end-of-batch".into();
        assert_eq!(a.visible_tunnel_request_indices().len(), 500);
        a.search_query = "status:404".into();
        measure("tunnel 500 status:404 misses", || {
            t.draw(|f| draw(f, &a)).unwrap();
        });
        a.search_query.clear();
        measure("tunnel 500 no filter large bodies", || {
            t.draw(|f| draw(f, &a)).unwrap();
        });
        let mut i = 0;
        for q in [
            "id:000001-order",
            "000001-order",
            "body:missing",
            "status:404",
        ] {
            measure(&format!("tunnel 500 fresh {q}"), || {
                i += 1;
                a.search_query = format!("{q}{i}");
                t.draw(|f| draw(f, &a)).unwrap();
            });
        }
        let mut incoming = a.tunnel_requests[0].clone();
        a.search_query = "status:404".into();
        let start = Instant::now();
        for i in 0..10 {
            incoming.request_id = format!("new-{i}");
            a.push_tunnel_request(incoming.clone());
        }
        println!("BURST 10 arrivals {:?} while filtered", start.elapsed());
        let mut a = fixture(500, false);
        measure("listen 500", || {
            t.draw(|f| draw(f, &a)).unwrap();
        });
        a.set_viewport(80, 24);
        key(&mut a, Enter);
        key(&mut a, Right);
        key(&mut a, Right);
        for n in [1, 550, 2100] {
            let b = batch(n);
            let size = b.len();
            assert!(size <= crate::app::MAX_BODY_SIZE);
            a.selected_request.as_mut().unwrap().body = Some(b);
            measure(&format!("listen body {size} bytes idle"), || {
                t.draw(|f| draw(f, &a)).unwrap();
            });
            measure(&format!("listen body {size} bytes down + draw"), || {
                key(&mut a, Down);
                t.draw(|f| draw(f, &a)).unwrap();
            });
            key(&mut a, Home);
            if n == 2100 {
                let mut i = 0;
                measure("large detail alternating widths", || {
                    i += 1;
                    std::hint::black_box(a.document(75 + i % 2));
                });
                key(&mut a, Char('/'));
                type_in(&mut a, "invoice");
                measure("large detail search next", || {
                    if a.detail_search_active {
                        key(&mut a, Enter);
                    }
                    key(&mut a, Char('n'));
                    t.draw(|f| draw(f, &a)).unwrap();
                });
            }
        }
    }
    #[tokio::test]
    async fn behavior() {
        let req: api::DebugRequestDetail =
            serde_json::from_value(json!({"id":"req-1","method":"POST","url":"/orders"})).unwrap();
        let receipt = commands::endpoint::forward_request_preview_receipt(
            "northwind",
            "ep-1",
            "req-1",
            "https://example.test/receive",
            Some("PATCH"),
            &req,
        );
        println!("PREVIEW {receipt}");
        let mut a = fixture(1, true);
        a.tunnel_requests[0].body = Some("previous status:404".into());
        a.search_query = "status:404".into();
        println!(
            "STATUS FILTER status=202 body=previous status:404 hits={:?}",
            a.visible_tunnel_request_indices()
        );
        let mut a = fixture(1, true);
        let mut next = a.tunnel_requests[0].clone();
        key(&mut a, Char('p'));
        for i in 1..=500 {
            next.request_id = format!("arrival-{i}");
            a.push_tunnel_request(next.clone());
        }
        println!(
            "EVICT retained={} pinned={}",
            a.tunnel_requests.len(),
            a.tunnel_pinned_count()
        );
        for n in [0, 1, 50, 51, 99, 100, 500, 501, 1284] {
            let l = fixture(n, false);
            let t = fixture(n, true);
            assert_eq!(l.listening_requests.len(), n.min(500));
            assert_eq!(t.tunnel_requests.len(), n.min(500));
            assert_eq!(l.listening_stats.total_requests, n as u64);
            println!(
                "HISTORY {n} listen first {:?} tunnel newest {:?}",
                l.listening_requests.front().map(|r| &r.id),
                t.tunnel_requests.back().map(|r| &r.request_id)
            );
        }
        for tunnel in [false, true] {
            let mut a = fixture(3, tunnel);
            type_in(&mut a, "/POST");
            key(&mut a, Enter);
            key(&mut a, Esc);
            println!(
                "ESC tunnel={tunnel} quit={} query={}",
                a.should_quit, a.search_query
            );
        }
        let mut a = fixture(1, false);
        key(&mut a, Enter);
        println!(
            "CURL {}",
            a.listener_curl(a.selected_request.as_ref().unwrap())
                .unwrap()
        );
        type_in(&mut a, "fhttp://localhost:3000/orders");
        key(&mut a, Esc);
        key(&mut a, Char('r'));
        println!("CANCEL then R {:?}", a.state);
        let mut a = fixture(1, false);
        key(&mut a, Enter);
        type_in(&mut a, "fhttp://localhost:3000/?lang=es");
        println!(
            "VALID={} policy={:?}",
            a.is_valid_url(&a.forward_url_input),
            crate::target_policy::TargetPolicy::resolve(&a.forward_url_input, false, false)
                .await
                .err()
        );
        let mut a = fixture(1, true);
        let r = a.tunnel_requests.back_mut().unwrap();
        r.status = None;
        r.duration_ms = None;
        r.response_body = None;
        r.response_headers = None;
        key(&mut a, Char('d'));
        key(&mut a, Left);
        let id = a.tunnel_requests.back().unwrap().request_id.clone();
        a.update_tunnel_request(&id, |r| r.status = Some(201));
        println!(
            "LIVE {:?} DETAIL {:?}",
            a.detail_tunnel_request().unwrap().status,
            a.selected_tunnel_response.as_ref().unwrap().status
        );
        let mut a = fixture(1, true);
        let target =
            crate::target_policy::TargetPolicy::resolve("http://127.0.0.1:3000", false, false)
                .await
                .unwrap();
        let r = a.tunnel_requests.back_mut().unwrap();
        r.replay_input = Some(
            crate::tunnel::ReplayInput::capture(
                &target,
                None,
                &r.request_id,
                "POST",
                "/orders",
                "",
                &[],
                b"{}",
            )
            .unwrap()
            .complete(String::new(), 1024),
        );
        key(&mut a, Char('d'));
        a.handle_key_event(KeyEvent::new(Char('r'), KeyModifiers::CONTROL))
            .unwrap();
        println!(
            "DETAIL Ctrl+R replay={} reconnect={}",
            a.take_tunnel_replay_request().is_some(),
            a.take_tunnel_reconnect_request()
        );
        let mut a = fixture(1, true);
        key(&mut a, Char('a'));
        let mut next = a.tunnel_requests[0].clone();
        next.request_id = "arrival-2".into();
        a.push_tunnel_request(next);
        key(&mut a, Char('p'));
        println!(
            "MENU after arrival pinned={:?}",
            a.tunnel_requests
                .iter()
                .find(|r| r.pinned)
                .map(|r| &r.request_id)
        );
        let mut a = fixture(3, true);
        a.search_query = "status:pending".into();
        for r in &mut a.tunnel_requests {
            r.status = None;
            r.duration_ms = None;
        }
        key(&mut a, End);
        let id = a.tunnel_requests.back().unwrap().request_id.clone();
        a.update_tunnel_request(&id, |r| r.status = Some(204));
        println!(
            "FILTER index={} remaining={}",
            a.tunnel_selected_index,
            a.visible_tunnel_request_indices().len()
        );
        key(&mut a, Char('d'));
        println!("D state={:?}", a.state);
        let mut a = fixture(1, true);
        let rid = a.tunnel_requests[0].request_id.clone();
        a.search_query = rid.clone();
        println!("ID search {rid} {:?}", a.visible_tunnel_request_indices());
        let mut a = fixture(1, false);
        let mut r = a.listening_requests.pop_front().unwrap();
        let body = batch(3000);
        r.content_length = body.len() as i64;
        r.body = Some(body.clone());
        r.body_preview = Some(body);
        a.push_listening_request(r);
        key(&mut a, Enter);
        let r = a.selected_request.as_ref().unwrap();
        println!(
            "TRUNCATED original={} stored={} curl_blocked={}",
            r.content_length,
            r.body_preview.as_ref().unwrap().len(),
            a.listener_curl(r).is_err()
        );
        key(&mut a, Left);
        println!(
            "TITLE {}",
            render_app_to_text(&a, 80, 24).lines().nth(4).unwrap()
        );
        let mut a = fixture(21, true);
        a.set_viewport(80, 24);
        key(&mut a, Char('d'));
        key(&mut a, Left);
        key(&mut a, End);
        println!(
            "END offset={} rows={}",
            a.detail_scroll,
            a.document(76).lines.len()
        );

        let mut a = fixture(21, false);
        key(&mut a, End);
        println!("LISTEN END index={}", a.selected_request_index);
        for (w, h) in [
            (1u16, 1),
            (8, 3),
            (20, 6),
            (40, 12),
            (80, 24),
            (120, 36),
            (240, 60),
        ] {
            for tunnel in [false, true] {
                let mut a = fixture(21, tunnel);
                a.set_viewport(w, h);
                for code in [
                    Down,
                    Up,
                    if tunnel { Char('d') } else { Enter },
                    Tab,
                    Tab,
                    Tab,
                    Esc,
                ] {
                    key(&mut a, code);
                    let _ = render_app_to_buffer(&a, w, h);
                }
            }
        }
    }

    #[tokio::test]
    async fn terminal_probe() {
        use crate::tunnel::TunnelEvent;
        let mode = std::env::var("AUDIT_MODE").unwrap();
        let tunnel = matches!(
            mode.as_str(),
            "arrival" | "menu" | "tunnel" | "early" | "burst" | "split"
        );
        let mut a = fixture(1, tunnel);
        let (tx, rx) = tokio::sync::mpsc::channel(100);
        if mode == "early" {
            let _terminal = crate::tui::setup_terminal().unwrap();
            return;
        }
        if mode == "split" {
            a = invoice_history();
        } else if mode == "burst" {
            a = fixture(500, true);
            a.search_query = "status:pending".into();
            let tx = tx.clone();
            std::thread::spawn(move || {
                let body = batch(550);
                for i in 0..2000 {
                    let event = TunnelEvent::RequestReceived {
                        request_id: format!("incoming-{i}"),
                        method: "POST".into(),
                        path: "/burst".into(),
                        headers: HashMap::new(),
                        body: Some(body.clone()),
                        body_size: Some(body.len() as u64),
                        query_string: String::new(),
                        replay: false,
                    };
                    if tx.blocking_send(event).is_err() {
                        break;
                    }
                }
            });
        } else if mode == "arrival" || mode == "menu" {
            if mode == "menu" {
                key(&mut a, Char('a'));
            }
            let tx = tx.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(15));
                tx.blocking_send(TunnelEvent::RequestReceived {
                    request_id: "NEWEST".into(),
                    method: "POST".into(),
                    path: "/later".into(),
                    headers: HashMap::new(),
                    body: None,
                    body_size: Some(0),
                    query_string: String::new(),
                    replay: false,
                })
                .unwrap();
            });
        } else if tunnel {
            let r = a.tunnel_requests.back_mut().unwrap();
            r.status = None;
            r.duration_ms = None;
            r.response_headers = None;
            r.response_body = None;
            let rid = r.request_id.clone();
            key(&mut a, Char('d'));
            key(&mut a, Left);
            tx.send(TunnelEvent::RequestForwarded {
                request_id: rid,
                status: 201,
                duration_ms: 42,
                response_headers: HashMap::new(),
                response_body: Some("created".into()),
                response_body_size: 7,
                replay_input: None,
            })
            .await
            .unwrap();
        } else {
            if mode == "partial" {
                let mut r = a.listening_requests.pop_front().unwrap();
                r.body = Some(batch(3000));
                r.content_length = r.body.as_ref().unwrap().len() as i64;
                a.push_listening_request(r);
            }
            key(&mut a, Enter);
            if mode == "paste" {
                key(&mut a, Char('f'));
            } else if mode != "partial" {
                key(&mut a, Char('f'));
                let port = std::env::var("AUDIT_PORT").unwrap().parse::<u16>().unwrap();
                type_in(&mut a, &format!("http://127.0.0.1:{port}/orders"));
                if mode == "cancel" {
                    key(&mut a, Esc);
                }
            }
        }
        let mut session = crate::tui::setup_terminal().unwrap();
        crate::tui::run_app(&mut session.terminal, &mut a, rx, None, None, &mut None)
            .await
            .unwrap();
        drop(session);
        if mode == "split" {
            println!(
                "SELECTED={:?} TAB={}",
                a.tunnel_expanded_request_id, a.tunnel_preview_tab
            );
        } else if mode == "burst" {
            println!("PROCESSED={}", a.tunnel_stats.total - 500);
        } else if mode == "arrival" || mode == "menu" {
            println!(
                "PINNED={:?}",
                a.tunnel_requests
                    .iter()
                    .find(|r| r.pinned)
                    .map(|r| &r.request_id)
            );
        } else if tunnel {
            let r = a.detail_tunnel_request().unwrap();
            println!(
                "LIVE={:?} DETAIL={:?} row_ms={} avg_ms={}",
                r.status,
                a.selected_tunnel_response.as_ref().unwrap().status,
                r.duration_ms.unwrap(),
                a.tunnel_stats.total_duration_ms / a.tunnel_stats.responses
            );
        }
    }
}
