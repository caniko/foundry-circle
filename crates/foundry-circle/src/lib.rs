//! Foundry Circle's initial application boundary.
//!
//! The public API is intentionally small while the live Foundry contract is
//! being certified.  Foundry remains the authority for world documents; this
//! crate owns transport, readiness, authorization, and the typed driver seam.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use tartan_ui_core::{Feedback, FeedbackKind, Metric};
use tartan_ui_dioxus::{DashboardHeader, FeedbackBanner, MetricStrip};
use theme_broker::{Mode, role, stylesheet};

#[cfg(all(test, feature = "server"))]
mod acceptance;

#[cfg(feature = "server")]
pub mod adoption;

#[cfg(feature = "server")]
pub mod http;

pub mod builder;

mod builder_ui;

pub mod driver;

use builder_ui::{BuilderPage, CharactersPage};

/// What the signed-in account may do in the console.  Resolved from the OIDC
/// groups claim: admin outranks GM, and any other access-group member plays.
#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    Admin,
    Gm,
    Player,
}

/// Foundry's public `GET /api/status` payload; every field is optional
/// because the shape varies with the Foundry version and world state.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct GameStatus {
    pub active: bool,
    pub version: Option<String>,
    pub world: Option<String>,
    pub system: Option<String>,
    pub system_version: Option<String>,
    pub users: Option<u64>,
    pub users_active: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub enum LiveGame {
    Live(GameStatus),
    /// Foundry answered but no world is launched.
    None,
    /// Foundry did not answer within the poll timeout.
    Unreachable,
}

impl LiveGame {
    pub fn from_status(status: GameStatus) -> Self {
        if status.active {
            Self::Live(status)
        } else {
            Self::None
        }
    }
}

/// Where the one open session lease stands.
#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SessionPhase {
    Setup,
    Running,
    Ending,
}

impl SessionPhase {
    /// The database spelling; the CHECK constraint uses the same three values.
    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "setup" => Some(Self::Setup),
            "running" => Some(Self::Running),
            "ending" => Some(Self::Ending),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct SessionHolder {
    /// Display name, never the OIDC subject.
    pub name: String,
}

/// One principal with live sessions, as the admin's revocation list shows
/// them. Identity only: a session token never leaves the database.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SessionUser {
    /// The OIDC subject the revoke call names; not rendered.
    pub subject: String,
    pub name: String,
    pub email: Option<String>,
    /// The hosts holding a session: `platform`, `play`.
    pub kinds: Vec<String>,
}

/// One open lease, as the JSON API and the lobby report it.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SessionView {
    pub id: String,
    pub phase: SessionPhase,
    pub holder: SessionHolder,
    pub world_id: Option<String>,
    pub started_at: String,
    pub is_holder: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct ConsoleData {
    pub name: String,
    pub email: Option<String>,
    pub role: Role,
    pub game: LiveGame,
    /// `<playBaseUrl>/_circle/enter`, when configured.
    pub join_url: Option<String>,
    /// `<playBaseUrl>/_circle/enter?as=gm` for an admin joining another GM's
    /// adopted running session with GM privileges.
    #[serde(default)]
    pub gm_join_url: Option<String>,
    /// `<playBaseUrl>/_circle/setup` for operators of a lease in `setup`.
    pub play_setup_url: Option<String>,
    pub world_state: driver::WorldState,
    pub database: bool,
    /// The open session lease, if one is held.
    pub session: Option<SessionView>,
    /// A GM or admin may open the one session now.
    pub can_start_session: bool,
    /// A world runs with no lease; starting is refused until it stops.
    pub unmanaged_world: bool,
    /// The running world has not been adopted yet, so only the holder and
    /// admins can reach Foundry.
    pub adoption_pending: bool,
    /// Admins only: principals with live sessions, each revocable (D5).
    pub session_users: Vec<SessionUser>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub enum ConsoleView {
    SignedOut,
    /// Authenticated but not in the access group.
    Denied {
        name: String,
    },
    Console(Box<ConsoleData>),
}

#[server]
async fn console_view() -> Result<ConsoleView, ServerFnError> {
    Ok(http::console_view().await)
}

/// The lobby buttons run the same lease operations as the JSON routes; the
/// optional code is what the card shows when the action is refused.
#[server]
async fn start_session() -> Result<Option<String>, ServerFnError> {
    Ok(http::console_start().await)
}

#[server]
async fn return_to_setup(id: String) -> Result<Option<String>, ServerFnError> {
    Ok(http::console_setup(&id).await)
}

#[server]
async fn end_session(id: String) -> Result<Option<String>, ServerFnError> {
    Ok(http::console_stop(&id).await)
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "target", rename_all = "snake_case")]
pub(crate) enum ForceStop<Id = String> {
    Session { id: Id },
    Unmanaged,
}

#[server]
async fn console_force_stop(target: ForceStop) -> Result<Option<String>, ServerFnError> {
    Ok(http::console_force_stop(target).await)
}

/// Admin-only: revoke every session a principal holds on both hosts (D5).
#[server]
async fn revoke_sessions(subject: String) -> Result<Option<String>, ServerFnError> {
    Ok(http::console_revoke(&subject).await)
}

#[cfg(any(
    all(feature = "web", target_arch = "wasm32"),
    all(test, feature = "server")
))]
fn clear_web_base_path_server_url() {
    // Dioxus 0.8's `launch()` sets the fullstack server URL to `"/<base_path>"`
    // (`"/api"`), which makes `ClientRequest::fetch_inner` panic on
    // `Url::parse("/api/api/...")` and would double-prefix routes the server
    // registers at `/api/*`. Clear it once before any server function runs.
    dioxus::fullstack::set_server_url("");
}

/// Dioxus console root.  The server resolves the caller's role and the live
/// game; this only renders what it was told, so nothing here is authorization.
#[component]
pub fn App() -> Element {
    #[cfg(all(feature = "web", target_arch = "wasm32"))]
    use_hook(clear_web_base_path_server_url);
    rsx! {
        Router::<Route> {}
    }
}

pub(crate) use routes::Route;

/// The console's pages; anything else renders the lobby, as every path did
/// before the router existed.
mod routes {
    // The pinned dioxus-router derive emits a diverging match arm; the allow is
    // scoped to its expansion so the rest of the crate keeps the lint.
    #![allow(unreachable_code)]

    use super::*;

    #[derive(Clone, Debug, PartialEq, Routable)]
    pub(crate) enum Route {
        #[route("/console", LobbyPage)]
        Lobby {},
        #[route("/console/characters", CharactersPage)]
        Characters {},
        #[route("/console/characters/:id", BuilderPage)]
        Builder { id: String },
        #[route("/:..segments", FallbackPage)]
        Fallback { segments: Vec<String> },
    }
}

/// The lobby as a route: it needs the server view before it can render.
#[component]
fn LobbyPage() -> Element {
    let view = use_server_future(console_view)?;
    let refresh = EventHandler::new(move |()| {
        // A copy of the resource: restarting reloads the server view.
        let mut view = view;
        view.restart();
    });
    let view = match &*view.read() {
        Some(Ok(view)) => view.clone(),
        _ => return rsx! { LoadError { characters: false } },
    };
    rsx! {
        Lobby { view, refresh }
    }
}

/// Any other path is still the lobby.
#[component]
fn FallbackPage(segments: Vec<String>) -> Element {
    let _ = segments;
    rsx! {
        LobbyPage {}
    }
}

/// Canonical Blackbox dark Orange accent, read from the theme broker's generated
/// snapshot so this repository never copies palette values.
fn orange() -> &'static str {
    role(Mode::Dark, "syntax", "constant")
        .expect("theme-broker Blackbox dark must expose syntax.constant")
}

/// The readable broker state for the admin strip.
fn broker_label(state: driver::WorldState) -> &'static str {
    match state {
        driver::WorldState::Starting => "Starting",
        driver::WorldState::WorldStopped => "World stopped",
        driver::WorldState::Ready => "Ready",
        driver::WorldState::Error => "Error",
    }
}

/// Layout and theme-broker aliases for the console and character builder.
pub const STYLES: &str = include_str!("../console/console.css");

/// Pure lobby rendering. `LobbyPage` resolves the server view and delegates
/// here so every view is renderable without a server.
#[component]
fn Lobby(view: ConsoleView, refresh: EventHandler<()>) -> Element {
    let account = match &view {
        ConsoleView::SignedOut => None,
        ConsoleView::Denied { name } => Some(name.clone()),
        ConsoleView::Console(data) => Some(data.name.clone()),
    };
    let signed_in = account.is_some();
    let content = match view {
        ConsoleView::SignedOut => rsx! { SignIn { characters: false } },
        ConsoleView::Denied { name } => rsx! { AccessDenied { name } },
        ConsoleView::Console(data) => {
            let role = data.role;
            let heading = match role {
                Role::Admin => "Admin console",
                Role::Gm => "GM lobby",
                Role::Player => "Player lobby",
            };
            // The play host redirects entry back here unless the lease is
            // running and the world has been adopted, even for the holder.
            let running = data
                .session
                .as_ref()
                .is_some_and(|s| s.phase == SessionPhase::Running);
            let join = running && !data.adoption_pending;
            let game = game_card(&data, running, join);
            let mut data = *data;
            let users = std::mem::take(&mut data.session_users);
            let invite = if role != Role::Player && join {
                data.join_url.take()
            } else {
                None
            };
            rsx! {
                document::Meta { http_equiv: "refresh", content: "60" }
                div { class: "lobby-heading",
                    h1 { "{heading}" }
                    button {
                        class: "tartan-button secondary", r#type: "button",
                        onclick: move |_| refresh.call(()),
                        "Refresh"
                    }
                }
                if role == Role::Admin {
                    MetricStrip {
                        metrics: vec![
                            Metric { label: "Broker state".into(), value: broker_label(data.world_state).into(), description: None },
                            Metric { label: "Database".into(), value: if data.database { "Ready" } else { "Down" }.into(), description: None },
                        ],
                    }
                }
                div { class: "lobby-table",
                    {game}
                    SessionCard { data, refresh }
                }
                if let Some(url) = invite {
                    InviteCard { url }
                }
                if role == Role::Admin && !users.is_empty() {
                    SessionsCard { users, refresh }
                }
            }
        }
    };
    rsx! {
        ConsoleShell { account, signed_in, characters: false, {content} }
    }
}

#[component]
fn SignIn(characters: bool) -> Element {
    let (heading, description, href) = if characters {
        (
            "Sign in to build a character",
            "Start a character, continue a draft or send it to your GM for review.",
            "/api/auth/login?return_to=/api/console/characters",
        )
    } else {
        (
            "Sign in to play",
            "Join your group’s Foundry VTT session or work on your character between games.",
            "/api/auth/login",
        )
    };
    rsx! {
        section { class: "welcome",
            div { class: "welcome-copy",
                DashboardHeader {
                    eyebrow: (if characters { "Character builder" } else { "Game lobby" }).to_owned(),
                    heading: heading.to_owned(),
                    description: description.to_owned(),
                }
                a { class: "tartan-button", href,
                    "Sign in with Rauthy"
                    svg { view_box: "0 0 24 24", width: "20", height: "20", fill: "none", stroke: "currentColor", stroke_width: "2", "aria-hidden": "true",
                        path { d: "M4 12h16m-7-7 7 7-7 7" }
                    }
                }
            }
            // Static, local artwork only. Inline SVG inherits the broker palette.
            div { class: "citadel", aria_hidden: "true", dangerous_inner_html: include_str!("../console/citadel.svg") }
        }
    }
}

#[component]
fn AccessDenied(name: String) -> Element {
    rsx! {
        h1 { "Access not provisioned" }
        FeedbackBanner {
            feedback: Feedback {
                kind: FeedbackKind::Error,
                message: format!("Signed in as {name}, but this account has no Foundry Circle access."),
            },
        }
        p { "Ask your GM to add you to the foundry-circle-users group, then sign in again." }
    }
}

#[component]
fn LoadError(characters: bool) -> Element {
    rsx! {
        ConsoleShell { characters, signed_in: false,
            h1 { "Could not load this page" }
            p { role: "alert", "Check your connection and try again." }
            a { class: "tartan-button", href: "", "Try again" }
        }
    }
}

/// Character views know membership but do not carry the account name.
#[component]
fn ConsoleShell(
    characters: bool,
    signed_in: bool,
    account: Option<String>,
    children: Element,
) -> Element {
    let accent = orange();
    let title = if characters { "Characters" } else { "Lobby" };
    rsx! {
        document::Title { "{title} · Foundry Circle" }
        document::Stylesheet { href: tartan_ui_dioxus::SHARED_STYLES }
        document::Style { {stylesheet()} }
        document::Style { {STYLES} }
        div { class: "lobby", "data-theme": "dark", style: "--lobby-orange: {accent}",
            a { class: "lobby-skip", href: "#main", "Skip to content" }
            header { class: "lobby-header",
                div { class: "lobby-header__inner",
                    a { class: "lobby-brand", href: "/api/console",
                        svg { view_box: "0 0 36 36", width: "36", height: "36", "aria-hidden": "true", fill: "none", stroke: "currentColor", stroke_width: "1.5", stroke_linejoin: "round",
                            path { d: "m18 2 14 8v16l-14 8-14-8V10Zm0 0v7L4 10l5 14-5 2m28 0-5-2 5-14-14-1-9 15h18L18 9m-9 15 9 10 9-10" }
                        }
                        "Foundry Circle"
                    }
                    nav { aria_label: "Console",
                        a { href: "/api/console", aria_current: (!characters).then_some("page"), "Lobby" }
                        a { href: "/api/console/characters", aria_current: characters.then_some("page"), "Characters" }
                    }
                    if signed_in {
                        div { class: "lobby-account",
                            if let Some(name) = account {
                                span { class: "lobby-account__name", {name} }
                            }
                            form { method: "post", action: "/api/auth/logout",
                                button { r#type: "submit", class: "tartan-button secondary", "Sign out" }
                            }
                        }
                    }
                }
            }
            main { id: "main", class: "lobby-main", tabindex: "-1", {children} }
        }
    }
}

fn game_card(data: &ConsoleData, running: bool, join: bool) -> Element {
    let content = match &data.game {
        LiveGame::Live(game) => rsx! {
            p { class: "game-status", "Live now" }
            h2 { {game.world.as_deref().unwrap_or("Untitled world")} }
            p { class: "tartan-muted",
                if let Some(system) = &game.system { "{system} " }
                if let Some(version) = &game.system_version { "{version} " }
                if let Some(version) = &game.version { "Foundry v{version}" }
            }
            div { class: "game-counts",
                if let Some(active) = game.users_active {
                    span { strong { "{active}" } " online now" }
                }
                if let Some(users) = game.users {
                    span { strong { "{users}" } " players" }
                }
            }
        },
        _ if running => rsx! {
            h2 { "Game in progress" }
            p { class: "tartan-muted", "World details are unavailable right now." }
        },
        LiveGame::Unreachable => rsx! {
            h2 { "Foundry isn’t responding" }
            p { class: "tartan-muted", "Refresh the lobby in a moment to check again." }
        },
        LiveGame::None => rsx! {
            h2 { "No game is live right now" }
            p { class: "tartan-muted",
                if data.role == Role::Player {
                    "The join link will appear here when your GM starts the game."
                } else {
                    "Launch a world from Setup to invite your players."
                }
            }
        },
    };
    rsx! {
        article { class: "tartan-card game",
            {content}
            if join {
                if let Some(url) = &data.join_url {
                    a { class: "tartan-button", href: "{url}", "Join game" }
                } else {
                    p { "No play link is configured. Contact the server admin." }
                }
            } else if data.adoption_pending {
                p { "Players can join once world setup is complete." }
            }
        }
    }
}

/// One lobby button press, mapped to the matching server function.
enum SessionCall {
    Start,
    Setup(String),
    Stop(String),
    ForceStop(ForceStop),
}

impl SessionCall {
    fn session_id(&self) -> Option<&str> {
        match self {
            Self::Setup(id) | Self::Stop(id) | Self::ForceStop(ForceStop::Session { id }) => {
                Some(id.as_str())
            }
            Self::Start | Self::ForceStop(ForceStop::Unmanaged) => None,
        }
    }
}

fn force_cancel_available(
    role: Role,
    phase: SessionPhase,
    session_id: &str,
    failed_session_id: Option<&str>,
) -> bool {
    role == Role::Admin && (phase == SessionPhase::Ending || failed_session_id == Some(session_id))
}

#[component]
fn SessionCard(data: ConsoleData, refresh: EventHandler<()>) -> Element {
    let error = use_signal(|| None::<(Option<String>, String)>);
    let mut confirm_force = use_signal(|| None::<String>);
    let mut confirm_unmanaged = use_signal(|| false);
    let current_session_id = data.session.as_ref().map(|session| session.id.as_str());
    let banner_error = error().and_then(|(failed_id, message)| {
        (failed_id.is_none() || failed_id.as_deref() == current_session_id).then_some(message)
    });
    let failed_session_id = error().and_then(|(failed_id, _)| failed_id);
    let body = match (&data.session, data.role) {
        (None, _) if data.unmanaged_world => rsx! {
            p { class: "tartan-muted",
                "A world is running outside any session. An admin must stop it before a session can start."
            }
            if data.role == Role::Admin {
                div { class: "actions",
                    if confirm_unmanaged() {
                        button {
                            class: "tartan-button danger",
                            r#type: "button",
                            onclick: move |_| {
                                confirm_unmanaged.set(false);
                                apply(SessionCall::ForceStop(ForceStop::Unmanaged), error, refresh);
                            },
                            "Confirm restart Foundry"
                        }
                        button {
                            class: "tartan-button",
                            r#type: "button",
                            onclick: move |_| confirm_unmanaged.set(false),
                            "Keep running"
                        }
                    } else {
                        button {
                            class: "tartan-button danger",
                            r#type: "button",
                            onclick: move |_| confirm_unmanaged.set(true),
                            "Stop unmanaged world"
                        }
                    }
                }
            }
        },
        (None, _) if !data.can_start_session => rsx! {
            p { class: "tartan-muted", "No session is open right now. Check back soon." }
        },
        (None, _) => rsx! {
            p { class: "tartan-muted",
                "A session reserves the table and opens Foundry Setup for the holder and admins."
            }
            button {
                class: "tartan-button",
                r#type: "button",
                onclick: move |_| apply(SessionCall::Start, error, refresh),
                "Start session"
            }
        },
        (Some(session), _) => {
            let is_admin = data.role == Role::Admin;
            let may_operate = session.is_holder || is_admin;
            let phase = session.phase;
            let holder = session.holder.name.clone();
            let setup_id = session.id.clone();
            let stop_id = session.id.clone();
            let force_id = session.id.clone();
            let play_setup = data.play_setup_url.clone();
            let gm_join_url = data.gm_join_url.clone();
            let adoption_pending = data.adoption_pending && may_operate;
            rsx! {
                p { class: "tartan-muted", "Session held by {holder}." }
                p { class: "tartan-tag", {phase_label(phase)} }
                if adoption_pending {
                    p { class: "tartan-muted",
                        "Return to Setup and relaunch the world before players can join."
                    }
                }
                div { class: "actions",
                    if let Some(setup) = play_setup {
                        a { class: "tartan-button", href: setup, "Open Foundry Setup" }
                    }
                    if let Some(gm_join) = gm_join_url {
                        a { class: "tartan-button secondary", href: gm_join, "Join as GM" }
                    }
                    if may_operate && phase == SessionPhase::Running {
                        button {
                            class: "tartan-button secondary",
                            r#type: "button",
                            onclick: move |_| apply(SessionCall::Setup(setup_id.clone()), error, refresh),
                            "Return to Setup"
                        }
                    }
                    if may_operate && phase != SessionPhase::Ending {
                        button {
                            class: "tartan-button danger",
                            r#type: "button",
                            onclick: move |_| apply(SessionCall::Stop(stop_id.clone()), error, refresh),
                            if phase == SessionPhase::Setup { "Cancel session" } else { "End session" }
                        }
                    }
                    if force_cancel_available(
                        data.role,
                        phase,
                        force_id.as_str(),
                        failed_session_id.as_deref(),
                    ) {
                        if phase == SessionPhase::Ending {
                            button {
                                class: "tartan-button danger",
                                r#type: "button",
                                onclick: move |_| apply(SessionCall::ForceStop(ForceStop::Session { id: force_id.clone() }), error, refresh),
                                "Force cancel session"
                            }
                        } else if confirm_force().as_deref() == Some(force_id.as_str()) {
                            button {
                                class: "tartan-button danger",
                                r#type: "button",
                                onclick: move |_| {
                                    confirm_force.set(None);
                                    apply(SessionCall::ForceStop(ForceStop::Session { id: force_id.clone() }), error, refresh);
                                },
                                "Confirm force cancel"
                            }
                            button {
                                class: "tartan-button",
                                r#type: "button",
                                onclick: move |_| confirm_force.set(None),
                                "Keep session"
                            }
                        } else {
                            button {
                                class: "tartan-button danger",
                                r#type: "button",
                                onclick: move |_| confirm_force.set(Some(force_id.clone())),
                                "Force cancel session"
                            }
                        }
                    }
                }
            }
        }
    };
    rsx! {
        article { class: "tartan-card",
            h2 { "Game session" }
            if let Some(message) = banner_error {
                FeedbackBanner { feedback: Feedback { kind: FeedbackKind::Error, message } }
            }
            {body}
        }
    }
}

/// Buttons share one path: run the server function, reload the view on
/// success, or show why it was refused.
fn apply(
    call: SessionCall,
    error: Signal<Option<(Option<String>, String)>>,
    refresh: EventHandler<()>,
) {
    let mut error = error;
    spawn(async move {
        let failed_session_id = call.session_id().map(str::to_owned);
        let result = match call {
            SessionCall::Start => start_session().await,
            SessionCall::Setup(id) => return_to_setup(id).await,
            SessionCall::Stop(id) => end_session(id).await,
            SessionCall::ForceStop(target) => console_force_stop(target).await,
        };
        let code = match result {
            Ok(None) => {
                error.set(None);
                refresh.call(());
                return;
            }
            Ok(Some(code)) => code,
            Err(_) => "unavailable".into(),
        };
        error.set(Some((
            failed_session_id,
            session_error_message(&code).to_owned(),
        )));
    });
}

/// Admin-only list of principals with live sessions and a revoke control per
/// principal (D5, G6).
#[component]
fn SessionsCard(users: Vec<SessionUser>, refresh: EventHandler<()>) -> Element {
    let error = use_signal(|| None::<String>);
    rsx! {
        article { class: "tartan-card",
            h2 { "Active sessions" }
            p { class: "tartan-muted", "Revoking sessions signs the account out of both the console and the game." }
            if let Some(message) = error() {
                FeedbackBanner { feedback: Feedback { kind: FeedbackKind::Error, message } }
            }
            ul { class: "lobby-sessions",
                for user in users {
                    li { class: "lobby-session",
                        span { class: "lobby-account__name", "{user.name}" }
                        if let Some(email) = user.email {
                            span { class: "tartan-muted", {email} }
                        }
                        for kind in user.kinds {
                            span { class: "tartan-tag", {kind} }
                        }
                        button {
                            class: "tartan-button danger",
                            aria_label: "Revoke sessions for {user.name}",
                            r#type: "button",
                            onclick: {
                                let subject = user.subject.clone();
                                move |_| revoke(subject.clone(), error, refresh)
                            },
                            "Revoke sessions"
                        }
                    }
                }
            }
        }
    }
}

/// One revoke button: run the server function, then reload the view or say why
/// it was refused.
fn revoke(subject: String, error: Signal<Option<String>>, refresh: EventHandler<()>) {
    let mut error = error;
    spawn(async move {
        match revoke_sessions(subject).await {
            Ok(None) => {
                error.set(None);
                refresh.call(());
            }
            Ok(Some(code)) => error.set(Some(session_error_message(&code).to_owned())),
            Err(_) => error.set(Some(session_error_message("unavailable").into())),
        }
    });
}

fn phase_label(phase: SessionPhase) -> &'static str {
    match phase {
        SessionPhase::Setup => "The GM is in Foundry Setup.",
        SessionPhase::Running => "The world is running.",
        SessionPhase::Ending => "The session is ending.",
    }
}

fn session_error_message(code: &str) -> &'static str {
    match code {
        "session_in_progress" => "Another GM already holds the session.",
        "unmanaged_world" => {
            "A world is already running outside a session; an operator must stop it in Foundry first."
        }
        "permission_denied" => "Only the session holder or an admin can do that.",
        "session_not_found" => "That session has already ended.",
        "session_phase_conflict" => "The session is not in a state that allows that.",
        "foundry_unavailable" => "Foundry did not answer; try again in a moment.",
        "lease_not_configured" => "Session controls are not configured on this server.",
        "not_signed_in" => "Sign in again to continue.",
        _ => "That did not work; try again in a moment.",
    }
}

#[component]
fn InviteCard(url: String) -> Element {
    rsx! {
        article { class: "tartan-card",
            h2 { "Share the join link" }
            p { class: "tartan-muted", "Copy this link for your players. They sign in with Rauthy, not a Foundry password." }
            input { class: "invite-link", aria_label: "Join link", readonly: true, value: "{url}" }
        }
    }
}

// The SSR renderer ships with the server feature only.
#[cfg(all(test, feature = "server"))]
mod tests {
    use super::*;

    fn data(role: Role, game: LiveGame) -> ConsoleData {
        ConsoleData {
            name: "Robin".into(),
            email: Some("robin@example.test".into()),
            role,
            game,
            join_url: Some("https://play.example.test/_circle/enter".into()),
            gm_join_url: None,
            play_setup_url: None,
            world_state: driver::WorldState::WorldStopped,
            database: true,
            session: None,
            can_start_session: role != Role::Player,
            unmanaged_world: false,
            adoption_pending: false,
            session_users: Vec::new(),
        }
    }

    fn held(role: Role, phase: SessionPhase, is_holder: bool) -> ConsoleData {
        ConsoleData {
            session: Some(SessionView {
                id: "0b6f4c2e-0000-4000-8000-000000000000".into(),
                phase,
                holder: SessionHolder {
                    name: "Piotr".into(),
                },
                world_id: Some("canary".into()),
                started_at: "2026-11-12T18:00:00+00:00".into(),
                is_holder,
            }),
            can_start_session: false,
            ..data(role, LiveGame::None)
        }
    }

    fn live() -> LiveGame {
        LiveGame::Live(GameStatus {
            active: true,
            version: Some("13.351".into()),
            world: Some("Daggerheart".into()),
            system: Some("Daggerheart".into()),
            system_version: Some("1.6.4".into()),
            users: Some(4),
            users_active: Some(2),
        })
    }

    fn render(view: ConsoleView) -> String {
        // `EventHandler::new` needs a Dioxus runtime, which a component has.
        #[component]
        fn Harness(view: ConsoleView) -> Element {
            let refresh = EventHandler::new(|()| ());
            rsx! {
                Lobby { view, refresh }
            }
        }
        dioxus::ssr::render_element(rsx! {
            Harness { view }
        })
    }

    #[test]
    fn signed_out_view_offers_sign_in_and_a_main_landmark() {
        let html = render(ConsoleView::SignedOut);
        assert!(html.contains("href=\"/api/auth/login\""));
        assert!(html.contains("id=\"main\""));
        assert!(html.contains("href=\"#main\""));
        assert!(!html.contains("/api/auth/logout"));
    }

    #[test]
    fn denied_view_offers_sign_out() {
        let html = render(ConsoleView::Denied {
            name: "Robin".into(),
        });
        assert!(html.contains("action=\"/api/auth/logout\""));
        assert!(html.contains("Access not provisioned"));
    }

    #[test]
    fn player_view_joins_the_game_without_setup() {
        let console = ConsoleData {
            game: live(),
            ..held(Role::Player, SessionPhase::Running, false)
        };
        let html = render(ConsoleView::Console(Box::new(console)));
        assert!(html.contains("Join game"));
        assert!(!html.contains("Open Setup"));
        assert!(html.contains("action=\"/api/auth/logout\""));
    }

    #[test]
    fn gm_can_share_only_when_players_can_enter() {
        let mut console = held(Role::Gm, SessionPhase::Running, true);
        console.game = live();
        let html = render(ConsoleView::Console(Box::new(console.clone())));
        assert!(html.contains("Share the join link"));
        for phase in [SessionPhase::Setup, SessionPhase::Ending] {
            console.session.as_mut().unwrap().phase = phase;
            let html = render(ConsoleView::Console(Box::new(console.clone())));
            assert!(!html.contains("/_circle/enter"));
        }
        console.session = None;
        console.unmanaged_world = true;
        assert!(!render(ConsoleView::Console(Box::new(console))).contains("/_circle/enter"));

        let html = render(ConsoleView::Console(Box::new(data(
            Role::Gm,
            LiveGame::None,
        ))));
        assert!(!html.contains("Share the join link"));
        assert!(html.contains("Launch a world from Setup"));
    }

    #[test]
    fn admin_view_reads_the_broker_state() {
        let html = render(ConsoleView::Console(Box::new(data(
            Role::Admin,
            LiveGame::None,
        ))));
        assert!(html.contains("Broker state"));
        assert!(html.contains("World stopped"));
        assert!(!html.contains("WorldStopped"));
    }

    #[test]
    fn a_gm_without_a_session_can_start_one() {
        let html = render(ConsoleView::Console(Box::new(data(
            Role::Gm,
            LiveGame::None,
        ))));
        assert!(html.contains("Start session"));
    }

    #[test]
    fn a_player_cannot_start_a_session() {
        let html = render(ConsoleView::Console(Box::new(data(
            Role::Player,
            LiveGame::None,
        ))));
        assert!(!html.contains("Start session"));
    }

    #[test]
    fn an_unmanaged_world_blocks_starting() {
        let mut console = data(Role::Gm, live());
        console.can_start_session = false;
        console.unmanaged_world = true;
        let html = render(ConsoleView::Console(Box::new(console)));
        assert!(!html.contains("Start session"));
        assert!(html.contains("outside any session"));
    }

    #[test]
    fn the_holder_can_return_to_setup_and_end_a_running_session() {
        let html = render(ConsoleView::Console(Box::new(held(
            Role::Gm,
            SessionPhase::Running,
            true,
        ))));
        assert!(html.contains("Session held by Piotr"));
        assert!(html.contains("Return to Setup"));
        assert!(html.contains("End session"));
    }

    #[test]
    fn the_holder_in_setup_can_cancel_the_session() {
        let html = render(ConsoleView::Console(Box::new(held(
            Role::Gm,
            SessionPhase::Setup,
            true,
        ))));
        assert!(!html.contains("Return to Setup"));
        assert!(html.contains("Cancel session"));
        assert!(!html.contains("End session"));
    }

    #[test]
    fn a_non_holder_gm_only_sees_who_holds_the_session() {
        let html = render(ConsoleView::Console(Box::new(held(
            Role::Gm,
            SessionPhase::Running,
            false,
        ))));
        assert!(html.contains("Session held by Piotr"));
        assert!(!html.contains("Return to Setup"));
        assert!(!html.contains("End session"));
    }

    #[test]
    fn an_admin_may_return_to_setup_and_end_a_session_they_do_not_hold() {
        let html = render(ConsoleView::Console(Box::new(held(
            Role::Admin,
            SessionPhase::Running,
            false,
        ))));
        assert!(html.contains("End session"));
        assert!(html.contains("Return to Setup"));
    }

    #[test]
    fn the_holder_in_setup_gets_the_play_host_setup_link() {
        let mut console = held(Role::Gm, SessionPhase::Setup, true);
        console.play_setup_url = Some("https://play.example.test/_circle/setup".into());
        let html = render(ConsoleView::Console(Box::new(console)));
        assert!(html.contains("Open Foundry Setup"));
        assert!(html.contains("https://play.example.test/_circle/setup"));
    }

    #[test]
    fn a_non_holder_in_setup_gets_no_setup_link() {
        let html = render(ConsoleView::Console(Box::new(held(
            Role::Gm,
            SessionPhase::Setup,
            false,
        ))));
        assert!(!html.contains("Open Foundry Setup"));
    }

    #[test]
    fn a_running_session_offers_join_to_everyone() {
        let html = render(ConsoleView::Console(Box::new(held(
            Role::Player,
            SessionPhase::Running,
            false,
        ))));
        assert!(html.contains("Join game"));
        assert!(html.contains("https://play.example.test/_circle/enter"));
        // A live world already offers the same link on the game card; the
        // session card must not duplicate it.
        let console = ConsoleData {
            game: live(),
            ..held(Role::Player, SessionPhase::Running, false)
        };
        let html = render(ConsoleView::Console(Box::new(console)));
        assert_eq!(html.matches("Join game").count(), 1);
    }

    #[test]
    fn the_holder_is_told_to_relaunch_an_unadopted_world() {
        let mut console = held(Role::Gm, SessionPhase::Running, true);
        console.adoption_pending = true;
        let html = render(ConsoleView::Console(Box::new(console)));
        assert!(html.contains("Return to Setup and relaunch the world"));
        assert!(!html.contains("/_circle/enter"));
        // Players get no actionable Setup advice.
        let console = ConsoleData {
            adoption_pending: true,
            ..held(Role::Player, SessionPhase::Running, false)
        };
        let html = render(ConsoleView::Console(Box::new(console)));
        assert!(!html.contains("Return to Setup and relaunch the world"));
        assert!(!html.contains("/_circle/enter"));
    }

    #[test]
    fn a_player_sees_the_holder_without_controls() {
        let html = render(ConsoleView::Console(Box::new(held(
            Role::Player,
            SessionPhase::Running,
            false,
        ))));
        assert!(html.contains("Session held by Piotr"));
        assert!(!html.contains("End session"));
    }

    fn session_user() -> SessionUser {
        SessionUser {
            subject: "subject".into(),
            name: "Robin".into(),
            email: Some("robin@example.test".into()),
            kinds: vec!["platform".into(), "play".into()],
        }
    }

    #[test]
    fn only_an_admin_sees_the_revoke_list() {
        let mut admin = data(Role::Admin, LiveGame::None);
        admin.session_users = vec![session_user()];
        let html = render(ConsoleView::Console(Box::new(admin)));
        assert!(html.contains("Revoke sessions"));
        assert!(html.contains("Robin"));
        assert!(html.contains("robin@example.test"));
        // Both hosts are named; the token itself never is.
        assert!(html.contains("class=\"tartan-tag\">platform</span>"));
        assert!(html.contains("class=\"tartan-tag\">play</span>"));

        // The view never fills the list for a player, and the card is
        // admin-only even if it did.
        let mut player = data(Role::Player, LiveGame::None);
        player.session_users = vec![session_user()];
        let html = render(ConsoleView::Console(Box::new(player)));
        assert!(!html.contains("Revoke sessions"));
    }

    #[test]
    fn session_card_permissions_match_the_setup_link_and_roles() {
        let links = http::ConsoleLinks {
            play_url: Some("https://play.example.test".into()),
            platform_url: Some("https://platform.example.test".into()),
            foundry_url: None,
        };
        for (role, holder, operate) in [
            (Role::Admin, true, true),
            (Role::Admin, false, true),
            (Role::Gm, true, true),
            (Role::Gm, false, false),
            (Role::Player, false, false),
        ] {
            let html = render(ConsoleView::Console(Box::new(data(role, LiveGame::None))));
            assert_eq!(html.contains("Start session"), role != Role::Player);
            for phase in [
                SessionPhase::Setup,
                SessionPhase::Running,
                SessionPhase::Ending,
            ] {
                let mut console = held(role, phase, holder);
                console.play_setup_url = http::setup_link(console.session.as_ref(), role, &links);
                console.gm_join_url =
                    http::gm_join_link(console.session.as_ref(), true, role, &links);
                let setup = operate && phase == SessionPhase::Setup;
                let running = operate && phase == SessionPhase::Running;
                let admin_gm_join =
                    role == Role::Admin && !holder && phase == SessionPhase::Running;
                let html = render(ConsoleView::Console(Box::new(console)));
                assert_eq!(
                    html.contains("https://play.example.test/_circle/setup"),
                    setup
                );
                assert_eq!(html.contains("Open Foundry Setup"), setup);
                assert_eq!(
                    html.contains("https://play.example.test/_circle/enter?as=gm"),
                    admin_gm_join
                );
                assert_eq!(html.contains("Join as GM"), admin_gm_join);
                assert_eq!(
                    http::gm_join_link(
                        held(role, phase, holder).session.as_ref(),
                        false,
                        role,
                        &links,
                    ),
                    None
                );
                assert_eq!(html.contains("Cancel session"), setup);
                assert_eq!(html.contains("Return to Setup"), running);
                assert_eq!(html.contains("End session"), running);
                assert_eq!(
                    html.contains("Force cancel session"),
                    role == Role::Admin && phase == SessionPhase::Ending,
                );
                assert_eq!(
                    force_cancel_available(role, phase, "session-1", None),
                    role == Role::Admin && phase == SessionPhase::Ending,
                );
                assert_eq!(
                    force_cancel_available(role, phase, "session-1", Some("session-1")),
                    role == Role::Admin,
                );
                // An error recorded against an earlier lease must never unlock force-cancel on a replacement lease.
                assert_eq!(
                    force_cancel_available(role, phase, "session-2", Some("session-1")),
                    role == Role::Admin && phase == SessionPhase::Ending,
                );
                assert!(!html.contains("https://platform.example.test/setup"));
                assert!(!html.contains("href=\"/setup\""));
            }
            let mut unmanaged = data(role, live());
            unmanaged.unmanaged_world = true;
            let html = render(ConsoleView::Console(Box::new(unmanaged)));
            assert_eq!(html.contains("Stop unmanaged world"), role == Role::Admin);
            assert!(!html.contains("Start session"));
        }
    }

    #[test]
    fn clearing_base_path_server_url_restores_server_fn_requests() {
        // Dioxus 0.8's `launch()` sets `ROOT_URL` to `"/api"` from
        // `Dioxus.toml`'s `base_path = "api"`, which panics in
        // `ClientRequest::new` unless cleared back to `""`.
        dioxus::fullstack::set_server_url("/api");
        clear_web_base_path_server_url();
        let request = dioxus::fullstack::ClientRequest::new(
            axum::http::Method::POST,
            "/api/start_session".into(),
            &(),
        );
        assert_eq!(request.url().path(), "/api/start_session");
    }
}
