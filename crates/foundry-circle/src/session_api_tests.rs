use super::*;
use axum::{body::Body, http::Request};
use oidc_app_auth::SessionToken;
use sqlx::postgres::PgConnectOptions;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use tokio::process::Command;
use tower::ServiceExt;

async fn fixture() -> Option<(
    PathBuf,
    tokio::process::Child,
    AppState,
    Arc<Foundry>,
    String,
)> {
    let work = std::env::temp_dir().join(format!("fc-pg-{}", Uuid::new_v4()));
    std::fs::create_dir(&work).unwrap();
    let data = work.join("db");
    let init = Command::new("initdb")
        .arg("-D")
        .arg(&data)
        .args(["-U", "postgres", "--no-locale", "--no-sync", "--auth=trust"])
        .output()
        .await;
    let init = match init {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::fs::remove_dir(&work).unwrap();
            eprintln!("Skipping PostgreSQL API matrix: initdb is not on PATH");
            return None;
        }
        result => result.unwrap(),
    };
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let pg = Command::new("postgres")
        .arg("-D")
        .arg(&data)
        .arg("-k")
        .arg(&work)
        .args(["-c", "listen_addresses=", "-c", "fsync=off"])
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let options = PgConnectOptions::new()
        .socket(&work)
        .username("postgres")
        .database("postgres");
    let pool = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(pool) = PgPoolOptions::new().connect_with(options.clone()).await {
                break pool;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("disposable PostgreSQL is not ready");
    sqlx::migrate!("./migrations").run(&pool).await.unwrap();

    let active_marker = work.join("foundry-active");
    let fail_restart_marker = work.join("fail-restart");
    let relaunch_on_restart_marker = work.join("relaunch-on-restart");
    let restart_log = work.join("restart-log");
    let restart_script = work.join("fake-systemctl");
    std::fs::write(
        &restart_script,
        format!(
            "#!/bin/sh\nif [ -f '{}' ]; then exit 1; fi\nprintf '1\\n' >> '{}'\nif [ -f '{}' ]; then printf active > '{}'; else rm -f '{}'; fi\n",
            fail_restart_marker.display(),
            restart_log.display(),
            relaunch_on_restart_marker.display(),
            active_marker.display(),
            active_marker.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&restart_script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}", listener.local_addr().unwrap());
    let foundry = Arc::new(Foundry {
        active_marker,
        fail_restart_marker,
        relaunch_on_restart_marker,
        restart_log,
        refuse_shutdown: AtomicBool::new(false),
        status_mode: AtomicU8::new(0),
    });
    let fixture = Router::new()
        .route(
            "/.well-known/openid-configuration",
            get({
                let issuer = issuer.clone();
                move || async move {
                    Json(json!({
                        "issuer": issuer,
                        "authorization_endpoint": format!("{issuer}/authorize"),
                        "token_endpoint": format!("{issuer}/token"),
                        "jwks_uri": format!("{issuer}/jwks"),
                    }))
                }
            }),
        )
        .route(
            "/api/status",
            get(|State(foundry): State<Arc<Foundry>>| async move {
                match foundry.status_mode.load(Ordering::SeqCst) {
                    1 => (StatusCode::OK, Json(json!({}))),
                    2 => (StatusCode::SERVICE_UNAVAILABLE, Json(json!({}))),
                    // Return 503 once, then switch to normal so a retry sees
                    // pre-restart Unreachable followed by post-restart Active.
                    3 => {
                        foundry.status_mode.store(0, Ordering::SeqCst);
                        (StatusCode::SERVICE_UNAVAILABLE, Json(json!({})))
                    }
                    _ => (
                        StatusCode::OK,
                        Json(json!({"active": foundry.is_active(), "world": "fixture"})),
                    ),
                }
            }),
        )
        .route(
            "/auth",
            post(|| async {
                (
                    StatusCode::FOUND,
                    [
                        (header::LOCATION, "/setup"),
                        (
                            header::SET_COOKIE,
                            "session=fixture-setup; Path=/; HttpOnly",
                        ),
                    ],
                )
            }),
        )
        .route(
            "/join",
            post(
                |State(foundry): State<Arc<Foundry>>, Json(body): Json<Value>| async move {
                    if body.get("action").and_then(Value::as_str) == Some("join") {
                        return (
                            StatusCode::OK,
                            [(
                                header::SET_COOKIE,
                                "session=fixture-enter; Path=/; HttpOnly",
                            )],
                            Json(json!({"status": "success"})),
                        )
                            .into_response();
                    }
                    if foundry.refuse_shutdown.load(Ordering::SeqCst) {
                        return (StatusCode::BAD_GATEWAY, Json(json!({}))).into_response();
                    }
                    foundry.set_active(false);
                    (StatusCode::OK, Json(json!({"status": "success"}))).into_response()
                },
            ),
        )
        .with_state(foundry.clone());
    tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });

    let password = work.join("fixture-password");
    std::fs::write(&password, "fixture shutdown key").unwrap();
    let restart_path = restart_script.to_string_lossy().into_owned();
    let state = AppState {
        auth: Some(auth::AuthState::test_state(&issuer).await),
        driver: Arc::new(FakeDriver::new(WorldState::Ready)),
        lease: session::Lease::test_config(&issuer, password, Some(&restart_path)),
        console: ConsoleLinks {
            foundry_url: Some(issuer),
            platform_url: Some("https://platform.example.test".into()),
            play_url: Some("https://play.example.test".into()),
        },
        ..AppState::unconfigured()
    };
    *state.database.pool.write().await = Some(pool);
    Some((work, pg, state, foundry, restart_path))
}

struct Foundry {
    active_marker: PathBuf,
    fail_restart_marker: PathBuf,
    relaunch_on_restart_marker: PathBuf,
    restart_log: PathBuf,
    refuse_shutdown: AtomicBool,
    status_mode: AtomicU8,
}

impl Foundry {
    fn is_active(&self) -> bool {
        self.active_marker.exists()
    }

    fn set_active(&self, active: bool) {
        if active {
            std::fs::write(&self.active_marker, b"active").unwrap();
        } else {
            let _ = std::fs::remove_file(&self.active_marker);
        }
    }

    fn set_fail_restart(&self, fail: bool) {
        if fail {
            std::fs::write(&self.fail_restart_marker, b"fail").unwrap();
        } else {
            let _ = std::fs::remove_file(&self.fail_restart_marker);
        }
    }

    fn set_relaunch_on_restart(&self, relaunch: bool) {
        if relaunch {
            std::fs::write(&self.relaunch_on_restart_marker, b"relaunch").unwrap();
        } else {
            let _ = std::fs::remove_file(&self.relaunch_on_restart_marker);
        }
    }

    fn restart_count(&self) -> usize {
        std::fs::read_to_string(&self.restart_log)
            .map(|content| content.lines().count())
            .unwrap_or(0)
    }
}

fn groups_for(role: Role) -> Vec<&'static str> {
    match role {
        // Admin-only without the GM group verifies Admin does not rely on GM membership.
        Role::Admin => vec!["foundry-circle-users", "foundry-circle-admins"],
        Role::Gm => vec!["foundry-circle-users", "foundry-circle-gms"],
        Role::Player => vec!["foundry-circle-users"],
    }
}

async fn seed_session_cookie(pool: &PgPool, subject: &str, role: Role, kind: &str) -> String {
    let groups = groups_for(role);
    sqlx::query(
        "INSERT INTO principals (subject, issuer, claims) VALUES ($1, 'fixture', $2)
         ON CONFLICT (subject) DO UPDATE SET claims = EXCLUDED.claims",
    )
    .bind(subject)
    .bind(json!({"groups": groups}))
    .execute(pool)
    .await
    .unwrap();
    let token = format!("tok-{subject}-{kind}-{}", Uuid::new_v4());
    sqlx::query(
        "INSERT INTO sessions (id, subject, token_hash, expires_at, validated_at, kind, access_token)
         VALUES ($1, $2, $3, now() + interval '1 hour', now(), $4, 'fixture-access')",
    )
    .bind(Uuid::new_v4())
    .bind(subject)
    .bind(SessionToken::hash_value(&token))
    .bind(kind)
    .execute(pool)
    .await
    .unwrap();
    token
}

async fn post_json(router: &Router, path: &str, cookie: &str, body: Value) -> Response {
    let request = Request::post(path)
        .header(header::COOKIE, format!("foundry_circle_session={cookie}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    router.clone().oneshot(request).await.unwrap()
}

async fn get_setup(router: &Router, play_cookie: &str) -> Response {
    let request = Request::get("/_circle/setup")
        .header(
            header::COOKIE,
            format!("{}={play_cookie}", auth::PLAY_SESSION_COOKIE),
        )
        .body(Body::empty())
        .unwrap();
    router.clone().oneshot(request).await.unwrap()
}

async fn seed(pool: &PgPool, holder: &str, phase: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO game_session (id, holder, phase, world_id) VALUES ($1, $2, $3, 'fixture')",
    )
    .bind(id)
    .bind(holder)
    .bind(phase)
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn remove(pool: &PgPool, id: Uuid) {
    sqlx::query("DELETE FROM game_session WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn warm_gate_rechecks_paths_and_follows_stop_and_revocation() {
    use axum::http::HeaderValue;

    let Some((work, mut pg, state, _, _)) = fixture().await else {
        return;
    };
    let pool = state.database.pool().await.unwrap();
    let token = seed_session_cookie(&pool, "gm", Role::Gm, "play").await;
    let id = seed(&pool, "gm", "running").await;
    let gate = |method, path| {
        let mut headers = HeaderMap::new();
        let cookie = format!("{}={token}", auth::PLAY_SESSION_COOKIE);
        headers.insert(header::COOKIE, cookie.parse().unwrap());
        headers.insert("x-forwarded-method", HeaderValue::from_static(method));
        headers.insert("x-forwarded-uri", HeaderValue::from_static(path));
        play::gate(State(state.clone()), headers)
    };
    assert_eq!(gate("GET", "/game").await.status(), StatusCode::OK);
    assert!(gate("POST", "/join").await.status().is_redirection());
    let caller = session::Caller {
        subject: "gm",
        is_admin: false,
    };
    session::stop(&pool, &state.lease, id, caller, "stop")
        .await
        .unwrap();
    assert!(gate("GET", "/game").await.status().is_redirection());
    auth::invalidate_session(&state.lease, &pool, &SessionToken::hash_value(&token)).await;
    let response = gate("GET", "/game").await;
    assert!(
        response.headers()[header::LOCATION]
            .to_str()
            .unwrap()
            .starts_with("/_circle/login")
    );
    pool.close().await;
    pg.kill().await.unwrap();
    std::fs::remove_dir_all(work).unwrap();
}

#[tokio::test]
async fn lease_api_role_matrix_and_force_stop_recovery() {
    let Some((work, mut pg, state, foundry, _restart_path)) = fixture().await else {
        return;
    };
    let pool = state.database.pool().await.unwrap();
    sqlx::query("INSERT INTO principals (subject, issuer) VALUES ('other', 'fixture')")
        .execute(&pool)
        .await
        .unwrap();
    let router = app(state.clone(), Router::new());

    for (role, holder, operate) in [
        (Role::Admin, "caller", true),
        (Role::Admin, "other", true),
        (Role::Gm, "caller", true),
        (Role::Gm, "other", false),
        (Role::Player, "other", false),
    ] {
        let cookie = seed_session_cookie(&pool, "caller", role, "platform").await;
        let play_cookie = seed_session_cookie(&pool, "caller", role, "play").await;

        let start = post_json(&router, "/api/v1/session", &cookie, json!({})).await;
        if role == Role::Player {
            assert_eq!(start.status(), StatusCode::FORBIDDEN);
        } else {
            assert_eq!(start.status(), StatusCode::OK);
            remove(&pool, session::open(&pool).await.unwrap().unwrap().id).await;
        }

        for phase in ["setup", "running", "ending"] {
            let id = seed(&pool, holder, phase).await;
            let expected = if operate {
                StatusCode::OK
            } else {
                StatusCode::FORBIDDEN
            };

            if phase == "setup" {
                let setup_handoff = get_setup(&router, &play_cookie).await;
                if operate {
                    assert_eq!(setup_handoff.status(), StatusCode::OK);
                    let set_cookie = setup_handoff
                        .headers()
                        .get(header::SET_COOKIE)
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default();
                    assert!(
                        set_cookie.starts_with("session=fixture-setup;"),
                        "unexpected Set-Cookie: {set_cookie}"
                    );
                } else {
                    assert_eq!(setup_handoff.status(), StatusCode::SEE_OTHER);
                    assert!(setup_handoff.headers().get(header::SET_COOKIE).is_none());
                    let location = setup_handoff
                        .headers()
                        .get(header::LOCATION)
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default();
                    assert!(location.contains("reason=setup_only"), "{location}");
                }
            }

            if phase == "running" {
                let response =
                    post_json(&router, "/api/v1/session/setup", &cookie, json!({"id": id})).await;
                assert_eq!(response.status(), expected);
                let open = session::open(&pool).await.unwrap().unwrap();
                assert_eq!(
                    open.phase,
                    if operate {
                        SessionPhase::Setup
                    } else {
                        SessionPhase::Running
                    }
                );
                sqlx::query(
                    "UPDATE game_session SET phase = 'running', world_id = 'fixture' WHERE id = $1",
                )
                .bind(id)
                .execute(&pool)
                .await
                .unwrap();
            }

            if phase != "ending" {
                let response =
                    post_json(&router, "/api/v1/session/stop", &cookie, json!({"id": id})).await;
                assert_eq!(response.status(), expected);
                assert_eq!(
                    session::open(&pool).await.unwrap().unwrap().phase == SessionPhase::Ending,
                    operate
                );
                sqlx::query("UPDATE game_session SET phase = $2, end_reason = NULL WHERE id = $1")
                    .bind(id)
                    .bind(phase)
                    .execute(&pool)
                    .await
                    .unwrap();
            }

            foundry.set_active(phase != "setup");
            let force = post_json(
                &router,
                "/api/v1/session/force-stop",
                &cookie,
                json!({"target": "session", "id": id}),
            )
            .await;
            if role == Role::Admin {
                assert_eq!(force.status(), StatusCode::NO_CONTENT, "{phase}");
                assert!(session::open(&pool).await.unwrap().is_none());
                assert!(!foundry.is_active());
                let reason: String =
                    sqlx::query_scalar("SELECT end_reason FROM game_session WHERE id = $1")
                        .bind(id)
                        .fetch_one(&pool)
                        .await
                        .unwrap();
                assert_eq!(reason, "admin_force_cancel");
                let audit: (String, String, Value) = sqlx::query_as(
                    "SELECT subject, outcome, details FROM audit_log WHERE action = 'session.force_stop' AND details->>'sessionId' = $1",
                )
                .bind(id.to_string())
                .fetch_one(&pool)
                .await
                .unwrap();
                assert_eq!(audit.0, "caller");
                assert_eq!(audit.1, "ok");
                assert_eq!(audit.2["priorPhase"], phase);
                assert_eq!(audit.2["worldId"], "fixture");
            } else {
                assert_eq!(force.status(), StatusCode::FORBIDDEN);
                assert_eq!(session::open(&pool).await.unwrap().unwrap().id, id);
            }
            foundry.set_active(false);
            remove(&pool, id).await;
        }

        foundry.set_active(true);
        let response = post_json(
            &router,
            "/api/v1/session/force-stop",
            &cookie,
            json!({"target": "unmanaged"}),
        )
        .await;
        assert_eq!(
            response.status(),
            if role == Role::Admin {
                StatusCode::NO_CONTENT
            } else {
                StatusCode::FORBIDDEN
            }
        );
        assert_eq!(foundry.is_active(), role != Role::Admin);
        foundry.set_active(false);
    }

    let admin_cookie = seed_session_cookie(&pool, "caller", Role::Admin, "platform").await;
    let issuer = state.console.foundry_url.as_deref().unwrap();
    let id = seed(&pool, "other", "ending").await;
    foundry.set_active(true);
    for (systemctl, refuse_shutdown, expected) in [
        (None, false, StatusCode::SERVICE_UNAVAILABLE),
        (Some("false"), false, StatusCode::BAD_GATEWAY),
        // `true` exits 0 while Foundry remains active: post-restart idle check must fail closed.
        (Some("true"), true, StatusCode::BAD_GATEWAY),
    ] {
        foundry
            .refuse_shutdown
            .store(refuse_shutdown, Ordering::SeqCst);
        let failing_state = AppState {
            lease: session::Lease::test_config(issuer, work.join("fixture-password"), systemctl),
            ..state.clone()
        };
        let failing_router = app(failing_state, Router::new());
        let response = post_json(
            &failing_router,
            "/api/v1/session/force-stop",
            &admin_cookie,
            json!({"target": "session", "id": id}),
        )
        .await;
        assert_eq!(response.status(), expected);
        assert_eq!(session::open(&pool).await.unwrap().unwrap().id, id);
        foundry.set_active(true);
    }
    foundry.refuse_shutdown.store(false, Ordering::SeqCst);
    let outcomes: Vec<String> = sqlx::query_scalar(
        "SELECT outcome FROM audit_log WHERE action = 'session.force_stop' AND details->>'sessionId' = $1 ORDER BY id",
    )
    .bind(id.to_string())
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        outcomes,
        [
            "lease_not_configured",
            "foundry_unavailable",
            "foundry_unavailable",
        ]
    );
    remove(&pool, id).await;

    // Unmanaged world refuses graceful shutdown -> restart fallback clears it and audits shutdownFailed.
    foundry.set_active(true);
    foundry.refuse_shutdown.store(true, Ordering::SeqCst);
    let response = post_json(
        &router,
        "/api/v1/session/force-stop",
        &admin_cookie,
        json!({"target": "unmanaged"}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(!foundry.is_active());
    let audit: (String, String, Value) = sqlx::query_as(
        "SELECT subject, outcome, details FROM audit_log WHERE action = 'session.force_stop' AND details->>'sessionId' IS NULL ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((audit.0.as_str(), audit.1.as_str()), ("caller", "ok"));
    assert_eq!(audit.2["worldId"], "fixture");
    assert_eq!(audit.2["shutdownFailed"], true);

    // Unmanaged world whose restart exits 0 without clearing Foundry must fail closed.
    foundry.set_active(true);
    let noop_state = AppState {
        lease: session::Lease::test_config(issuer, work.join("fixture-password"), Some("true")),
        ..state.clone()
    };
    let noop_router = app(noop_state, Router::new());
    let response = post_json(
        &noop_router,
        "/api/v1/session/force-stop",
        &admin_cookie,
        json!({"target": "unmanaged"}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert!(foundry.is_active());
    foundry.set_active(false);
    foundry.refuse_shutdown.store(false, Ordering::SeqCst);

    // Stale or mismatched session ID returns 409 and never restarts Foundry.
    let open_id = seed(&pool, "other", "running").await;
    let restarts_before = foundry.restart_count();
    let stale = post_json(
        &router,
        "/api/v1/session/force-stop",
        &admin_cookie,
        json!({"target": "session", "id": Uuid::new_v4()}),
    )
    .await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    assert_eq!(foundry.restart_count(), restarts_before);
    assert_eq!(session::open(&pool).await.unwrap().unwrap().id, open_id);

    // Missing `active` field (`200 {}`) never counts as proof that Foundry is idle.
    foundry.status_mode.store(1, Ordering::SeqCst);
    let err = session::force_stop_with_budget(
        &pool,
        &state.lease,
        state.driver.as_ref(),
        "caller",
        Role::Admin,
        ForceStop::Session { id: open_id },
        Duration::from_millis(200),
    )
    .await;
    assert!(matches!(err, Err(session::LeaseError::Foundry)));
    assert_eq!(foundry.restart_count(), restarts_before + 1);
    let still_open = session::open(&pool).await.unwrap().unwrap();
    assert_eq!(still_open.id, open_id);
    assert_eq!(still_open.phase, SessionPhase::Ending);
    session::reconcile_step(&pool, &state.lease).await;
    assert_eq!(session::open(&pool).await.unwrap().unwrap().id, open_id);
    foundry.status_mode.store(0, Ordering::SeqCst);
    remove(&pool, open_id).await;

    // Slow Foundry startup after restart retains `ending` and closes on the next
    // explicit idle observation with exactly one restart, even without an admin key.
    let slow_id = seed(&pool, "other", "running").await;
    let no_key_lease = session::Lease::test_config(
        issuer,
        work.join("missing-password"),
        Some(_restart_path.as_str()),
    );
    let restarts_before = foundry.restart_count();
    foundry.status_mode.store(2, Ordering::SeqCst);
    let err = session::force_stop_with_budget(
        &pool,
        &no_key_lease,
        state.driver.as_ref(),
        "caller",
        Role::Admin,
        ForceStop::Session { id: slow_id },
        Duration::from_millis(200),
    )
    .await;
    assert!(matches!(err, Err(session::LeaseError::Foundry)));
    assert_eq!(foundry.restart_count(), restarts_before + 1);
    let ending = session::open(&pool).await.unwrap().unwrap();
    assert_eq!(ending.id, slow_id);
    assert_eq!(ending.phase, SessionPhase::Ending);
    foundry.status_mode.store(0, Ordering::SeqCst);
    session::reconcile_step(&pool, &no_key_lease).await;
    assert!(session::open(&pool).await.unwrap().is_none());
    assert_eq!(foundry.restart_count(), restarts_before + 1);
    remove(&pool, slow_id).await;

    // Timeout followed by a relaunched active world must invalidate the prior restart
    // marker: shutdown -> idle restarts Foundry again -> only the following idle closes.
    let relaunch_id = seed(&pool, "other", "running").await;
    let restarts_before = foundry.restart_count();
    foundry.status_mode.store(2, Ordering::SeqCst);
    let err = session::force_stop_with_budget(
        &pool,
        &state.lease,
        state.driver.as_ref(),
        "caller",
        Role::Admin,
        ForceStop::Session { id: relaunch_id },
        Duration::from_millis(200),
    )
    .await;
    assert!(matches!(err, Err(session::LeaseError::Foundry)));
    assert_eq!(foundry.restart_count(), restarts_before + 1);
    // Foundry comes back with a relaunched active world after the timeout.
    foundry.set_active(true);
    foundry.status_mode.store(0, Ordering::SeqCst);
    // Poll 1: clears prior restart marker and shuts down the active world.
    session::reconcile_step(&pool, &state.lease).await;
    assert!(!foundry.is_active());
    assert_eq!(session::open(&pool).await.unwrap().unwrap().id, relaunch_id);
    assert_eq!(foundry.restart_count(), restarts_before + 1);
    // Poll 2: Foundry is now idle, but the prior marker was cleared so it must restart again.
    session::reconcile_step(&pool, &state.lease).await;
    assert_eq!(session::open(&pool).await.unwrap().unwrap().id, relaunch_id);
    assert_eq!(foundry.restart_count(), restarts_before + 2);
    // Poll 3: second idle poll after the fresh restart closes the lease.
    session::reconcile_step(&pool, &state.lease).await;
    assert!(session::open(&pool).await.unwrap().is_none());
    assert_eq!(foundry.restart_count(), restarts_before + 2);
    remove(&pool, relaunch_id).await;

    // A force-stop retry observing a relaunched active world must invalidate the
    // prior timeout's restart marker even when shutdown succeeds and restart fails.
    let retry_id = seed(&pool, "other", "running").await;
    let restarts_before = foundry.restart_count();
    foundry.status_mode.store(2, Ordering::SeqCst);
    let err = session::force_stop_with_budget(
        &pool,
        &state.lease,
        state.driver.as_ref(),
        "caller",
        Role::Admin,
        ForceStop::Session { id: retry_id },
        Duration::from_millis(200),
    )
    .await;
    assert!(matches!(err, Err(session::LeaseError::Foundry)));
    assert_eq!(foundry.restart_count(), restarts_before + 1);
    foundry.set_active(true);
    foundry.status_mode.store(0, Ordering::SeqCst);
    foundry.set_fail_restart(true);
    let retry_err = session::force_stop_with_budget(
        &pool,
        &state.lease,
        state.driver.as_ref(),
        "caller",
        Role::Admin,
        ForceStop::Session { id: retry_id },
        Duration::from_millis(200),
    )
    .await;
    assert!(matches!(retry_err, Err(session::LeaseError::Foundry)));
    // Graceful shutdown succeeded, restart failed: Foundry is idle, but the prior
    // restart marker was cleared so the next idle poll must not close the lease.
    assert!(!foundry.is_active());
    session::reconcile_step(&pool, &state.lease).await;
    assert_eq!(session::open(&pool).await.unwrap().unwrap().id, retry_id);
    assert_eq!(foundry.restart_count(), restarts_before + 1);
    foundry.set_fail_restart(false);
    // Once restart works again, one idle poll restarts and the next closes the lease.
    session::reconcile_step(&pool, &state.lease).await;
    assert_eq!(session::open(&pool).await.unwrap().unwrap().id, retry_id);
    assert_eq!(foundry.restart_count(), restarts_before + 2);
    session::reconcile_step(&pool, &state.lease).await;
    assert!(session::open(&pool).await.unwrap().is_none());
    assert_eq!(foundry.restart_count(), restarts_before + 2);
    remove(&pool, retry_id).await;

    // A retry that sees pre-restart Unreachable, then PostRestart::Active, followed by
    // an audit/commit failure must still invalidate the prior timeout's restart marker.
    let audit_fail_id = seed(&pool, "other", "running").await;
    let restarts_before = foundry.restart_count();
    foundry.status_mode.store(2, Ordering::SeqCst);
    let err = session::force_stop_with_budget(
        &pool,
        &state.lease,
        state.driver.as_ref(),
        "caller",
        Role::Admin,
        ForceStop::Session { id: audit_fail_id },
        Duration::from_millis(200),
    )
    .await;
    assert!(matches!(err, Err(session::LeaseError::Foundry)));
    assert_eq!(foundry.restart_count(), restarts_before + 1);
    sqlx::query(
        "CREATE OR REPLACE FUNCTION fail_audit_insert() RETURNS trigger AS $$
         BEGIN RAISE EXCEPTION 'forced audit failure'; END;
         $$ LANGUAGE plpgsql",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER fail_audit_insert BEFORE INSERT ON audit_log
         FOR EACH ROW EXECUTE FUNCTION fail_audit_insert()",
    )
    .execute(&pool)
    .await
    .unwrap();
    foundry.status_mode.store(3, Ordering::SeqCst);
    foundry.set_relaunch_on_restart(true);
    let err = session::force_stop_with_budget(
        &pool,
        &state.lease,
        state.driver.as_ref(),
        "caller",
        Role::Admin,
        ForceStop::Session { id: audit_fail_id },
        Duration::from_millis(200),
    )
    .await;
    assert!(matches!(err, Err(session::LeaseError::Database(_))));
    assert_eq!(foundry.restart_count(), restarts_before + 2);
    foundry.set_relaunch_on_restart(false);
    sqlx::query("DROP TRIGGER fail_audit_insert ON audit_log")
        .execute(&pool)
        .await
        .unwrap();
    // World goes idle before reconciliation: the cleared marker forces a fresh restart
    // instead of closing the lease with the stale marker.
    foundry.set_active(false);
    session::reconcile_step(&pool, &state.lease).await;
    assert_eq!(
        session::open(&pool).await.unwrap().unwrap().id,
        audit_fail_id
    );
    assert_eq!(foundry.restart_count(), restarts_before + 3);
    session::reconcile_step(&pool, &state.lease).await;
    assert!(session::open(&pool).await.unwrap().is_none());
    assert_eq!(foundry.restart_count(), restarts_before + 3);
    remove(&pool, audit_fail_id).await;

    pool.close().await;
    pg.kill().await.unwrap();
    std::fs::remove_dir_all(work).unwrap();
}

#[tokio::test]
async fn admin_can_join_ongoing_session_as_player_or_gm() {
    use crate::adoption::{GM_ROLE, PLAYER_ROLE};
    use crate::driver::{AccountOp, WorldSnapshot};

    struct NamedWorldDriver(Arc<FakeDriver>);

    impl FoundryDriver for NamedWorldDriver {
        fn snapshot(&self) -> WorldSnapshot {
            WorldSnapshot {
                id: Some("fixture".into()),
                ..self.0.snapshot()
            }
        }

        fn call(
            &self,
            op: WorldOp,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<Value, WorldError>> + Send + '_>,
        > {
            self.0.call(op)
        }

        fn account(
            &self,
            op: AccountOp,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<Value, WorldError>> + Send + '_>,
        > {
            self.0.account(op)
        }
    }

    let Some((work, mut pg, mut state, _, _)) = fixture().await else {
        return;
    };
    let fake = Arc::new(FakeDriver::new(WorldState::Ready));
    state.driver = Arc::new(NamedWorldDriver(fake.clone()));
    let secret = work.join("password-secret");
    std::fs::write(&secret, "fixture-hmac-secret").unwrap();
    // SAFETY: only this test and the ignored live acceptance test read this var.
    unsafe { std::env::set_var("FOUNDRY_CIRCLE_PASSWORD_SECRET_FILE", &secret) };

    let pool = state.database.pool().await.unwrap();
    let gm_cookie = seed_session_cookie(&pool, "holder-gm", Role::Gm, "play").await;
    let admin_cookie = seed_session_cookie(&pool, "admin-user", Role::Admin, "play").await;
    let other_gm_cookie = seed_session_cookie(&pool, "other-gm", Role::Gm, "play").await;
    let player_cookie = seed_session_cookie(&pool, "player-user", Role::Player, "play").await;
    let id = seed(&pool, "holder-gm", "running").await;
    sqlx::query("INSERT INTO adopted_worlds (world_id, api_user_id) VALUES ('fixture', 'api01')")
        .execute(&pool)
        .await
        .unwrap();
    let router = app(state.clone(), Router::new());

    let get_enter = |path: &str, cookie: &str| {
        let request = Request::get(path)
            .header(
                header::COOKIE,
                format!("{}={cookie}", auth::PLAY_SESSION_COOKIE),
            )
            .body(Body::empty())
            .unwrap();
        router.clone().oneshot(request)
    };

    let last_ensure_role = |fake: &FakeDriver| {
        fake.accounts()
            .into_iter()
            .rev()
            .find_map(|op| match op {
                AccountOp::EnsureUser { role, .. } => Some(role),
                _ => None,
            })
            .expect("EnsureUser recorded")
    };

    // Holder enters as GM.
    let holder_res = get_enter("/_circle/enter", &gm_cookie).await.unwrap();
    assert_eq!(holder_res.status(), StatusCode::OK);
    assert_eq!(last_ensure_role(&fake), GM_ROLE);

    // Admin joining the standard link enters as a player (no spoilers by default).
    let admin_player = get_enter("/_circle/enter", &admin_cookie).await.unwrap();
    assert_eq!(admin_player.status(), StatusCode::OK);
    assert_eq!(last_ensure_role(&fake), PLAYER_ROLE);

    // Admin joining with ?as=gm enters as GM without transferring lease ownership.
    let admin_gm = get_enter("/_circle/enter?as=gm", &admin_cookie)
        .await
        .unwrap();
    assert_eq!(admin_gm.status(), StatusCode::OK);
    assert_eq!(last_ensure_role(&fake), GM_ROLE);
    let open = session::open(&pool).await.unwrap().unwrap();
    assert_eq!(open.id, id);
    assert_eq!(open.holder, "holder-gm");
    let audit: Value = sqlx::query_scalar(
        "SELECT details FROM audit_log
          WHERE subject = 'admin-user' AND action = 'session.enter'
          ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(audit["role"], GM_ROLE);
    assert_eq!(audit["asAdmin"], true);

    // Non-admins requesting ?as=gm and any unknown ?as value fail closed.
    for (path, cookie) in [
        ("/_circle/enter?as=gm", other_gm_cookie.as_str()),
        ("/_circle/enter?as=gm", player_cookie.as_str()),
        ("/_circle/enter?as=bogus", admin_cookie.as_str()),
    ] {
        let before = fake.accounts().len();
        let denied = get_enter(path, cookie).await.unwrap();
        assert_eq!(denied.status(), StatusCode::SEE_OTHER, "{path}");
        assert!(
            denied.headers()[header::LOCATION]
                .to_str()
                .unwrap()
                .contains("reason=setup_only")
        );
        assert_eq!(fake.accounts().len(), before);
    }

    unsafe { std::env::remove_var("FOUNDRY_CIRCLE_PASSWORD_SECRET_FILE") };
    pool.close().await;
    pg.kill().await.unwrap();
    std::fs::remove_dir_all(work).unwrap();
}
