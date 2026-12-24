use super::protocol::{error, notification, result, Message, INVALID_REQUEST, METHOD_NOT_FOUND};
use anyhow::{Context, Result};
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use tokio::sync::{broadcast, Mutex};
use tokio::task::JoinHandle;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

use super::access_log::log_http_event;

type SubscriptionKey = (String, String);
type SubscriptionTasks = Arc<Mutex<HashMap<SubscriptionKey, JoinHandle<()>>>>;
type ActorChannels = Arc<Mutex<HashMap<String, broadcast::Sender<Value>>>>;

const MAX_SUBSCRIPTIONS_PER_ACTOR: usize = 64;

#[derive(Clone)]
pub(super) struct HttpState {
    subscriptions: HttpSubscriptions,
    pub(super) auth: Option<super::auth::AuthState>,
}

#[derive(Clone, Default)]
pub(super) struct HttpSubscriptions {
    tasks: SubscriptionTasks,
    channels: ActorChannels,
}

pub(super) async fn serve(args: super::McpArgs) -> Result<()> {
    let addr = SocketAddr::new(args.host.parse::<IpAddr>()?, args.port);
    let path = normalize_path(&args.path)?;
    let auth = auth_state(&args, &path)?;
    if !addr.ip().is_loopback() && auth.is_none() {
        anyhow::bail!(
            "refusing to bind MCP HTTP on non-loopback address {} without --oauth",
            addr.ip()
        );
    }
    let state = HttpState {
        subscriptions: HttpSubscriptions::default(),
        auth,
    };
    let app = Router::new()
        .route("/", get(root_health))
        .merge(super::auth_routes::routes())
        .route(&path, post(post_mcp).get(get_mcp).options(options_mcp))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let local = listener.local_addr()?;
    eprintln!(
        "[mosaico] MCP HTTP listening on http://{}:{}{}",
        local.ip(),
        local.port(),
        path
    );
    eprintln!(
        "[mosaico] ChatGPT requires HTTPS; tunnel this endpoint and use https://<host>{path}"
    );
    axum::serve(listener, app)
        .await
        .context("serving MCP HTTP endpoint")
}

async fn post_mcp(
    State(state): State<HttpState>,
    headers: HeaderMap,
    Json(value): Json<Value>,
) -> Response {
    let message = match serde_json::from_value::<Message>(value) {
        Ok(message) => message,
        Err(err) => {
            log_http_event("post_parse_error", &headers, None, &Value::Null);
            return json_response(
                StatusCode::BAD_REQUEST,
                error(
                    Value::Null,
                    super::protocol::PARSE_ERROR,
                    format!("{err:#}"),
                ),
            );
        }
    };
    log_http_event("post", &headers, message.method.as_deref(), &message.params);
    let Some(method) = message.method.as_deref() else {
        return StatusCode::ACCEPTED.into_response();
    };
    let scope = required_scope(method, &message.params);
    let authenticated = match state.require_auth(&headers, scope) {
        Ok(authenticated) => authenticated,
        Err(response) => return *response,
    };
    if message.is_notification() {
        return StatusCode::ACCEPTED.into_response();
    }
    let Some(id) = message.id.clone() else {
        return json_response(
            StatusCode::BAD_REQUEST,
            error(Value::Null, INVALID_REQUEST, "request id is required"),
        );
    };
    let caller = match authenticated {
        Some(authenticated) => match super::caller::resolve(
            state.auth.as_ref().expect("authenticated state"),
            &authenticated,
            &headers,
            &message.params,
            scope == "mosaico:write",
        )
        .await
        {
            Ok(caller) => Some(caller),
            Err(err) => {
                return json_response(
                    StatusCode::OK,
                    error(id, super::protocol::INVALID_PARAMS, format!("{err:#}")),
                )
            }
        },
        None => None,
    };
    let response = dispatch_http(&state, method, &message.params, id, caller.as_deref()).await;
    json_response(StatusCode::OK, response)
}

async fn root_health(headers: HeaderMap) -> impl IntoResponse {
    log_http_event("root", &headers, None, &Value::Null);
    Json(json!({ "ok": true, "name": "mosaico MCP", "mcp": "/mcp" }))
}

async fn get_mcp(State(state): State<HttpState>, headers: HeaderMap) -> impl IntoResponse {
    log_http_event("sse_get", &headers, None, &Value::Null);
    let authenticated = match state.require_auth(&headers, "mosaico:read") {
        Ok(authenticated) => authenticated,
        Err(response) => return *response,
    };
    let actor = match authenticated {
        Some(authenticated) => match super::caller::resolve(
            state.auth.as_ref().expect("authenticated state"),
            &authenticated,
            &headers,
            &Value::Null,
            false,
        )
        .await
        {
            Ok(actor) => actor,
            Err(err) => {
                return json_response(
                    StatusCode::BAD_REQUEST,
                    error(
                        Value::Null,
                        super::protocol::INVALID_PARAMS,
                        format!("{err:#}"),
                    ),
                );
            }
        },
        None => String::new(),
    };
    let rx = state.subscriptions.subscribe_actor(&actor).await;
    let stream = BroadcastStream::new(rx).filter_map(|value| match value {
        Ok(value) => Some(Ok::<_, Infallible>(
            Event::default().data(value.to_string()),
        )),
        Err(_) => None,
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

async fn options_mcp(headers: HeaderMap) -> Response {
    log_http_event("options", &headers, None, &Value::Null);
    (StatusCode::NO_CONTENT, cors_headers()).into_response()
}

impl HttpState {
    fn require_auth(
        &self,
        headers: &HeaderMap,
        scope: &str,
    ) -> std::result::Result<Option<super::auth::Authenticated>, Box<Response>> {
        match &self.auth {
            Some(auth) => auth.verify(headers, scope).map(Some),
            None => Ok(None),
        }
    }
}

fn auth_state(
    args: &super::McpArgs,
    resource_path: &str,
) -> Result<Option<super::auth::AuthState>> {
    if !args.oauth {
        return Ok(None);
    }
    let public_url = args
        .public_url
        .clone()
        .context("--public-url is required with --oauth")?;
    super::auth::AuthState::new(public_url, resource_path).map(Some)
}

fn required_scope(method: &str, params: &Value) -> &'static str {
    if method == "tools/call" {
        let tool = params
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if super::catalog::requires_write(tool) {
            return "mosaico:write";
        }
    }
    "mosaico:read"
}

async fn dispatch_http(
    state: &HttpState,
    method: &str,
    params: &Value,
    id: Value,
    caller: Option<&str>,
) -> Value {
    match method {
        "initialize" => result(id, super::initialize(params)),
        "ping" => result(id, json!({})),
        "tools/list" => result(id, super::tools::list()),
        "tools/call" => match super::tools::call_as(params, caller).await {
            Ok(value) => result(id, value),
            Err(err) => error(id, super::protocol::INVALID_PARAMS, format!("{err:#}")),
        },
        "resources/list" => result(id, super::resources::list()),
        "resources/templates/list" => result(id, super::resources::templates()),
        "resources/read" => match super::resources::read_as(params, caller).await {
            Ok(value) => result(id, value),
            Err(err) => error(id, super::protocol::INVALID_PARAMS, format!("{err:#}")),
        },
        "resources/subscribe" => match state.subscriptions.add(params, caller).await {
            Ok(()) => result(id, json!({})),
            Err(err) => error(id, super::protocol::INVALID_PARAMS, format!("{err:#}")),
        },
        "resources/unsubscribe" => match state.subscriptions.remove(params, caller).await {
            Ok(()) => result(id, json!({})),
            Err(err) => error(id, super::protocol::INVALID_PARAMS, format!("{err:#}")),
        },
        other => error(id, METHOD_NOT_FOUND, format!("unknown method: {other}")),
    }
}

impl HttpSubscriptions {
    async fn sender_for(&self, actor: &str) -> broadcast::Sender<Value> {
        let mut channels = self.channels.lock().await;
        channels
            .entry(actor.to_string())
            .or_insert_with(|| broadcast::channel(128).0)
            .clone()
    }

    async fn subscribe_actor(&self, actor: &str) -> broadcast::Receiver<Value> {
        self.sender_for(actor).await.subscribe()
    }

    async fn add(&self, params: &Value, caller: Option<&str>) -> Result<()> {
        let uri = super::protocol::required_string(params, "uri")?;
        let channel = super::resources::subscription_channel(&uri)?;
        let actor = caller.unwrap_or_default().to_string();
        let key = (actor.clone(), uri.clone());
        let tx = self.sender_for(&actor).await;
        let mut tasks = self.tasks.lock().await;
        tasks.retain(|_, handle| !handle.is_finished());
        if tasks.contains_key(&key) {
            return Ok(());
        }
        let actor_count = tasks.keys().filter(|(a, _)| a == &actor).count();
        if actor_count >= MAX_SUBSCRIPTIONS_PER_ACTOR {
            anyhow::bail!("actor subscription limit ({MAX_SUBSCRIPTIONS_PER_ACTOR}) reached");
        }
        tasks.insert(key, tokio::spawn(run_subscription(uri, channel, actor, tx)));
        Ok(())
    }

    async fn remove(&self, params: &Value, caller: Option<&str>) -> Result<()> {
        let uri = super::protocol::required_string(params, "uri")?;
        let key = (caller.unwrap_or_default().to_string(), uri);
        if let Some(task) = self.tasks.lock().await.remove(&key) {
            task.abort();
        }
        Ok(())
    }
}

async fn run_subscription(
    uri: String,
    channel: Option<String>,
    actor: String,
    tx: broadcast::Sender<Value>,
) {
    let params = json!({ "channel": channel, "backfill": 0, "session": actor });
    let note_uri = uri.clone();
    let stream_result = async {
        let mut client = crate::daemon::client::Client::connect_or_spawn_as(
            crate::daemon::protocol::CallerKind::Mcp,
        )
        .await?;
        client
            .stream("tail", params, move |item| {
                if super::resources::event_updates_status_resource(&item) {
                    let note = notification(
                        "notifications/resources/updated",
                        json!({ "uri": note_uri.clone() }),
                    );
                    let _ = tx.send(note);
                }
            })
            .await
    }
    .await;
    if let Err(err) = stream_result {
        eprintln!("[mosaico mcp] HTTP subscription ended: {err:#}");
    }
}

fn normalize_path(path: &str) -> Result<String> {
    let path = path.trim();
    if path.is_empty() {
        anyhow::bail!("MCP HTTP path must not be empty");
    }
    Ok(if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    })
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, cors_headers(), Json(body)).into_response()
}

fn cors_headers() -> [(header::HeaderName, HeaderValue); 3] {
    [
        (
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static("*"),
        ),
        (
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static("content-type, accept, authorization, mcp-protocol-version"),
        ),
        (
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("GET, POST, OPTIONS"),
        ),
    ]
}
