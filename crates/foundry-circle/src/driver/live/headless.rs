//! Loopback boot contract, not a licensed world. Exercise the real PIXI asset
//! loader shipped with 14.367 before exposing the fields read by GAME_STATE.
use super::*;
use axum::{
    Router,
    http::StatusCode,
    response::{Html, Redirect},
    routing::get,
};
use tokio::net::TcpListener;
use tower_http::services::ServeFile;

const GAME: &str = r#"<!doctype html>
<script>
    const seed = localStorage.getItem('core.noCanvas');
    const session = document.cookie.match(/(?:^|; )session=([^;]+)/)?.[1];
</script>
<script src="/scripts/pixi.min.js"></script>
<script>
    addEventListener('DOMContentLoaded', async () => {
        await PIXI.Assets.init({basePath: location.origin, preferences: {defaultAutoPlay: false}});
        if (seed !== 'true' || !session) throw new Error('missing pre-boot state');
        window.game = {
            ready: true, version: '14.367', user: {isGM: true, id: session},
            world: {id: 'headless'},
            settings: {get: (ns, key) => JSON.parse(localStorage.getItem(`${ns}.${key}`))}
        };
    });
</script>"#;

async fn fixture() -> DriverConfig {
    let pixi = env::var_os("FOUNDRY_TEST_PIXI").expect("path to pixi.js 7.4.3 dist/pixi.min.js");
    let app = Router::new()
        .route_service("/scripts/pixi.min.js", ServeFile::new(pixi))
        .route("/join", get(|| async { Html("<script>window.seed = localStorage.getItem('core.noCanvas')</script>") }))
        .route("/game", get(|| async { Html(GAME) }))
        .route("/exception", get(|| async { Html("<script>throw Error(document.cookie)</script>") }))
        .route("/console", get(|| async { Html("<script>console.error(document.cookie)</script>") }))
        .route("/stall", get(|| async { Html(r#"<iframe src="/denied"></iframe>
            <script>window.game = {user: {isGM: true}, settings: {get() {throw Error('not registered')}}}</script>"#) }))
        .route("/rejected", get(|| async {
            // Exercise a redirect that takes longer than the old one-second test budget.
            sleep(POLL_INTERVAL).await;
            Redirect::temporary("/join")
        }))
        .route("/auth", get(|| async { StatusCode::OK }))
        .route("/denied", get(|| async { StatusCode::UNAUTHORIZED }))
        .route("/forbidden", get(|| async { (StatusCode::FORBIDDEN, Html("Forbidden")) }))
        .route("/setup", get(|| async { StatusCode::OK }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    DriverConfig {
        base_url,
        api_user: "api".into(),
        foundry_version: "14.367".into(),
        system_id: None,
        system_version: None,
        chromium: env::var_os("FOUNDRY_CHROMIUM")
            .expect("system Chromium")
            .into(),
        profile_dir: env::temp_dir().join(Uuid::new_v4().to_string()),
    }
}

#[tokio::test]
#[ignore = "needs system Chromium and PIXI; run by the Linux package check"]
async fn entry_driver_serves_only_after_pixi_boot() {
    let config = fixture().await;
    let driver = LiveFoundryDriver::new();
    let (browser, handler, profile) = launch(&config).await.unwrap();
    let cookie = Uuid::new_v4().to_string();
    install_cookie(&browser, &config.base_url, &cookie)
        .await
        .unwrap();
    let result = tokio::select! {
        result = session(&driver, &config, &browser, "headless") => result,
        () = async {
            while driver.world_state() != WorldState::Ready {
                sleep(Duration::from_millis(25)).await;
            }
        } => Ok(()),
    };
    close_browser(browser, handler, profile).await;
    std::fs::remove_dir(&config.profile_dir).unwrap();
    result.unwrap();
    let snapshot = driver.snapshot();
    assert_eq!(snapshot.id.as_deref(), Some("headless"));
    assert!(snapshot.is_gm && snapshot.epoch > 0);
}

#[tokio::test]
#[ignore = "needs system Chromium and PIXI; run by the Linux package check"]
async fn adoption_seeds_join_bootstrap_gm_and_api_user() {
    let config = fixture().await;
    let bootstrap = Uuid::new_v4().to_string();
    let api = Uuid::new_v4().to_string();
    let page = DriverPage::open(&config, &bootstrap).await.unwrap();
    assert_eq!(
        evaluate::<String>(&page.page, "window.seed").await.unwrap(),
        "true"
    );
    for cookie in [&bootstrap, &api] {
        // Force each document to prove it was seeded, not just the first one.
        page.page.evaluate("localStorage.clear()").await.unwrap();
        page.goto_game(&config, cookie).await.unwrap();
        assert_eq!(
            &evaluate::<String>(&page.page, "game.user.id")
                .await
                .unwrap(),
            cookie
        );
    }
    page.page.evaluate("localStorage.clear()").await.unwrap();
    let reloaded = wait_for_game(&page.page, &config, page.page.reload(), SESSION_TIMEOUT)
        .await
        .unwrap();
    assert!(reloaded.ready && reloaded.no_canvas);
    page.close().await;
    std::fs::remove_dir(&config.profile_dir).unwrap();
}

#[tokio::test]
#[ignore = "needs system Chromium and PIXI; run by the Linux package check"]
async fn startup_faults_keep_the_handoff_but_rejections_do_not() {
    let config = fixture().await;
    let driver = LiveFoundryDriver::new();
    let handoff = DriverSession {
        world: "headless".into(),
        cookie: Uuid::new_v4().to_string(),
    };
    let page = DriverPage::open(&config, &handoff.cookie).await.unwrap();
    for (route, expected) in [
        ("exception", Failure::Readiness("uncaught exception")),
        ("console", Failure::Readiness("console error")),
        ("stall", Failure::ReadinessTimeout),
        ("rejected", Failure::Authentication),
        ("auth", Failure::Authentication),
        ("denied", Failure::Authentication),
        ("forbidden", Failure::Authentication),
        ("setup", Failure::WorldStopped),
    ] {
        driver
            .set_session(&handoff.world, handoff.cookie.clone())
            .await;
        // Only the deliberately unready pages must run to their deadline.
        // Redirects and HTTP rejections need the full production navigation budget.
        let timeout = match expected {
            Failure::Readiness(_) | Failure::ReadinessTimeout => POLL_INTERVAL * 2,
            _ => SESSION_TIMEOUT,
        };
        let url = format!("{}/{route}", config.base_url);
        let nav = page.page.goto(&url);
        let failure = wait_for_game(&page.page, &config, nav, timeout)
            .await
            .unwrap_err();
        assert_eq!(failure, expected, "{route}");
        if failure == Failure::ReadinessTimeout {
            // A navigation timeout before the stalled document loaded is not a pass.
            assert_eq!(page.page.url().await.unwrap().as_ref(), Some(&url));
        }
        if failure != Failure::WorldStopped {
            driver.session_failed(&handoff, failure).await;
            assert_eq!(
                driver.session_world().await.is_some(),
                expected != Failure::Authentication
            );
            assert!(
                !driver
                    .snapshot()
                    .last_driver_error
                    .unwrap()
                    .contains(&handoff.cookie)
            );
        }
    }
    page.close().await;
    std::fs::remove_dir(&config.profile_dir).unwrap();
}
