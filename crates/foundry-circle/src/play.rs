//! The play-host gate (G4.2, G4.3) and the holder's way into Foundry Setup
//! (G5).
//!
//! Caddy on the play host routes `/_circle/*` to this broker without the gate
//! and sends every other request through `forward_auth` to `GET /_circle/auth`
//! with the original `Cookie` header and `X-Forwarded-Method`/`-Uri`/`-Host`.
//! Cookies are host-only, so the play host runs its own OIDC login
//! (`/_circle/login`) and its own session kind.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use axum::{
    extract::{Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{AppendHeaders, Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use chrono::{DateTime, Utc};
use oidc_app_auth::SessionToken;
use serde_json::json;
use sqlx::PgPool;

use crate::{
    SessionPhase, adoption,
    http::{
        AppState,
        auth::{self, LoginHost, PLAY_SESSION_COOKIE, Principal},
        session,
    },
};

/// One gate decision for one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny(Denial),
}

/// Why the gate refused, as the lobby's `reason` code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denial {
    /// No valid play-host session; the gate sends the browser to log in.
    SignedOut,
    /// Signed in, but not a member of the access group.
    NoAccess,
    /// No session lease is open, so there is nothing to play.
    NoSession,
    /// Setup (and Foundry's admin login) is the lease holder's alone.
    SetupOnly,
    /// Joining goes through `/_circle/enter` in the next slice; this also
    /// blocks Foundry's `loginAs`.
    JoinBlocked,
    /// The running world has not finished adoption, so only the holder and
    /// admins may reach it.
    NotAdopted,
}

impl Denial {
    pub const fn code(self) -> &'static str {
        match self {
            Self::SignedOut => "signed_out",
            Self::NoAccess => "no_access",
            Self::NoSession => "no_session",
            Self::SetupOnly => "setup_only",
            Self::JoinBlocked => "join_blocked",
            Self::NotAdopted => "not_adopted",
        }
    }
}

/// Everything the gate knows before it decides. `phase` is `None` when no
/// lease is open; `signed_in` is a valid `kind = 'play'` session on this host.
#[derive(Debug, Clone, Copy)]
pub struct GateFacts<'a> {
    pub signed_in: bool,
    pub in_access_group: bool,
    pub is_admin: bool,
    pub is_holder: bool,
    pub phase: Option<SessionPhase>,
    /// The running world completed adoption (G5).
    pub adopted: bool,
    pub method: &'a str,
    pub uri: &'a str,
}

/// Apply the rule table to the original method and path on every request.
pub fn decide(facts: &GateFacts<'_>) -> Decision {
    if !facts.signed_in {
        return Decision::Deny(Denial::SignedOut);
    }
    if !facts.in_access_group {
        return Decision::Deny(Denial::NoAccess);
    }
    let path = normalized_path(facts.uri);
    if facts.method.eq_ignore_ascii_case("POST") && path == "/join" {
        return Decision::Deny(Denial::JoinBlocked);
    }
    let driving = facts.is_holder || facts.is_admin;
    if driving
        && matches!(
            facts.phase,
            Some(SessionPhase::Setup | SessionPhase::Running)
        )
    {
        return Decision::Allow;
    }
    if facts.phase == Some(SessionPhase::Running) {
        // Players stay out until adoption has finished (G5).
        if !facts.adopted {
            return Decision::Deny(Denial::NotAdopted);
        }
        if !is_setup_path(&path) && path != "/auth" {
            return Decision::Allow;
        }
    }
    if is_setup_path(&path) || path == "/auth" {
        Decision::Deny(Denial::SetupOnly)
    } else {
        Decision::Deny(Denial::NoSession)
    }
}

/// Match Foundry's case-insensitive routes after decoding once, ignoring the
/// query, fragment, and trailing slashes. Keep the root and `/setupx` distinct.
fn normalized_path(uri: &str) -> String {
    let path = uri.split(['?', '#']).next().unwrap_or(uri);
    let mut path = percent_decode(path).to_ascii_lowercase();
    let min_len = usize::from(path.starts_with('/'));
    path.truncate(path.trim_end_matches('/').len().max(min_len));
    path
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = String::with_capacity(value.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let (Some(high), Some(low)) = (bytes.get(index + 1), bytes.get(index + 2))
            && let (Some(high), Some(low)) = (hex_digit(*high), hex_digit(*low))
        {
            out.push((high << 4 | low) as char);
            index += 3;
        } else {
            out.push(bytes[index] as char);
            index += 1;
        }
    }
    out
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn is_setup_path(path: &str) -> bool {
    path == "/setup" || path.starts_with("/setup/")
}

/// Only facts from a valid play session. Never retain a cookie, provider
/// token, request path or an allow decision.
#[derive(Clone)]
struct Snapshot {
    holder: Option<Arc<str>>,
    admin: bool,
    phase: Option<SessionPhase>,
    adopted: bool,
    until: DateTime<Utc>,
}

#[derive(Default)]
pub(super) struct GateCache(Mutex<CacheState>);

#[derive(Default)]
struct CacheState {
    generation: u64,
    writers: usize,
    entries: HashMap<String, Snapshot>,
}

pub(super) struct Change<'a>(&'a Mutex<CacheState>);

impl Drop for Change<'_> {
    fn drop(&mut self) {
        let mut state = self.0.lock().expect("gate cache poisoned");
        state.writers -= 1;
        state.generation += 1;
    }
}

impl GateCache {
    /// Bypass the cache during writes. A read overlapping even a cancelled
    /// transition cannot repopulate the next generation with pre-commit facts.
    pub(super) fn changing(&self) -> Change<'_> {
        let mut state = self.0.lock().expect("gate cache poisoned");
        state.writers += 1;
        state.entries.clear();
        Change(&self.0)
    }

    fn lookup(&self, hash: &str, now: DateTime<Utc>) -> (u64, Option<Snapshot>) {
        let state = self.0.lock().expect("gate cache poisoned");
        let hit = state.entries.get(hash).filter(|s| now < s.until);
        (state.generation, hit.cloned())
    }

    fn store(&self, generation: u64, hash: String, snapshot: Snapshot, now: DateTime<Utc>) {
        const LIMIT: usize = 256;
        let mut state = self.0.lock().expect("gate cache poisoned");
        if state.writers != 0 || state.generation != generation || now >= snapshot.until {
            return;
        }
        if state.entries.len() >= LIMIT {
            state.entries.retain(|_, entry| now < entry.until);
        }
        if state.entries.len() < LIMIT {
            state.entries.insert(hash, snapshot);
        }
    }
}

/// Caddy's forward-auth check: a 200 with an empty body admits the request, a
/// redirect refuses it and sends the browser to the lobby.
pub async fn gate(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Some(auth) = state.auth.as_ref() else {
        return (StatusCode::SERVICE_UNAVAILABLE, "OIDC is not configured").into_response();
    };
    // Every refusal and the signed-out redirect need the lobby's origin.
    let Some(platform) = state.console.platform_url.as_deref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "the lobby is not configured",
        )
            .into_response();
    };
    let (Some(method), Some(uri)) = (
        forwarded(&headers, "x-forwarded-method"),
        forwarded(&headers, "x-forwarded-uri"),
    ) else {
        return lobby_redirect(platform, Denial::NoSession);
    };
    let Some(pool) = state.database.pool().await else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "database is not configured",
        )
            .into_response();
    };
    let Some(token) = auth::cookie(&headers, PLAY_SESSION_COOKIE) else {
        return play_login_redirect(uri);
    };
    let hash = SessionToken::hash_value(token);
    let cache = &state.lease.gate;
    let (generation, hit) = cache.lookup(&hash, Utc::now());
    if let Some(snapshot) = hit {
        return admit(&state.lease, &pool, &snapshot, platform, method, uri).await;
    }
    let row = match auth::session_row(&pool, &hash, LoginHost::Play.kind()).await {
        Ok(Some(row)) => row,
        Ok(None) => return play_login_redirect(uri),
        Err(error) => {
            tracing::warn!(%error, "failed to resolve a play-host session");
            return (StatusCode::INTERNAL_SERVER_ERROR, "session lookup error").into_response();
        }
    };
    let principal = match auth::revalidate(auth, &state.lease, &pool, &row).await {
        auth::Revalidated::Valid(principal) => principal,
        auth::Revalidated::Revoked => {
            let cleanup =
                auth::revoke_subject(&state, &row.principal.subject, auth::RevokeReason::Revoked)
                    .await;
            return revoked_play_response(platform, cleanup);
        }
        auth::Revalidated::Stale => {
            auth::invalidate_session(&state.lease, &pool, &hash).await;
            return lobby_redirect(platform, Denial::SignedOut);
        }
        auth::Revalidated::Unavailable => {
            return (StatusCode::SERVICE_UNAVAILABLE, "Rauthy is unavailable").into_response();
        }
    };
    if !principal.groups.contains(&auth.access_group) {
        return lobby_redirect(platform, Denial::NoAccess);
    }
    let open = match session::open(&pool).await {
        Ok(open) => open,
        Err(error) => {
            tracing::warn!(%error, "failed to read the open Foundry Circle session");
            return (StatusCode::INTERNAL_SERVER_ERROR, "session lookup error").into_response();
        }
    };
    // Anchor at the *stored* validation start, not this request. A cold
    // revalidation therefore warms the cache on the next fresh row read.
    let now = Utc::now();
    let snapshot = Snapshot {
        holder: open
            .as_ref()
            .filter(|s| s.holder == principal.subject)
            .map(|s| Arc::from(s.holder.as_str())),
        admin: principal.is_admin(&auth.admin_group),
        phase: open.as_ref().map(|s| s.phase),
        adopted: open.is_some_and(|s| s.adopted),
        until: row
            .validated_at
            .filter(|at| *at <= now)
            .map_or(now, |at| at + auth::FRESHNESS)
            .min(row.expires_at),
    };
    cache.store(generation, hash, snapshot.clone(), now);
    admit(&state.lease, &pool, &snapshot, platform, method, uri).await
}

async fn admit(
    lease: &session::Lease,
    pool: &PgPool,
    snapshot: &Snapshot,
    platform: &str,
    method: &str,
    uri: &str,
) -> Response {
    let facts = GateFacts {
        signed_in: true,
        in_access_group: true,
        is_admin: snapshot.admin,
        is_holder: snapshot.holder.is_some(),
        phase: snapshot.phase,
        adopted: snapshot.adopted,
        method,
        uri,
    };
    match decide(&facts) {
        Decision::Allow => {
            // Every admitted request from the holder counts as presence (D3).
            if let Some(subject) = &snapshot.holder {
                lease.touch(pool, subject).await;
            }
            StatusCode::OK.into_response()
        }
        Decision::Deny(Denial::SignedOut) => play_login_redirect(uri),
        Decision::Deny(reason) => lobby_redirect(platform, reason),
    }
}

/// `GET /_circle/setup`: open a fresh Foundry admin session for the lease
/// holder or an admin and relay its cookie to the browser.
pub async fn setup(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Some(auth) = state.auth.as_ref() else {
        return (StatusCode::SERVICE_UNAVAILABLE, "OIDC is not configured").into_response();
    };
    let Some(platform) = state.console.platform_url.as_deref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "the lobby is not configured",
        )
            .into_response();
    };
    let Some(pool) = state.database.pool().await else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "database is not configured",
        )
            .into_response();
    };
    let principal = match play_principal(&state, auth, &pool, &headers, platform).await {
        Ok(Some(principal)) => principal,
        // A holder arriving from the lobby has only a platform session:
        // log in on this host first, then come straight back here.
        Ok(None) => return play_login_redirect(SETUP_ROUTE),
        Err(response) => return response,
    };
    if !principal.groups.contains(&auth.access_group) {
        return lobby_redirect(platform, Denial::NoAccess);
    }
    let _lifecycle = state.lease.lifecycle.lock().await;
    let open = match session::open(&pool).await {
        Ok(open) => open,
        Err(error) => {
            tracing::warn!(%error, "failed to read the open Foundry Circle session");
            return (StatusCode::INTERNAL_SERVER_ERROR, "session lookup error").into_response();
        }
    };
    let Some(open) = open else {
        return lobby_redirect(platform, Denial::NoSession);
    };
    let driving = open.holder == principal.subject || principal.is_admin(&auth.admin_group);
    if !driving || open.phase != SessionPhase::Setup {
        return lobby_redirect(platform, Denial::SetupOnly);
    }
    if !state.lease.enabled() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "session controls are not configured",
        )
            .into_response();
    }
    let session_id = match state.lease.open_setup().await {
        Ok(session_id) => session_id,
        Err(error) => {
            tracing::warn!(%error, "Foundry refused the Setup login");
            return (StatusCode::BAD_GATEWAY, "Foundry did not open Setup").into_response();
        }
    };
    // A second, broker-only admin session: adoption uses it to take over a GM
    // once the holder launches. It never reaches a browser or the driver.
    match state.lease.open_setup().await {
        Ok(adoption_session) => state.lease.remember_bootstrap(open.id, adoption_session),
        Err(error) => {
            tracing::warn!(
                %error,
                "Foundry did not open the broker's adoption session; adoption will need a relaunch"
            );
        }
    }
    if let Err(error) = session::insert_audit(
        &pool,
        Some(&principal.subject),
        "session.setup_access",
        "ok",
        json!({"sessionId": open.id}),
    )
    .await
    {
        tracing::warn!(%error, "failed to write the Foundry Circle Setup audit entry");
    }
    setup_page(&session_id)
}

#[derive(Debug, Default, Deserialize)]
pub struct EnterQuery {
    pub r#as: Option<String>,
}

/// `GET /_circle/enter`: map the signed-in member to a Foundry user and relay
/// a fresh non-admin session cookie for it. Passing `?as=gm` lets an admin
/// join an ongoing session with GM privileges without transferring the lease.
pub async fn enter(
    State(state): State<AppState>,
    Query(query): Query<EnterQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(auth) = state.auth.as_ref() else {
        return (StatusCode::SERVICE_UNAVAILABLE, "OIDC is not configured").into_response();
    };
    let Some(platform) = state.console.platform_url.as_deref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "the lobby is not configured",
        )
            .into_response();
    };
    let as_gm = match query.r#as.as_deref() {
        None => false,
        Some("gm") => true,
        Some(_) => return lobby_redirect(platform, Denial::SetupOnly),
    };
    let Some(pool) = state.database.pool().await else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "database is not configured",
        )
            .into_response();
    };
    let principal = match play_principal(&state, auth, &pool, &headers, platform).await {
        Ok(Some(principal)) => principal,
        Ok(None) => return play_login_redirect(if as_gm { ENTER_GM_ROUTE } else { ENTER_ROUTE }),
        Err(response) => return response,
    };
    if !principal.groups.contains(&auth.access_group) {
        return lobby_redirect(platform, Denial::NoAccess);
    }
    if as_gm && !principal.is_admin(&auth.admin_group) {
        return lobby_redirect(platform, Denial::SetupOnly);
    }
    let open = match session::open(&pool).await {
        Ok(open) => open,
        Err(error) => {
            tracing::warn!(%error, "failed to read the open Foundry Circle session");
            return (StatusCode::INTERNAL_SERVER_ERROR, "session lookup error").into_response();
        }
    };
    let Some(open) = open else {
        return lobby_redirect(platform, Denial::NoSession);
    };
    if open.phase != SessionPhase::Running {
        return lobby_redirect(platform, Denial::NoSession);
    }
    if !open.adopted {
        return lobby_redirect(platform, Denial::NotAdopted);
    }
    let (Some(world), Some(base_url)) = (
        open.world_id.as_deref(),
        state.console.foundry_url.as_deref(),
    ) else {
        return (StatusCode::SERVICE_UNAVAILABLE, "Foundry is not configured").into_response();
    };
    let display_name = principal
        .display_name
        .clone()
        .or_else(|| principal.email.clone())
        .unwrap_or_else(|| principal.subject.clone());
    // Serialize simultaneous player joins in memory before opening a
    // PostgreSQL transaction, then lock the lease row inside `adoption::enter`
    // so the role is decided from the locked row.
    let _enter = state.lease.enter_lock.lock().await;
    let (session_id, is_holder) = match adoption::enter(
        &pool,
        state.driver.as_ref(),
        base_url,
        open.id,
        &principal.subject,
        &display_name,
        world,
        as_gm,
    )
    .await
    {
        Ok(entered) => entered,
        Err(error) => {
            tracing::warn!(code = error.code(), "Foundry Circle entry was refused");
            return (error.status(), error.code()).into_response();
        }
    };
    if is_holder {
        state.lease.touch(&pool, &principal.subject).await;
    }
    handoff_page(
        &session_id,
        "/game",
        "Opening Foundry",
        "Continue to Foundry",
    )
}

/// Foundry's cookie is `SameSite=Strict`, and a 302 at the end of a redirect
/// chain that began at Rauthy would drop it. This page sets the cookie and
/// navigates to the target as a new same-site navigation.
fn setup_page(session_id: &str) -> Response {
    handoff_page(
        session_id,
        "/setup",
        "Opening Foundry Setup",
        "Continue to Foundry Setup",
    )
}

fn handoff_page(session_id: &str, path: &str, title: &str, label: &str) -> Response {
    let Ok(cookie) = HeaderValue::try_from(format!(
        "session={session_id}; Path=/; HttpOnly; Secure; SameSite=Strict"
    )) else {
        return (
            StatusCode::BAD_GATEWAY,
            "Foundry sent an invalid session cookie",
        )
            .into_response();
    };
    let mut response = Html(format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta http-equiv=\"refresh\" content=\"0;url={path}\">\
<title>{title}</title></head>\
<body><p><a href=\"{path}\">{label}</a></p></body></html>"
    ))
    .into_response();
    let headers = response.headers_mut();
    headers.insert(header::SET_COOKIE, cookie);
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static("no-referrer"),
    );
    response
}

fn forwarded<'a>(headers: &'a HeaderMap, name: &'static str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

/// The play-host session row behind this request, if any.
async fn play_row(
    pool: &PgPool,
    headers: &HeaderMap,
) -> Result<Option<auth::SessionRow>, sqlx::Error> {
    let Some(token) = auth::cookie(headers, PLAY_SESSION_COOKIE) else {
        return Ok(None);
    };
    let hash = SessionToken::hash_value(token);
    auth::session_row(pool, &hash, LoginHost::Play.kind()).await
}

/// What `/_circle/setup` and `/_circle/enter` do with one revalidation answer.
/// It is the gate's table, except that a browser without a usable session logs
/// in on this host instead of being sent to the lobby signed out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlaySession {
    /// The identity is valid: the route may continue.
    Valid,
    /// No usable session (none, or a legacy row invalidated here): log in.
    Login,
    /// The identity is gone: revoke the subject and send it to the lobby.
    Revoke,
    /// Rauthy cannot answer: refuse this request for now.
    Unavailable,
}

fn play_session(outcome: auth::Revalidation) -> PlaySession {
    match outcome {
        auth::Revalidation::Valid => PlaySession::Valid,
        auth::Revalidation::Revoked => PlaySession::Revoke,
        auth::Revalidation::Stale => PlaySession::Login,
        auth::Revalidation::Unavailable => PlaySession::Unavailable,
    }
}

/// The revalidated play-host principal behind this request (D5). Setup and
/// enter hand out Foundry credentials, so a removed or disabled identity must
/// not reach either: they share this check with the gate's revalidation, never
/// trusting the stored row on its own. `Ok(None)` is a signed-out request the
/// caller sends to this host's login; `Err` is a response it must return as-is.
#[allow(
    clippy::result_large_err,
    reason = "the error is the axum response returned as-is; boxing it only adds noise"
)]
async fn play_principal(
    state: &AppState,
    auth: &auth::AuthState,
    pool: &PgPool,
    headers: &HeaderMap,
    platform: &str,
) -> Result<Option<Principal>, Response> {
    let row = match play_row(pool, headers).await {
        Ok(row) => row,
        Err(error) => {
            tracing::warn!(%error, "failed to resolve a play-host session");
            return Err((StatusCode::INTERNAL_SERVER_ERROR, "session lookup error").into_response());
        }
    };
    let Some(row) = row else {
        return Ok(None);
    };
    let outcome = auth::revalidate(auth, &state.lease, pool, &row).await;
    match play_session(outcome.outcome()) {
        PlaySession::Valid => Ok(outcome.principal()),
        PlaySession::Login => {
            // A row from before tokens were stored cannot be revalidated: sign
            // this browser out and let it log in again.
            auth::invalidate_session(&state.lease, pool, &row.token_hash).await;
            Ok(None)
        }
        PlaySession::Revoke => {
            let cleanup =
                auth::revoke_subject(state, &row.principal.subject, auth::RevokeReason::Revoked)
                    .await;
            Err(revoked_play_response(platform, cleanup))
        }
        PlaySession::Unavailable => {
            Err((StatusCode::SERVICE_UNAVAILABLE, "Rauthy is unavailable").into_response())
        }
    }
}

fn revoked_play_response(platform: &str, cleanup: Result<(), auth::RevokeError>) -> Response {
    if let Err(error) = cleanup {
        tracing::warn!(%error, "failed to revoke a rejected play session");
    }
    // Identity is already revoked. A 5xx would leave the WebSocket open.
    (
        AppendHeaders([(
            header::SET_COOKIE,
            auth::expired_session_cookie(LoginHost::Play),
        )]),
        lobby_redirect(platform, Denial::NoAccess),
    )
        .into_response()
}

/// The holder's way into Foundry Setup on the play host.
const SETUP_ROUTE: &str = "/_circle/setup";

/// Every player's way into the running, adopted world.
const ENTER_ROUTE: &str = "/_circle/enter";
/// An admin's way into an ongoing, adopted world as a GM.
const ENTER_GM_ROUTE: &str = "/_circle/enter?as=gm";

fn play_login_redirect(uri: &str) -> Response {
    let location = format!("/_circle/login?return_to={}", query_value(uri));
    Redirect::to(&location).into_response()
}

fn lobby_redirect(platform: &str, reason: Denial) -> Response {
    let location = format!("{platform}/api/console?reason={}", reason.code());
    Redirect::to(&location).into_response()
}

/// Percent-encode a value for a query string, leaving the path separators
/// readable.
fn query_value(value: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(byte as char);
            }
            _ => {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_out_setup_visit_logs_in_on_the_play_host_and_returns() {
        // A holder coming from the lobby has only a platform session.
        let response = play_login_redirect(SETUP_ROUTE);
        let location = response.headers()[header::LOCATION].to_str().unwrap();
        assert_eq!(location, "/_circle/login?return_to=/_circle/setup");
        assert_eq!(auth::play_return_to(Some(SETUP_ROUTE)), SETUP_ROUTE);
    }

    #[test]
    fn signed_out_admin_gm_enter_visit_preserves_query_across_login() {
        let response = play_login_redirect(ENTER_GM_ROUTE);
        let location = response.headers()[header::LOCATION].to_str().unwrap();
        assert_eq!(location, "/_circle/login?return_to=/_circle/enter%3Fas%3Dgm");
        assert_eq!(
            auth::play_return_to(Some(ENTER_GM_ROUTE)),
            ENTER_GM_ROUTE
        );
    }

    #[test]
    fn a_transition_discards_hits_and_overlapping_reads() {
        let cache = GateCache::default();
        let now = Utc::now();
        let snapshot = Snapshot {
            holder: None,
            admin: false,
            phase: Some(SessionPhase::Running),
            adopted: true,
            until: now + auth::FRESHNESS,
        };
        let (before, _) = cache.lookup("player", now);
        cache.store(before, "player".into(), snapshot.clone(), now);
        assert!(cache.lookup("player", now).1.is_some());
        assert!(cache.lookup("other", now).1.is_none());
        assert!(cache.lookup("player", snapshot.until).1.is_none());
        let change = cache.changing();
        let (during, hit) = cache.lookup("player", now);
        assert!(hit.is_none());
        cache.store(before, "player".into(), snapshot.clone(), now);
        assert!(cache.lookup("player", now).1.is_none());
        drop(change);
        cache.store(during, "player".into(), snapshot, now);
        assert!(cache.lookup("player", now).1.is_none());
    }

    fn facts<'a>(
        signed_in: bool,
        is_holder: bool,
        phase: Option<SessionPhase>,
        method: &'a str,
        uri: &'a str,
    ) -> GateFacts<'a> {
        GateFacts {
            signed_in,
            in_access_group: true,
            is_admin: false,
            is_holder,
            phase,
            adopted: true,
            method,
            uri,
        }
    }

    fn denial(facts: &GateFacts<'_>) -> Denial {
        match decide(facts) {
            Decision::Allow => panic!("expected a denial for {}", facts.uri),
            Decision::Deny(reason) => reason,
        }
    }

    fn allowed(facts: &GateFacts<'_>) -> bool {
        decide(facts) == Decision::Allow
    }

    #[test]
    fn a_signed_out_request_goes_to_the_play_login() {
        for phase in [None, Some(SessionPhase::Setup), Some(SessionPhase::Running)] {
            for is_holder in [true, false] {
                assert_eq!(
                    denial(&facts(false, is_holder, phase, "GET", "/game")),
                    Denial::SignedOut
                );
            }
        }
    }

    #[test]
    fn a_principal_outside_the_access_group_is_denied_everywhere() {
        let mut outside = facts(true, false, Some(SessionPhase::Running), "GET", "/game");
        outside.in_access_group = false;
        assert_eq!(denial(&outside), Denial::NoAccess);
        outside.is_admin = true;
        outside.is_holder = true;
        assert_eq!(denial(&outside), Denial::NoAccess);
    }

    #[test]
    fn posting_to_join_is_denied_for_everyone() {
        for phase in [Some(SessionPhase::Setup), Some(SessionPhase::Running)] {
            for is_holder in [true, false] {
                let mut facts = facts(true, is_holder, phase, "POST", "/join");
                facts.is_admin = true;
                assert_eq!(denial(&facts), Denial::JoinBlocked);
            }
        }
        // The method check is case-insensitive and ignores the query string.
        assert_eq!(
            denial(&facts(
                true,
                false,
                Some(SessionPhase::Running),
                "post",
                "/join?x=1"
            )),
            Denial::JoinBlocked
        );
        assert_eq!(
            denial(&facts(
                true,
                false,
                Some(SessionPhase::Running),
                "POST",
                "/JOIN"
            )),
            Denial::JoinBlocked
        );
        // A GET to /join is not a join and stays subject to the path rules.
        assert!(allowed(&facts(
            true,
            false,
            Some(SessionPhase::Running),
            "GET",
            "/join"
        )));
    }

    #[test]
    fn the_holder_and_admins_reach_every_path_while_the_lease_is_open() {
        for phase in [SessionPhase::Setup, SessionPhase::Running] {
            for path in ["/", "/game", "/setup", "/setup/worlds", "/auth", "/socket"] {
                assert!(
                    allowed(&facts(true, true, Some(phase), "GET", path)),
                    "holder {path} in {phase:?}"
                );
                assert!(
                    allowed(&facts(true, true, Some(phase), "POST", path)),
                    "holder POST {path} in {phase:?}"
                );
            }
        }
        let mut admin = facts(true, false, Some(SessionPhase::Setup), "GET", "/setup");
        admin.is_admin = true;
        assert!(allowed(&admin));
    }

    #[test]
    fn a_player_reaches_the_game_only_while_the_world_runs() {
        let running = Some(SessionPhase::Running);
        assert!(allowed(&facts(true, false, running, "GET", "/game")));
        assert!(allowed(&facts(true, false, running, "GET", "/join")));
        assert!(allowed(&facts(
            true,
            false,
            running,
            "GET",
            "/assets/ui/logo.webp"
        )));
        assert!(allowed(&facts(
            true,
            false,
            running,
            "GET",
            "/socket.io/?EIO=4"
        )));
        // Setup, its assets and Foundry's admin login are the holder's alone.
        assert_eq!(
            denial(&facts(true, false, running, "GET", "/setup")),
            Denial::SetupOnly
        );
        assert_eq!(
            denial(&facts(true, false, running, "GET", "/setup/worlds")),
            Denial::SetupOnly
        );
        assert_eq!(
            denial(&facts(true, false, running, "GET", "/auth")),
            Denial::SetupOnly
        );
        // A path that merely starts with the same letters is not Setup.
        assert!(allowed(&facts(true, false, running, "GET", "/setupx")));
        assert!(allowed(&facts(
            true,
            false,
            running,
            "GET",
            "/game/setup-guide"
        )));
    }

    #[test]
    fn setup_prefix_matching_is_exact_or_slash_bound() {
        let running = Some(SessionPhase::Running);
        assert_eq!(
            denial(&facts(true, false, running, "GET", "/setup/")),
            Denial::SetupOnly
        );
        assert_eq!(
            denial(&facts(true, false, running, "GET", "/setup?tab=1")),
            Denial::SetupOnly
        );
        assert_eq!(
            denial(&facts(true, false, running, "GET", "/setup/worlds?x/y")),
            Denial::SetupOnly
        );
        // Express routes case-insensitively and decodes percent escapes, so
        // the gate must match what Foundry will actually route.
        for path in ["/Setup", "/SETUP", "/%73etup", "/setup%2Fworlds"] {
            assert_eq!(
                denial(&facts(true, false, running, "GET", path)),
                Denial::SetupOnly,
                "{path}"
            );
        }
        assert!(allowed(&facts(true, false, running, "GET", "/%73etupx")));
    }

    #[test]
    fn the_ending_phase_and_a_closed_lease_admit_nobody() {
        for is_holder in [true, false] {
            let mut facts = facts(true, is_holder, Some(SessionPhase::Ending), "GET", "/game");
            facts.is_admin = true;
            assert_eq!(denial(&facts), Denial::NoSession);
        }
        assert_eq!(
            denial(&facts(true, false, None, "GET", "/game")),
            Denial::NoSession
        );
        assert_eq!(
            denial(&facts(true, true, None, "GET", "/setup")),
            Denial::SetupOnly
        );
        // A player inside another GM's setup phase has nothing to reach.
        assert_eq!(
            denial(&facts(
                true,
                false,
                Some(SessionPhase::Setup),
                "GET",
                "/game"
            )),
            Denial::NoSession
        );
        assert_eq!(
            denial(&facts(
                true,
                false,
                Some(SessionPhase::Setup),
                "GET",
                "/setup"
            )),
            Denial::SetupOnly
        );
    }

    #[test]
    fn query_strings_never_change_the_path_rules() {
        assert!(allowed(&facts(
            true,
            false,
            Some(SessionPhase::Running),
            "GET",
            "/game?foo=/setup"
        )));
        assert_eq!(
            denial(&facts(
                true,
                false,
                Some(SessionPhase::Running),
                "GET",
                "/setup?/game"
            )),
            Denial::SetupOnly
        );
        assert!(allowed(&facts(
            true,
            false,
            Some(SessionPhase::Running),
            "GET",
            "/join?action=join"
        )));
        assert_eq!(
            denial(&facts(
                true,
                false,
                Some(SessionPhase::Running),
                "POST",
                "/join?action=join"
            )),
            Denial::JoinBlocked
        );
    }

    #[test]
    fn path_normalization_matches_express_routing() {
        assert_eq!(normalized_path("/"), "/");
        assert_eq!(normalized_path("/setup?x=1"), "/setup");
        assert_eq!(normalized_path("/Setup#frag"), "/setup");
        assert_eq!(normalized_path("/%73etup"), "/setup");
        assert_eq!(normalized_path("/%2573etup"), "/%73etup");
        assert_eq!(normalized_path(""), "");
    }

    #[test]
    fn trailing_slashes_follow_the_join_and_auth_rules() {
        let running = Some(SessionPhase::Running);
        for uri in ["/join/", "/join//", "/JOIN%2f?x=1"] {
            assert_eq!(
                denial(&facts(true, true, running, "POST", uri)),
                Denial::JoinBlocked
            );
            assert!(allowed(&facts(true, false, running, "GET", uri)));
        }
        for uri in ["/auth/", "/auth//", "/AUTH%2F?x=1"] {
            assert_eq!(
                denial(&facts(true, false, running, "GET", uri)),
                Denial::SetupOnly
            );
            assert!(allowed(&facts(true, true, running, "GET", uri)));
        }
    }

    #[test]
    fn confirmed_revocation_redirects_and_clears_cookie_even_if_cleanup_fails() {
        for cleanup in [Err(sqlx::Error::PoolClosed.into()), Ok(())] {
            let response = revoked_play_response("https://lobby.example", cleanup);
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
            assert_eq!(
                response.headers()[header::LOCATION],
                "https://lobby.example/api/console?reason=no_access"
            );
            assert_eq!(
                response.headers()[header::SET_COOKIE].to_str().unwrap(),
                format!(
                    "{PLAY_SESSION_COOKIE}=; Path=/; Max-Age=0; HttpOnly; Secure; SameSite=Lax"
                )
            );
        }
    }

    #[test]
    fn an_unadopted_world_admits_only_the_holder_and_admins() {
        let running = Some(SessionPhase::Running);
        let mut player = facts(true, false, running, "GET", "/game");
        player.adopted = false;
        assert_eq!(denial(&player), Denial::NotAdopted);
        let mut holder = facts(true, true, running, "GET", "/setup");
        holder.adopted = false;
        assert!(allowed(&holder));
        let mut admin = facts(true, false, running, "GET", "/game");
        admin.adopted = false;
        admin.is_admin = true;
        assert!(allowed(&admin));
    }

    #[test]
    fn setup_and_enter_follow_the_revalidation_table() {
        // Both routes hand out Foundry credentials, so they apply the gate's
        // revalidation answer before reading the lease: a removed identity is
        // revoked and sent to the lobby, an outage is refused, a legacy row is
        // signed out, and only a valid identity proceeds.
        assert_eq!(play_session(auth::Revalidation::Valid), PlaySession::Valid);
        assert_eq!(
            play_session(auth::Revalidation::Revoked),
            PlaySession::Revoke
        );
        assert_eq!(play_session(auth::Revalidation::Stale), PlaySession::Login);
        assert_eq!(
            play_session(auth::Revalidation::Unavailable),
            PlaySession::Unavailable
        );
    }

    #[test]
    fn denial_codes_are_the_lobby_reasons() {
        assert_eq!(Denial::SignedOut.code(), "signed_out");
        assert_eq!(Denial::NoAccess.code(), "no_access");
        assert_eq!(Denial::NoSession.code(), "no_session");
        assert_eq!(Denial::SetupOnly.code(), "setup_only");
        assert_eq!(Denial::JoinBlocked.code(), "join_blocked");
        assert_eq!(Denial::NotAdopted.code(), "not_adopted");
    }

    #[test]
    fn the_login_return_path_is_query_encoded() {
        assert_eq!(query_value("/game?x=1&y=2"), "/game%3Fx%3D1%26y%3D2");
        assert_eq!(query_value("/game"), "/game");
    }

    #[test]
    fn the_setup_page_relays_strict_cookie_attributes() {
        let response = setup_page("abc123");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::SET_COOKIE],
            "session=abc123; Path=/; HttpOnly; Secure; SameSite=Strict"
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(response.headers()["referrer-policy"], "no-referrer");
        assert!(
            response.headers()[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with("text/html")
        );
    }

    #[tokio::test]
    async fn the_setup_page_navigates_itself_to_setup() {
        let response = setup_page("abc123");
        let body = axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert!(body.contains("http-equiv=\"refresh\" content=\"0;url=/setup\""));
        assert!(body.contains("href=\"/setup\""));
        assert!(!body.contains("http://"));
        assert!(!body.contains("https://"));
    }

    #[test]
    fn the_setup_page_refuses_a_header_splitting_session_id() {
        let response = setup_page("abc\r\nSet-Cookie: evil=1");
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    }
}
