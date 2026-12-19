//! HTTP: the page, the JSON API and the live chat stream.

use crate::auth::{self, Lockouts};
use crate::backend::Backend;
use crate::proto::{self, Limits, Request, SecretKind};
use crate::store::{self, Chat, Store};
use axum::extract::{ConnectInfo, Path, Query, Request as HttpRequest, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use subtle::ConstantTimeEq;
use tokio::sync::Mutex;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::ReceiverStream;

pub struct AppState {
    pub store: Store,
    pub engine: Backend,
    pub lockouts: Mutex<Lockouts>,
}

type S = State<Arc<AppState>>;

pub struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

fn bad(msg: impl Into<String>) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, msg.into())
}

/// Errors from the engine are already full sentences for the user.
fn engine_err(msg: String) -> ApiError {
    ApiError(StatusCode::BAD_GATEWAY, msg)
}

type ApiResult = Result<Json<Value>, ApiError>;

pub fn router(state: Arc<AppState>) -> Router {
    let api = Router::new()
        .route("/session", get(session))
        .route("/setup", post(setup))
        .route("/login", post(login))
        .route("/logout", post(logout))
        .route("/logout-all", post(logout_all))
        .route("/password", post(change_password))
        .route("/status", get(status))
        .route("/limits", axum::routing::put(set_limits))
        .route("/accounts/{kind}", post(connect_account).delete(disconnect_account))
        .route("/repos", get(repos))
        .route("/chats", get(list_chats).post(create_chat))
        .route("/chats/{id}", axum::routing::patch(rename_chat).delete(delete_chat))
        .route("/chats/{id}/messages", post(send_message))
        .route("/chats/{id}/stop", post(stop_chat))
        .route("/chats/{id}/publish", post(publish_chat))
        .route("/chats/{id}/events", get(chat_events))
        .fallback(|| async { ApiError(StatusCode::NOT_FOUND, "There's nothing here.".into()) })
        .layer(middleware::from_fn_with_state(state.clone(), api_gate));

    Router::new()
        .nest("/api", api)
        .route("/", get(|| asset("index.html", "text/html; charset=utf-8", include_str!("../web/index.html"))))
        .route("/app.js", get(|| asset("app.js", "text/javascript; charset=utf-8", include_str!("../web/app.js"))))
        .route("/app.css", get(|| asset("app.css", "text/css; charset=utf-8", include_str!("../web/app.css"))))
        .route("/icon.svg", get(|| asset("icon.svg", "image/svg+xml", include_str!("../web/icon.svg"))))
        .fallback(|| async { (StatusCode::NOT_FOUND, "Not found") })
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

/// The interface is built into the binary. Debug builds read `web/` from disk
/// instead, so changes show up on reload without restarting `cargo run`.
async fn asset(_name: &'static str, kind: &'static str, body: &'static str) -> Response {
    #[cfg(debug_assertions)]
    let body = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("web").join(_name))
        .unwrap_or_else(|_| body.to_string());
    ([(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, "no-cache")], body).into_response()
}

async fn security_headers(req: HttpRequest, next: Next) -> Response {
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    let set = |h: &mut HeaderMap, k: &'static str, v: &'static str| {
        h.insert(k, HeaderValue::from_static(v));
    };
    set(
        h,
        "content-security-policy",
        "default-src 'self'; img-src 'self' data:; style-src 'self'; script-src 'self'; connect-src 'self'; \
         frame-ancestors 'none'; base-uri 'none'; object-src 'none'; form-action 'none'",
    );
    set(h, "x-content-type-options", "nosniff");
    set(h, "x-frame-options", "DENY");
    set(h, "referrer-policy", "no-referrer");
    set(h, "cross-origin-opener-policy", "same-origin");
    set(h, "cross-origin-resource-policy", "same-origin");
    set(h, "permissions-policy", "camera=(), microphone=(), geolocation=(), payment=()");
    res
}

/// The visitor's address. Behind AutoNode's proxy (a loopback peer), the
/// last `X-Forwarded-For` entry is the one the proxy itself added.
fn client_ip(peer: SocketAddr, headers: &HeaderMap) -> IpAddr {
    if peer.ip().is_loopback()
        && let Some(ip) = headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit(',').next())
            .and_then(|v| v.trim().parse().ok())
    {
        return ip;
    }
    peer.ip()
}

fn is_https(headers: &HeaderMap) -> bool {
    headers.get("x-forwarded-proto").and_then(|v| v.to_str().ok()) == Some("https")
}

async fn signed_in(s: &AppState, headers: &HeaderMap) -> bool {
    let Some(v) = auth::cookie_value(headers) else { return false };
    let secret = s.store.settings.lock().await.session_secret.clone();
    auth::valid_session(&secret, &v, store::now())
}

/// Every API call: changes need our own header and a same-site origin
/// (cross-site pages can't send either), and everything but signing in needs a session.
async fn api_gate(State(s): S, req: HttpRequest, next: Next) -> Response {
    let open = matches!(req.uri().path(), "/session" | "/setup" | "/login");
    if req.method() != Method::GET && req.method() != Method::HEAD {
        let h = req.headers();
        if h.get("x-workshop").and_then(|v| v.to_str().ok()) != Some("1") {
            return ApiError(StatusCode::FORBIDDEN, "Requests must come from the Workshop page.".into())
                .into_response();
        }
        if let (Some(origin), Some(host)) = (h.get(header::ORIGIN), h.get(header::HOST)) {
            let origin = origin.to_str().unwrap_or("");
            let host = host.to_str().unwrap_or("");
            let origin_host = origin.split_once("://").map(|(_, r)| r).unwrap_or("");
            if origin_host != host {
                return ApiError(StatusCode::FORBIDDEN, "Requests must come from the Workshop page.".into())
                    .into_response();
            }
        }
    }
    if !open && !signed_in(&s, req.headers()).await {
        return ApiError(StatusCode::UNAUTHORIZED, "Sign in first.".into()).into_response();
    }
    let mut res = next.run(req).await;
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

// ---------- signing in ----------

async fn session(State(s): S, headers: HeaderMap) -> ApiResult {
    let setup_needed = s.store.settings.lock().await.password_hash.is_none();
    Ok(Json(json!({
        "setup_needed": setup_needed,
        "signed_in": !setup_needed && signed_in(&s, &headers).await,
        "preview": s.engine.is_preview(),
    })))
}

#[derive(Deserialize)]
struct SetupBody {
    code: String,
    password: String,
}

fn session_cookie(secret: &str, headers: &HeaderMap) -> String {
    auth::set_cookie(&auth::new_session(secret, store::now()), is_https(headers), auth::SESSION_DAYS * 86_400)
}

async fn too_many(s: &AppState, ip: IpAddr) -> Result<(), ApiError> {
    if let Some(wait) = s.lockouts.lock().await.wait(ip) {
        let mins = wait.as_secs().div_ceil(60);
        return Err(ApiError(
            StatusCode::TOO_MANY_REQUESTS,
            format!("Too many wrong tries. Wait {mins} minute{} and try again.", if mins == 1 { "" } else { "s" }),
        ));
    }
    Ok(())
}

async fn setup(
    State(s): S,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(b): Json<SetupBody>,
) -> Result<Response, ApiError> {
    let ip = client_ip(peer, &headers);
    too_many(&s, ip).await?;
    let mut st = s.store.settings.lock().await;
    if st.password_hash.is_some() {
        return Err(ApiError(StatusCode::CONFLICT, "Workshop is already set up. Sign in instead.".into()));
    }
    let want = st.setup_code.clone().unwrap_or_default();
    let got = b.code.trim().to_uppercase();
    if want.is_empty() || !bool::from(want.as_bytes().ct_eq(got.as_bytes())) {
        s.lockouts.lock().await.failed(ip);
        return Err(bad(
            "That setup code is wrong. It's in Workshop's log in AutoNode, and in setup-code.txt in DATA_DIR.",
        ));
    }
    if let Some(p) = auth::password_problem(&b.password) {
        return Err(bad(p));
    }
    let pw = b.password.clone();
    let hash = tokio::task::spawn_blocking(move || auth::hash_password(&pw)).await.map_err(|e| bad(e.to_string()))?;
    let mut next = st.clone();
    next.password_hash = Some(hash.map_err(bad)?);
    next.setup_code = None;
    s.store.write_settings(&next).map_err(bad)?;
    *st = next.clone();
    let _ = std::fs::remove_file(crate::data_dir().join("setup-code.txt"));
    s.lockouts.lock().await.succeeded(ip);
    let cookie = session_cookie(&next.session_secret, &headers);
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({ "ok": true }))).into_response())
}

#[derive(Deserialize)]
struct LoginBody {
    password: String,
}

async fn login(
    State(s): S,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(b): Json<LoginBody>,
) -> Result<Response, ApiError> {
    let ip = client_ip(peer, &headers);
    too_many(&s, ip).await?;
    let (hash, secret) = {
        let st = s.store.settings.lock().await;
        (st.password_hash.clone(), st.session_secret.clone())
    };
    let Some(hash) = hash else {
        return Err(bad("Workshop isn't set up yet. Reload the page."));
    };
    let pw = b.password;
    let ok = tokio::task::spawn_blocking(move || auth::verify_password(&pw, &hash)).await.unwrap_or(false);
    if !ok {
        s.lockouts.lock().await.failed(ip);
        return Err(ApiError(StatusCode::UNAUTHORIZED, "That password is wrong.".into()));
    }
    s.lockouts.lock().await.succeeded(ip);
    let cookie = session_cookie(&secret, &headers);
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({ "ok": true }))).into_response())
}

async fn logout(headers: HeaderMap) -> Response {
    let cookie = auth::set_cookie("", is_https(&headers), 0);
    ([(header::SET_COOKIE, cookie)], Json(json!({ "ok": true }))).into_response()
}

async fn rotate_secret(s: &AppState) -> Result<String, ApiError> {
    let mut st = s.store.settings.lock().await;
    let mut next = st.clone();
    next.session_secret = store::random_hex(32);
    s.store.write_settings(&next).map_err(bad)?;
    *st = next;
    Ok(st.session_secret.clone())
}

async fn logout_all(State(s): S, headers: HeaderMap) -> Result<Response, ApiError> {
    rotate_secret(&s).await?;
    Ok(logout(headers).await)
}

#[derive(Deserialize)]
struct PasswordBody {
    current: String,
    new: String,
}

async fn change_password(
    State(s): S,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(b): Json<PasswordBody>,
) -> Result<Response, ApiError> {
    let ip = client_ip(peer, &headers);
    too_many(&s, ip).await?;
    let hash = s.store.settings.lock().await.password_hash.clone().unwrap_or_default();
    let cur = b.current;
    if !tokio::task::spawn_blocking(move || auth::verify_password(&cur, &hash)).await.unwrap_or(false) {
        s.lockouts.lock().await.failed(ip);
        return Err(ApiError(StatusCode::UNAUTHORIZED, "The current password is wrong.".into()));
    }
    if let Some(p) = auth::password_problem(&b.new) {
        return Err(bad(p));
    }
    let new = b.new;
    let hash = tokio::task::spawn_blocking(move || auth::hash_password(&new))
        .await
        .map_err(|e| bad(e.to_string()))?
        .map_err(bad)?;
    {
        let mut st = s.store.settings.lock().await;
        let mut next = st.clone();
        next.password_hash = Some(hash);
        next.session_secret = store::random_hex(32);
        s.store.write_settings(&next).map_err(bad)?;
        *st = next;
    }
    // Everyone else is signed out; this browser gets a fresh session.
    let secret = s.store.settings.lock().await.session_secret.clone();
    let cookie = session_cookie(&secret, &headers);
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({ "ok": true }))).into_response())
}

// ---------- settings ----------

async fn status(State(s): S) -> ApiResult {
    let limits = s.store.settings.lock().await.limits;
    let (engine, engine_error) = match s.engine.call(Request::Status).await {
        Ok(v) => (v, Value::Null),
        Err(e) => (Value::Null, Value::String(e)),
    };
    Ok(Json(json!({
        "version": proto::VERSION,
        "preview": s.engine.is_preview(),
        "limits": limits,
        "engine": engine,
        "engine_error": engine_error,
    })))
}

async fn set_limits(State(s): S, Json(l): Json<Limits>) -> ApiResult {
    // The engine clamps to what the machine has; keep what we store within it too.
    let ceiling: Option<Limits> =
        s.engine.call(Request::Status).await.ok().and_then(|v| serde_json::from_value(v["ceiling"].clone()).ok());
    let c =
        ceiling.unwrap_or(Limits { mem_mb: 65536, cpus: 64.0, disk_mb: 1 << 20, max_parallel: 8, idle_minutes: 240 });
    if !l.cpus.is_finite() {
        return Err(bad("Processor threads must be a number."));
    }
    let l = Limits {
        mem_mb: l.mem_mb.clamp(512, c.mem_mb),
        cpus: l.cpus.round().clamp(1.0, c.cpus),
        disk_mb: l.disk_mb.clamp(1024, c.disk_mb),
        max_parallel: l.max_parallel.clamp(1, c.max_parallel),
        idle_minutes: l.idle_minutes.clamp(1, c.idle_minutes),
    };
    let mut st = s.store.settings.lock().await;
    let mut next = st.clone();
    next.limits = l;
    s.store.write_settings(&next).map_err(bad)?;
    *st = next;
    Ok(Json(json!({ "limits": l })))
}

fn kind_of(k: &str) -> Result<SecretKind, ApiError> {
    match k {
        "claude" => Ok(SecretKind::Claude),
        "github" => Ok(SecretKind::Github),
        _ => Err(ApiError(StatusCode::NOT_FOUND, "There's no such account type.".into())),
    }
}

#[derive(Deserialize)]
struct TokenBody {
    token: String,
}

async fn connect_account(State(s): S, Path(k): Path<String>, Json(b): Json<TokenBody>) -> ApiResult {
    let kind = kind_of(&k)?;
    let v = s.engine.call(Request::SetSecret { kind, value: b.token }).await.map_err(engine_err)?;
    Ok(Json(v))
}

async fn disconnect_account(State(s): S, Path(k): Path<String>) -> ApiResult {
    let kind = kind_of(&k)?;
    s.engine.call(Request::ClearSecret { kind }).await.map_err(engine_err)?;
    Ok(Json(json!({ "ok": true })))
}

async fn repos(State(s): S) -> ApiResult {
    Ok(Json(s.engine.call(Request::Repos).await.map_err(engine_err)?))
}

// ---------- chats ----------

async fn list_chats(State(s): S) -> ApiResult {
    let chats = s.store.chats.lock().await.clone();
    Ok(Json(json!(chats)))
}

#[derive(Deserialize)]
struct NewChat {
    #[serde(default)]
    repo: Option<String>,
}

async fn create_chat(State(s): S, Json(b): Json<NewChat>) -> ApiResult {
    let repo = b.repo.map(|r| r.trim().to_string()).filter(|r| !r.is_empty());
    if let Some(r) = &repo
        && !proto::valid_repo(r)
    {
        return Err(bad("That isn't a GitHub repository name."));
    }
    let now = store::now();
    let chat = Chat {
        id: store::random_hex(8),
        title: repo
            .as_deref()
            .map(|r| r.split('/').nth(1).unwrap_or(r).to_string())
            .unwrap_or_else(|| "New chat".into()),
        repo,
        created: now,
        updated: now,
    };
    let mut chats = s.store.chats.lock().await;
    let mut next = chats.clone();
    next.insert(0, chat.clone());
    s.store.write_chats(&next).map_err(bad)?;
    *chats = next;
    Ok(Json(json!(chat)))
}

async fn find_chat(s: &AppState, id: &str) -> Result<Chat, ApiError> {
    if !proto::valid_chat_id(id) {
        return Err(ApiError(StatusCode::NOT_FOUND, "That chat doesn't exist.".into()));
    }
    s.store
        .chats
        .lock()
        .await
        .iter()
        .find(|c| c.id == id)
        .cloned()
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "That chat doesn't exist. It may have been deleted.".into()))
}

/// Change one chat in the list and save it.
async fn update_chat(s: &AppState, id: &str, f: impl FnOnce(&mut Chat)) -> Result<Chat, ApiError> {
    let mut chats = s.store.chats.lock().await;
    let mut next = chats.clone();
    let c = next
        .iter_mut()
        .find(|c| c.id == id)
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "That chat doesn't exist.".into()))?;
    f(c);
    let out = c.clone();
    s.store.write_chats(&next).map_err(bad)?;
    *chats = next;
    Ok(out)
}

#[derive(Deserialize)]
struct Rename {
    title: String,
}

async fn rename_chat(State(s): S, Path(id): Path<String>, Json(b): Json<Rename>) -> ApiResult {
    find_chat(&s, &id).await?;
    let title: String = b.title.trim().chars().take(80).collect();
    if title.is_empty() {
        return Err(bad("Give the chat a name."));
    }
    Ok(Json(json!(update_chat(&s, &id, |c| c.title = title).await?)))
}

async fn delete_chat(State(s): S, Path(id): Path<String>) -> ApiResult {
    find_chat(&s, &id).await?;
    s.engine.call(Request::Delete { chat: id.clone() }).await.map_err(engine_err)?;
    let mut chats = s.store.chats.lock().await;
    let next: Vec<Chat> = chats.iter().filter(|c| c.id != id).cloned().collect();
    s.store.write_chats(&next).map_err(bad)?;
    *chats = next;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct Message {
    text: String,
}

fn title_from(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("New chat");
    let mut t: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        t.push('…');
    }
    t
}

async fn send_message(State(s): S, Path(id): Path<String>, Json(b): Json<Message>) -> ApiResult {
    let chat = find_chat(&s, &id).await?;
    let text = b.text.trim().to_string();
    if text.is_empty() {
        return Err(bad("Write a message first."));
    }
    let limits = s.store.settings.lock().await.limits;
    s.engine
        .call(Request::Send { chat: id.clone(), text: text.clone(), repo: chat.repo.clone(), limits })
        .await
        .map_err(engine_err)?;
    let first = chat.created == chat.updated;
    let c = update_chat(&s, &id, |c| {
        c.updated = store::now();
        if first && c.repo.is_none() {
            c.title = title_from(&text);
        }
    })
    .await?;
    Ok(Json(json!(c)))
}

async fn stop_chat(State(s): S, Path(id): Path<String>) -> ApiResult {
    find_chat(&s, &id).await?;
    s.engine.call(Request::Stop { chat: id }).await.map_err(engine_err)?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct PublishBody {
    #[serde(default)]
    title: String,
    #[serde(default)]
    body: String,
}

async fn publish_chat(State(s): S, Path(id): Path<String>, Json(b): Json<PublishBody>) -> ApiResult {
    let chat = find_chat(&s, &id).await?;
    let title = if b.title.trim().is_empty() { chat.title.clone() } else { b.title.chars().take(200).collect() };
    let body: String = b.body.chars().take(20_000).collect();
    Ok(Json(s.engine.call(Request::Publish { chat: id, title, body }).await.map_err(engine_err)?))
}

#[derive(Deserialize)]
struct From {
    #[serde(default)]
    from: u64,
}

async fn chat_events(
    State(s): S,
    Path(id): Path<String>,
    Query(q): Query<From>,
    headers: HeaderMap,
) -> Result<Sse<impl tokio_stream::Stream<Item = Result<Event, Infallible>>>, ApiError> {
    find_chat(&s, &id).await?;
    // After a dropped connection the browser sends the last event number it got.
    let resumed =
        headers.get("last-event-id").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok()).map(|n| n + 1);
    let from = resumed.map_or(q.from, |r| r.max(q.from));
    let rx = s.engine.events(&id, from).await;
    let stream = ReceiverStream::new(rx).filter_map(|v| {
        if let Some(ev) = v.get("event") {
            let n = ev["n"].as_u64().unwrap_or(0);
            Some(Ok(Event::default().event("ev").id(n.to_string()).data(ev.to_string())))
        } else if v.get("ready").is_some() {
            Some(Ok(Event::default().event("ready").data(v.to_string())))
        } else {
            v.get("error").map(|e| Ok(Event::default().event("problem").data(e.to_string())))
        }
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}
