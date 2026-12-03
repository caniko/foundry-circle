#[cfg(all(feature = "web", target_arch = "wasm32"))]
#[wasm_bindgen::prelude::wasm_bindgen]
unsafe extern "C" {}

#[cfg(not(feature = "server"))]
fn main() {
    dioxus::launch(foundry_circle::App);
}

#[cfg(feature = "server")]
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use foundry_circle::driver::{DriverConfig, LiveFoundryDriver};
    use foundry_circle::http::{AppState, ConsoleLinks, DatabaseState, assets, auth};

    tracing_subscriber::fmt::init();

    let oidc = auth::from_env().await.map_err(|error| {
        tracing::error!(%error, "Foundry Circle Rauthy configuration is invalid");
        error
    })?;

    let database = DatabaseState::new();
    database.supervise(
        std::env::var("DATABASE_URL").ok(),
        std::env::var("DATABASE_URL_FILE").ok().map(Into::into),
    );
    let driver_config = DriverConfig::from_env()?;
    let console = ConsoleLinks::from_env(&driver_config.base_url);
    let lease = foundry_circle::http::session::Lease::from_env(&driver_config.base_url);
    let driver = LiveFoundryDriver::start(driver_config.clone());

    let public = std::env::var_os("DIOXUS_PUBLIC_PATH")
        .map(std::path::PathBuf::from)
        .unwrap_or(std::env::current_exe()?.with_file_name("public"));
    let pages = pages(&public);

    let app_state = AppState {
        driver: driver.clone(),
        database,
        auth: Some(oidc),
        console,
        lease: lease.clone(),
        assets: assets::AssetConfig::from_env(),
    };
    foundry_circle::http::session::spawn_reconciler(
        app_state.database.clone(),
        lease,
        driver,
        driver_config,
    );
    let app = foundry_circle::http::app(app_state, pages);

    let bind =
        std::env::var("FOUNDRY_CIRCLE_BIND").unwrap_or_else(|_| "127.0.0.1:8032".to_string());
    let listener = tokio::net::TcpListener::bind(&bind).await?;
    tracing::info!(bind = %listener.local_addr()?, "foundry-circle listening");
    axum::serve(listener, app.into_make_service()).await?;
    Ok(())
}

#[cfg(feature = "server")]
fn pages(public: &std::path::Path) -> axum::Router {
    use axum::{Router, routing::get};
    use dioxus::server::{DioxusRouterExt, FullstackState, ServeConfig};
    use tower_http::services::ServeDir;

    Router::<FullstackState>::new()
        .register_server_functions()
        .nest_service("/api/assets", ServeDir::new(public.join("assets")))
        .fallback(get(render_console))
        .with_state(FullstackState::new(ServeConfig::new(), foundry_circle::App))
}

#[cfg(feature = "server")]
async fn render_console(
    state: axum::extract::State<dioxus::server::FullstackState>,
    mut request: axum::extract::Request,
) -> axum::response::Response {
    // Plain Cargo builds have no dx base path for the SSR renderer to strip.
    if dioxus::cli_config::base_path().is_none()
        && let Some(path) = request.uri().path_and_query()
        && let Some(path) = path.as_str().strip_prefix("/api/")
    {
        *request.uri_mut() = format!("/{path}").parse().expect("valid relative URI");
    }
    dioxus::server::FullstackState::render_handler(state, request).await
}

#[cfg(all(test, feature = "server"))]
mod tests {
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use foundry_circle::http::{self, AppState};
    use tower::ServiceExt;

    #[tokio::test]
    async fn assets_and_console_routes_do_not_share_a_fallback() {
        let public = std::env::temp_dir().join(format!("fc-public-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(public.join("assets")).unwrap();
        let files = [
            ("test.css", "text/css"),
            ("test.js", "text/javascript"),
            ("test.wasm", "application/wasm"),
        ];
        for (file, _) in files {
            std::fs::write(public.join("assets").join(file), file).unwrap();
        }
        let app = http::app(AppState::unconfigured(), super::pages(&public));
        let fetch = |path: String| {
            app.clone()
                .oneshot(Request::get(path).body(Body::empty()).unwrap())
        };
        for (file, content_type) in files {
            let response = fetch(format!("/api/assets/{file}")).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()[header::CONTENT_TYPE], content_type);
            assert_eq!(to_bytes(response.into_body(), 100).await.unwrap(), file);
        }
        std::fs::remove_file(public.join("assets/test.css")).unwrap();
        std::fs::remove_file(public.join("assets/test.js")).unwrap();
        std::fs::remove_file(public.join("assets/test.wasm")).unwrap();
        std::fs::remove_dir(public.join("assets")).unwrap();
        std::fs::remove_dir(public).unwrap();
        let missing = fetch("/api/assets/missing.css".into()).await.unwrap();
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        assert!(!missing.headers().contains_key(header::CONTENT_TYPE));
        for (path, text) in [
            ("/api/console", "Sign in to play"),
            ("/api/console/characters", "Sign in to build a character"),
            ("/api/console/characters/test", "Draft not found"),
        ] {
            let response = fetch(path.into()).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            let body = to_bytes(response.into_body(), 128 * 1024).await.unwrap();
            let html = std::str::from_utf8(&body).unwrap();
            assert!(html.contains(text), "{path}: missing {text}");
            assert!(html.contains(".tartan-button:disabled"));
        }
    }
}
