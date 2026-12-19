//! The reader: a loopback MCP server over the verified team entries.
//! Two read-only tools and one fixed resource; the resource is announced as
//! updated once per burst of changes. Spoken: MCP streamable HTTP (2025-06-18).

use std::convert::Infallible;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use futures_util::stream::{self, Stream};
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc};

use super::model::Model;
use crate::room::Room;
use crate::team::TeamCtx;

const SUPPORTED: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

#[derive(Debug)]
pub struct Reader {
    model: RwLock<Model>,
    resource_uri: String,
    updates: broadcast::Sender<()>,
    room: Option<Arc<Room>>,
}

impl Reader {
    pub fn new(model: Model, resource_uri: &str) -> Arc<Self> {
        Self::with_room(model, resource_uri, None)
    }

    /// A reader that also offers the room's tools.
    pub fn with_room(model: Model, resource_uri: &str, room: Option<Arc<Room>>) -> Arc<Self> {
        Arc::new(Self {
            model: RwLock::new(model),
            resource_uri: resource_uri.to_owned(),
            updates: broadcast::channel(16).0,
            room,
        })
    }

    /// Tell subscribers the resource changed (after a write changed the verified entries).
    pub fn announce(&self) {
        self.updates.send(()).ok();
    }

    /// Reload the room's view of the folder and announce it when it changed.
    pub fn refresh(&self) {
        let Some(room) = &self.room else { return };
        match room.reload() {
            Ok(fresh) => {
                if self.replace(fresh) {
                    self.announce();
                }
            }
            Err(e) => eprintln!("could not read the team entries: {e}"),
        }
    }

    fn model(&self) -> Model {
        self.model
            .read()
            .map_or_else(|poisoned| poisoned.into_inner().clone(), |m| m.clone())
    }

    /// Replace the model; true when something verified has changed.
    pub fn replace(&self, next: Model) -> bool {
        let mut guard = self
            .model
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let changed = guard.fingerprint() != next.fingerprint();
        *guard = next;
        changed
    }
}

fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn tool_list() -> Value {
    json!([
        {
            "name": "team_now",
            "description": "Who on the team is working on what in this project now, from verified bulletin entries.",
            "inputSchema": {"type": "object", "properties": {}},
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "entries_for_board_item",
            "description": "Every verified entry that names one Linear issue or Trello card.",
            "inputSchema": {
                "type": "object",
                "properties": {"board_item": {"type": "string", "description": "Link to the Linear issue or Trello card"}},
                "required": ["board_item"]
            },
            "annotations": {"readOnlyHint": true}
        }
    ])
}

fn call_tool(reader: &Reader, params: &Value) -> Option<Result<String, String>> {
    let name = params.get("name").and_then(Value::as_str)?;
    let model = reader.model();
    match name {
        "team_now" => Some(Ok(model.team_now())),
        "entries_for_board_item" => {
            let item = params.get("arguments")?.get("board_item")?.as_str()?;
            Some(Ok(model.entries_for_board_item(item)))
        }
        _ => {
            let room = reader.room.as_ref()?;
            let args = params.get("arguments").cloned().unwrap_or(Value::Null);
            let result = room.call(name, &args, &model)?;
            if result.is_ok() && crate::room::WRITE_TOOLS.contains(&name) {
                reader.refresh();
            }
            Some(result)
        }
    }
}

/// Answer one JSON-RPC message; notifications (no id) get no answer.
pub fn handle_rpc(reader: &Reader, request: &Value) -> Option<Value> {
    let id = request.get("id")?;
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let params = request.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str);
            let version = asked
                .filter(|v| SUPPORTED.contains(v))
                .unwrap_or(SUPPORTED[0]);
            json!({
                "protocolVersion": version,
                "capabilities": {"tools": {}, "resources": {"subscribe": true}},
                "serverInfo": {"name": "gurgeh-team-reader", "version": env!("CARGO_PKG_VERSION")}
            })
        }
        "ping" | "resources/subscribe" | "resources/unsubscribe" => json!({}),
        "tools/list" => {
            let mut tools = tool_list();
            if reader.room.is_some() {
                if let (Some(all), Some(room_tools)) =
                    (tools.as_array_mut(), crate::room::tool_list().as_array())
                {
                    all.extend(room_tools.iter().cloned());
                }
            }
            json!({"tools": tools})
        }
        "tools/call" => match call_tool(reader, &params) {
            Some(Ok(text)) => {
                json!({"content": [{"type": "text", "text": text}], "isError": false})
            }
            Some(Err(text)) => {
                json!({"content": [{"type": "text", "text": text}], "isError": true})
            }
            None => return Some(error(id, -32602, "unknown tool or missing board_item")),
        },
        "resources/list" => json!({"resources": [{
            "uri": reader.resource_uri,
            "name": "team-feed",
            "title": "Teammates' verified entries",
            "mimeType": "text/plain"
        }]}),
        "resources/read" => {
            if params.get("uri").and_then(Value::as_str) != Some(reader.resource_uri.as_str()) {
                return Some(error(id, -32002, "resource not found"));
            }
            json!({"contents": [{
                "uri": reader.resource_uri,
                "mimeType": "text/plain",
                "text": reader.model().team_now()
            }]})
        }
        _ => return Some(error(id, -32601, "method not found")),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn host_is_loopback(value: &str) -> bool {
    let authority = value
        .split_once("://")
        .map_or(value, |(_, rest)| rest)
        .split('/')
        .next()
        .unwrap_or_default();
    let host = if authority.starts_with('[') {
        authority
            .split(']')
            .next()
            .map_or("", |h| h.trim_start_matches('['))
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

/// Refuse any request whose Host or Origin is not loopback (DNS rebinding).
async fn loopback_only(request: Request, next: Next) -> Response {
    let headers = request.headers();
    let ok = |name: header::HeaderName, required: bool| match headers.get(name) {
        Some(v) => v.to_str().is_ok_and(host_is_loopback),
        None => !required,
    };
    if ok(header::HOST, true) && ok(header::ORIGIN, false) {
        next.run(request).await
    } else {
        StatusCode::FORBIDDEN.into_response()
    }
}

async fn post_mcp(State(reader): State<Arc<Reader>>, Json(body): Json<Value>) -> Response {
    // Tools write files and open sockets; keep them off the async threads.
    let work = body.clone();
    let Ok((answers, initialize)) = tokio::task::spawn_blocking(move || match &work {
        Value::Array(batch) => (
            batch
                .iter()
                .filter_map(|r| handle_rpc(&reader, r))
                .collect::<Vec<_>>(),
            false,
        ),
        single => (
            handle_rpc(&reader, single).into_iter().collect(),
            single.get("method").and_then(Value::as_str) == Some("initialize"),
        ),
    })
    .await
    else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if answers.is_empty() {
        return StatusCode::ACCEPTED.into_response();
    }
    let mut response = if body.is_array() {
        Json(Value::Array(answers)).into_response()
    } else {
        Json(answers.into_iter().next().unwrap_or(Value::Null)).into_response()
    };
    if initialize {
        if let Ok(value) = HeaderValue::from_str(&uuid::Uuid::new_v4().to_string()) {
            response.headers_mut().insert("mcp-session-id", value);
        }
    }
    response
}

fn updates_stream(reader: &Arc<Reader>) -> impl Stream<Item = Result<Event, Infallible>> {
    let message = json!({
        "jsonrpc": "2.0",
        "method": "notifications/resources/updated",
        "params": {"uri": reader.resource_uri}
    })
    .to_string();
    stream::unfold(
        (reader.updates.subscribe(), message),
        |(mut rx, message)| async move {
            match rx.recv().await {
                Ok(()) | Err(broadcast::error::RecvError::Lagged(_)) => {
                    let event = Event::default().data(message.clone());
                    Some((Ok(event), (rx, message)))
                }
                Err(broadcast::error::RecvError::Closed) => None,
            }
        },
    )
}

async fn get_mcp(State(reader): State<Arc<Reader>>, headers: HeaderMap) -> Response {
    let wants_stream = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/event-stream"));
    if !wants_stream {
        return StatusCode::NOT_ACCEPTABLE.into_response();
    }
    Sse::new(updates_stream(&reader))
        .keep_alive(KeepAlive::default())
        .into_response()
}

async fn delete_mcp() -> StatusCode {
    StatusCode::OK
}

pub fn router(reader: Arc<Reader>) -> Router {
    Router::new()
        .route("/mcp", post(post_mcp).get(get_mcp).delete(delete_mcp))
        .layer(middleware::from_fn(loopback_only))
        .with_state(reader)
}

/// Serve on `127.0.0.1:port` (0 picks one); returns the bound address.
pub async fn bind_loopback(port: u16) -> std::io::Result<tokio::net::TcpListener> {
    tokio::net::TcpListener::bind(("127.0.0.1", port)).await
}

/// Coalesce bursts of changes into one notification per quiet `debounce`.
pub async fn debounce_updates(
    reader: Arc<Reader>,
    mut changes: mpsc::UnboundedReceiver<()>,
    debounce: Duration,
) {
    while changes.recv().await.is_some() {
        while tokio::time::timeout(debounce, changes.recv())
            .await
            .is_ok_and(|more| more.is_some())
        {}
        reader.updates.send(()).ok();
    }
}

/// Synchronize the carrier folder into the local index, reload the model, and
/// signal a change. Failures are reported and the last good model keeps serving.
pub async fn refresh_loop(
    reader: Arc<Reader>,
    make_ctx: Arc<dyn Fn() -> Result<TeamCtx, String> + Send + Sync>,
    team_id: String,
    interval: Duration,
    changes: mpsc::UnboundedSender<()>,
) {
    loop {
        let make = Arc::clone(&make_ctx);
        let team = team_id.clone();
        let room = reader.room.clone();
        let loaded = tokio::task::spawn_blocking(move || {
            if let Some(room) = room {
                return room.reload();
            }
            let ctx = make()?;
            if let Err(e) = crate::share::sync(&ctx, &team) {
                eprintln!("sync failed, serving the last verified entries: {e}");
            }
            Model::load(&ctx, &team).map_err(|e| e.to_string())
        })
        .await;
        match loaded {
            Ok(Ok(model)) => {
                if reader.replace(model) {
                    changes.send(()).ok();
                }
            }
            Ok(Err(e)) => eprintln!("could not read the team entries: {e}"),
            Err(e) => eprintln!("refresh stopped: {e}"),
        }
        tokio::time::sleep(interval).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::model::TeamEntry;

    fn reader() -> Arc<Reader> {
        Reader::new(
            Model::from_entries(vec![TeamEntry {
                hash: String::new(),
                device: "a".into(),
                seq: 0,
                kind: "bulletin".into(),
                body: json!({"who": "ann", "task": "EXA-1", "title": "T", "goal": "G", "state": "active",
                             "board_item": "https://linear.app/e/issue/EXA-1"}),
            }]),
            "team-link://feed",
        )
    }

    fn ask(r: &Reader, method: &str, params: &Value) -> Value {
        handle_rpc(
            r,
            &json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}),
        )
        .unwrap()
    }

    #[test]
    fn both_tools_are_read_only_and_the_one_resource_is_fixed() {
        let r = reader();
        let tools = ask(&r, "tools/list", &json!({}));
        let list = tools["result"]["tools"].as_array().unwrap();
        let names: Vec<_> = list.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["team_now", "entries_for_board_item"]);
        assert!(list
            .iter()
            .all(|t| t["annotations"]["readOnlyHint"] == true));
        let resources = ask(&r, "resources/list", &json!({}));
        assert_eq!(
            resources["result"]["resources"].as_array().unwrap().len(),
            1
        );
        assert_eq!(
            resources["result"]["resources"][0]["uri"],
            "team-link://feed"
        );
    }

    #[test]
    fn tools_answer_from_the_model() {
        let r = reader();
        let now = ask(
            &r,
            "tools/call",
            &json!({"name": "team_now", "arguments": {}}),
        );
        assert_eq!(
            now["result"]["content"][0]["text"],
            "ann · EXA-1 · active · board https://linear.app/e/issue/EXA-1 · T · G"
        );
        let bad = ask(&r, "tools/call", &json!({"name": "delete_everything"}));
        assert_eq!(bad["error"]["code"], -32602);
    }

    #[test]
    fn notifications_get_no_answer_and_unknown_methods_are_refused() {
        let r = reader();
        assert!(handle_rpc(
            &r,
            &json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
        )
        .is_none());
        assert_eq!(ask(&r, "prompts/list", &json!({}))["error"]["code"], -32601);
    }

    #[test]
    fn only_loopback_hosts_and_origins_pass() {
        for ok in [
            "127.0.0.1:8123",
            "localhost",
            "http://localhost:3000",
            "[::1]:80",
        ] {
            assert!(host_is_loopback(ok), "{ok}");
        }
        for bad in [
            "evil.example",
            "127.0.0.1.evil.example",
            "http://evil.example:80",
            "10.0.0.1",
        ] {
            assert!(!host_is_loopback(bad), "{bad}");
        }
    }

    #[tokio::test]
    async fn a_burst_of_changes_sends_one_update() {
        let r = reader();
        let mut heard = r.updates.subscribe();
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(debounce_updates(
            Arc::clone(&r),
            rx,
            Duration::from_millis(80),
        ));
        for _ in 0..5 {
            tx.send(()).unwrap();
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(heard.try_recv().is_ok());
        assert!(heard.try_recv().is_err());
    }
}
