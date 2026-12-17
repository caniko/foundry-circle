//! Foundry Circle's initial application boundary.
//!
//! The public API is intentionally small while the live Foundry contract is
//! being certified.  Foundry remains the authority for world documents; this
//! crate owns transport, readiness, authorization, and the typed driver seam.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use tartan_ui_core::{Feedback, FeedbackKind, Metric};
use tartan_ui_dioxus::{
    CardGrid, DashboardHeader, EmptyState, FeedbackBanner, MetricStrip, TagList,
};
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
        _ => ConsoleView::SignedOut,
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

/// Lobby-only bridge and layout. Palette values stay in the producer
/// stylesheet; this file contains no copied palette values.
pub const STYLES: &str = r##"
:where(html, body) {
  margin: 0;
  padding: 0;
}

.lobby {
  /* The pinned tartan stylesheet still uses literal --tartan-* values, so the
     broker aliases are rebound once at this scope instead of per component. */
  --tb-ui-accent: var(--lobby-orange);
  --tb-ui-focus: var(--lobby-orange);
  --tb-ui-link: var(--lobby-orange);
  --tartan-paper: var(--tb-ui-background);
  --tartan-ink: var(--tb-ui-foreground);
  --tartan-muted: var(--tb-ui-foreground-muted);
  --tartan-line: var(--tb-ui-border);
  --tartan-accent: var(--lobby-orange);
  --tartan-accent-soft: var(--tb-ui-selection-background);
  --tartan-on-accent: var(--tb-ui-background);
  --tartan-surface: var(--tb-ui-surface);
  --tartan-danger: var(--tb-status-error);
  --tartan-warning: var(--tb-status-warning);
  --tartan-success: var(--tb-status-success);
  --tartan-info: var(--tb-status-info);
  --tartan-focus: var(--lobby-orange);
  min-height: 100vh;
  background: var(--tb-ui-background);
  color: var(--tb-ui-foreground);
  font-family: ui-sans-serif, system-ui, -apple-system, "Segoe UI", sans-serif;
  font-size: 14px;
  line-height: 1.5;
  -webkit-font-smoothing: antialiased;
}

/* :where keeps the reset below every single-class rule it could otherwise
   override. */
:where(.lobby) :where(*, *::before, *::after) {
  box-sizing: border-box;
}

:where(.lobby) button {
  border: 0;
  font: inherit;
  cursor: pointer;
}

/* The pinned tartan rulesets hardcode white surfaces and white button text,
   which the dark palette has to override. */
.lobby .tartan-card {
  background: var(--tb-ui-background-alt);
}

.lobby .tartan-button {
  color: var(--tb-ui-background);
}

.lobby .tartan-button:disabled,
.lobby .tartan-button:disabled:hover {
  cursor: not-allowed;
  transform: none;
  filter: none;
  box-shadow: none;
  opacity: 0.6;
}

.lobby .tartan-feedback {
  background: var(--tb-ui-surface);
  color: var(--tb-ui-foreground);
}

.lobby .tartan-feedback--error {
  border-color: var(--tb-status-error);
}

.lobby .tartan-card-grid > * {
  min-width: 0;
}

.lobby .tartan-tag,
.lobby .tartan-metric strong,
.lobby .tartan-dashboard-header h1,
.lobby .tartan-resource-card h2 {
  overflow-wrap: anywhere;
}

.lobby-skip {
  position: absolute;
  top: 0;
  left: 0;
  transform: translateY(-150%);
  margin: .5rem;
  border: 1px solid var(--lobby-orange);
  border-radius: .25rem;
  background: var(--tb-ui-background);
  color: var(--tb-ui-foreground);
  padding: .5rem .75rem;
  text-decoration: none;
}

/* Focused, the link joins the flow above the header instead of covering the
   brand. */
.lobby-skip:focus {
  position: static;
  transform: none;
}

.lobby-header {
  border-bottom: 1px solid var(--tb-ui-border);
}

.lobby-header__inner {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: .5rem 1rem;
  width: min(100% - 1.5rem, 76rem);
  min-height: 3.5rem;
  margin: 0 auto;
}

.lobby-brand {
  color: var(--tb-ui-foreground);
  font-weight: 700;
  text-decoration: none;
}

.lobby-account {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: .5rem .75rem;
  min-width: 0;
}

.lobby-account__name {
  color: var(--tb-ui-foreground-muted);
  overflow-wrap: anywhere;
}

.lobby-sessions {
  display: grid;
  gap: .5rem;
  margin: 0;
  padding: 0;
  list-style: none;
}

.lobby-session {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: .5rem .75rem;
}

.lobby-main {
  width: min(100% - 1.5rem, 76rem);
  margin: 0 auto;
  padding: 2rem 0 3rem;
}

.lobby :where(a, button):focus-visible {
  outline: 2px solid var(--lobby-orange);
  outline-offset: 2px;
}

@media (max-width: 30rem) {
  .lobby-header__inner {
    align-items: flex-start;
    flex-direction: column;
    padding-block: .75rem;
  }
}

@media (prefers-reduced-motion: reduce) {
  .lobby :where(*, *::before, *::after) {
    animation-duration: .01ms;
    animation-iteration-count: 1;
    scroll-behavior: auto;
    transition-duration: .01ms;
  }
}

/* Character builder: rule forms, ability rows, the party table and the sticky
   "to do" bar. Palette values only through the broker aliases. */
.builder-form {
  display: grid;
  gap: .5rem;
  margin: 0 0 1.5rem;
  border: 1px solid var(--tb-ui-border);
  border-radius: .5rem;
  padding: .75rem;
}

.builder-form legend {
  font-weight: 700;
}

.builder-steps {
  display: flex;
  flex-wrap: wrap;
  gap: .375rem .75rem;
  margin: 1rem 0;
  padding: 0;
}

.builder-step {
  display: inline-flex;
  align-items: center;
  gap: .375rem;
  color: var(--tb-ui-foreground);
  text-decoration: none;
}

.builder-step__count {
  border: 1px solid var(--tb-ui-border);
  border-radius: 999px;
  padding: 0 .375rem;
  color: var(--tb-ui-foreground-muted);
  font-variant-numeric: tabular-nums;
}

.builder-step-body,
.builder-classes,
.builder-decision {
  display: grid;
  gap: .25rem;
  margin: 1rem 0;
}

.builder-classes,
.builder-decision {
  border: 1px solid var(--tb-ui-border);
  border-radius: .5rem;
  padding: .75rem;
}

.builder-classes legend,
.builder-decision legend {
  font-weight: 700;
}

.builder-abilities {
  display: grid;
  gap: .25rem;
  margin: 1rem 0;
}

.builder-ability {
  display: grid;
  grid-template-columns: 8rem 6rem auto 3rem;
  align-items: center;
  gap: .5rem;
}

.builder-ability__score {
  font: inherit;
  padding: .25rem;
}

.builder-ability__math {
  color: var(--tb-ui-foreground-muted);
  font-variant-numeric: tabular-nums;
}

.builder-ability__modifier,
.builder-points {
  color: var(--tb-ui-foreground-muted);
}

.builder-asi {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(9rem, 1fr));
  gap: .5rem .75rem;
}

.builder-asi label {
  display: grid;
  gap: .25rem;
}

.builder-asi select {
  font: inherit;
  padding: .25rem;
}

.builder-party {
  border-collapse: collapse;
  width: 100%;
}

.builder-party :where(th, td) {
  border-bottom: 1px solid var(--tb-ui-border);
  padding: .375rem .5rem;
  text-align: left;
  vertical-align: top;
}

.builder-dice {
  display: inline-block;
  margin-right: .75rem;
  font-variant-numeric: tabular-nums;
  letter-spacing: .08em;
}

.builder-pending {
  margin: 1rem 0;
  padding-left: 1.25rem;
}

.builder-details {
  margin: .5rem 0;
  border: 1px solid var(--tb-ui-border);
  border-radius: .5rem;
  padding: .75rem;
}

.builder-details summary {
  cursor: pointer;
  font-weight: 700;
}

.builder-details textarea,
.builder-note textarea {
  font: inherit;
  width: 100%;
  min-height: 4rem;
}

.builder-note {
  display: grid;
  gap: .25rem;
}

.builder-sticky {
  position: sticky;
  bottom: 0;
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: .5rem;
  margin-top: 1.5rem;
  border-top: 1px solid var(--tb-ui-border);
  background: var(--tb-ui-background-alt);
  padding: .75rem 0;
}

@media (max-width: 30rem) {
  .builder-ability {
    grid-template-columns: 1fr 5rem auto 2.5rem;
  }
}
"##;

/// Pure lobby rendering. `LobbyPage` resolves the server view and delegates
/// here so every view is renderable without a server.
#[component]
fn Lobby(view: ConsoleView, refresh: EventHandler<()>) -> Element {
    let account = match &view {
        ConsoleView::SignedOut => None,
        ConsoleView::Denied { name } => Some(name.clone()),
        ConsoleView::Console(data) => Some(data.name.clone()),
    };
    let content = match view {
        ConsoleView::SignedOut => rsx! {
            DashboardHeader {
                eyebrow: "Foundry Circle".to_string(),
                heading: "Sign in to play".to_string(),
                description: "Use your Rauthy account to see the live game.".to_string(),
            }
        },
        ConsoleView::Denied { name } => rsx! {
            FeedbackBanner {
                feedback: Feedback {
                    kind: FeedbackKind::Error,
                    message: format!("Signed in as {name}, but this account has no Foundry Circle access."),
                },
            }
            EmptyState {
                heading: "Access not provisioned".to_string(),
                message: "Ask your GM to add you to the foundry-circle-users group, then sign in again.".to_string(),
            }
        },
        ConsoleView::Console(data) => {
            let (eyebrow, heading, description) = match data.role {
                Role::Admin => (
                    "Admin console",
                    "World operator console",
                    "A typed broker for the active Foundry world.",
                ),
                Role::Gm => (
                    "GM lobby",
                    "Run the table",
                    "Create worlds in Foundry setup, then invite your players.",
                ),
                Role::Player => (
                    "Player lobby",
                    "Tonight at the table",
                    "Join the live game when you are ready.",
                ),
            };
            rsx! {
                // One-line soft refresh while the world starts.
                document::Meta { http_equiv: "refresh", content: "60" }
                DashboardHeader {
                    eyebrow: eyebrow.to_string(),
                    heading: heading.to_string(),
                    description: description.to_string(),
                }
                if data.role == Role::Admin {
                    MetricStrip {
                        metrics: vec![
                            Metric { label: "Broker state".into(), value: broker_label(data.world_state).into(), description: None },
                            Metric { label: "Database".into(), value: if data.database { "Ready" } else { "Down" }.into(), description: None },
                            Metric { label: "Your role".into(), value: "Admin".into(), description: None },
                        ],
                    }
                }
                CardGrid {
                    GameCard { data: data.as_ref().clone() }
                    SessionCard { data: data.as_ref().clone(), refresh }
                    if data.role == Role::Admin && !data.session_users.is_empty() {
                        SessionsCard { users: data.session_users.clone(), refresh }
                    }
                    if data.role != Role::Player {
                        InviteCard { join_url: data.join_url.clone() }
                    }
                }
            }
        }
    };
    rsx! {
        ConsoleShell { account, {content} }
    }
}

/// The document head, brand header and one main landmark, shared by every
/// console page. `account` is the display name when the page knows it.
#[component]
fn ConsoleShell(account: Option<String>, children: Element) -> Element {
    let accent = orange();
    rsx! {
        document::Title { "Foundry Circle" }
        document::Stylesheet { href: tartan_ui_dioxus::SHARED_STYLES }
        document::Style { {stylesheet()} }
        document::Style { {STYLES} }
        div { class: "lobby", "data-theme": "dark", style: "--lobby-orange: {accent}",
            a { class: "lobby-skip", href: "#main", "Skip to content" }
            header { class: "lobby-header",
                div { class: "lobby-header__inner",
                    a { class: "lobby-brand", href: "/api/console", "Foundry Circle" }
                    div { class: "lobby-account",
                        a { class: "tartan-button", href: "/api/console/characters", "Characters" }
                        if let Some(name) = account {
                            span { class: "lobby-account__name", {name} }
                            form { class: "lobby-signout", method: "post", action: "/api/auth/logout",
                                button { r#type: "submit", class: "tartan-button", "Sign out" }
                            }
                        } else {
                            a { class: "tartan-button", href: "/api/auth/login", "Sign in" }
                        }
                    }
                }
            }
            main { id: "main", class: "lobby-main", tabindex: "-1", {children} }
        }
    }
}

#[component]
fn GameCard(data: ConsoleData) -> Element {
    match data.game {
        LiveGame::Live(game) => {
            let title = game
                .world
                .clone()
                .unwrap_or_else(|| "Untitled world".into());
            let subtitle = [game.system.clone(), game.system_version.clone()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" ");
            let mut tags = Vec::new();
            tags.extend(game.system.clone());
            tags.extend(game.version.as_ref().map(|v| format!("v{v}")));
            let mut metrics = Vec::new();
            if let Some(active) = game.users_active {
                metrics.push(Metric {
                    label: "Online now".into(),
                    value: active.to_string(),
                    description: None,
                });
            }
            if let Some(users) = game.users {
                metrics.push(Metric {
                    label: "Players".into(),
                    value: users.to_string(),
                    description: None,
                });
            }
            rsx! {
                article { class: "tartan-card tartan-resource-card",
                    div { class: "tartan-resource-card__body",
                        p { class: "tartan-eyebrow", "Live now" }
                        h2 { {title} }
                        p { class: "tartan-muted", {subtitle} }
                        TagList { tags }
                        if !metrics.is_empty() {
                            MetricStrip { metrics }
                        }
                    }
                    div { class: "tartan-metrics",
                        if let Some(join) = data.join_url {
                            a { class: "tartan-button", href: join, "Join game" }
                        }
                    }
                }
            }
        }
        other => {
            let message = match other {
                LiveGame::Unreachable => "Foundry is not answering. Check back in a moment.",
                _ if data.role == Role::Player => {
                    "Your GM has not launched a world yet. Check back soon."
                }
                _ => "Launch a world from Setup, then share the join link with your players.",
            };
            rsx! {
                div {
                    EmptyState { heading: "No game is live right now".to_string(), message: message.to_string() }
                }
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
                div { class: "tartan-metrics",
                    if confirm_unmanaged() {
                        button {
                            class: "tartan-button",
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
                            class: "tartan-button",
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
            let join_url = data.join_url.clone();
            let gm_join_url = data.gm_join_url.clone();
            // reports a running world; this is the lease-driven fallback.
            let session_join =
                phase == SessionPhase::Running && !matches!(&data.game, LiveGame::Live(_));
            let adoption_pending = data.adoption_pending && may_operate;
            rsx! {
                p { class: "tartan-muted", "Session held by {holder}." }
                p { class: "tartan-tag", {phase_label(phase)} }
                if adoption_pending {
                    p { class: "tartan-muted",
                        "This world has not finished setup. Return to Setup and relaunch the world to finish setup."
                    }
                }
                div { class: "tartan-metrics",
                    if let Some(setup) = play_setup {
                        a { class: "tartan-button", href: setup, "Open Foundry Setup" }
                    }
                    if session_join {
                        if let Some(join) = join_url {
                            a { class: "tartan-button", href: join, "Join game" }
                        }
                    }
                    if let Some(gm_join) = gm_join_url {
                        a { class: "tartan-button", href: gm_join, "Join as GM" }
                    }
                    if may_operate && phase == SessionPhase::Running {
                        button {
                            class: "tartan-button",
                            r#type: "button",
                            onclick: move |_| apply(SessionCall::Setup(setup_id.clone()), error, refresh),
                            "Return to Setup"
                        }
                    }
                    if may_operate && phase != SessionPhase::Ending {
                        button {
                            class: "tartan-button",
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
                                class: "tartan-button",
                                r#type: "button",
                                onclick: move |_| apply(SessionCall::ForceStop(ForceStop::Session { id: force_id.clone() }), error, refresh),
                                "Force cancel session"
                            }
                        } else if confirm_force().as_deref() == Some(force_id.as_str()) {
                            button {
                                class: "tartan-button",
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
                                class: "tartan-button",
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
            p { class: "tartan-eyebrow", "Game session" }
            h2 { "One table at a time" }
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
            p { class: "tartan-eyebrow", "Active sessions" }
            h2 { "Revoke sessions" }
            if let Some(message) = error() {
                FeedbackBanner { feedback: Feedback { kind: FeedbackKind::Error, message } }
            }
            ul { class: "lobby-sessions",
                for user in users {
                    li { class: "lobby-session",
                        span { class: "lobby-account__name", {user.name} }
                        if let Some(email) = user.email {
                            span { class: "tartan-muted", {email} }
                        }
                        for kind in user.kinds {
                            span { class: "tartan-tag", {kind} }
                        }
                        button {
                            class: "tartan-button",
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
            Ok(None) => refresh.call(()),
            Ok(Some(code)) => error.set(Some(session_error_message(&code).to_owned())),
            Err(_) => error.set(Some(session_error_message("unavailable").to_owned())),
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
fn InviteCard(join_url: Option<String>) -> Element {
    rsx! {
        article { class: "tartan-card",
            p { class: "tartan-eyebrow", "Invite players" }
            h2 { "Share the join link" }
            if let Some(url) = join_url {
                // ponytail: select-all on click, no clipboard JS; add a Copy button if the shared UI grows one.
                p { class: "tartan-tag", style: "user-select: all", {url} }
            }
            p { class: "tartan-muted",
                "Players join with their Rauthy account. The broker creates each Foundry user on first entry; nobody types a Foundry password."
            }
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
        let html = render(ConsoleView::Console(Box::new(data(Role::Player, live()))));
        assert!(html.contains("Join game"));
        assert!(!html.contains("Open Setup"));
        assert!(html.contains("action=\"/api/auth/logout\""));
    }

    #[test]
    fn gm_view_shows_the_invite_card() {
        let html = render(ConsoleView::Console(Box::new(data(
            Role::Gm,
            LiveGame::None,
        ))));
        assert!(html.contains("Share the join link"));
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
        // Players get no actionable Setup advice.
        let console = ConsoleData {
            adoption_pending: true,
            ..held(Role::Player, SessionPhase::Running, false)
        };
        let html = render(ConsoleView::Console(Box::new(console)));
        assert!(!html.contains("Return to Setup and relaunch the world"));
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
