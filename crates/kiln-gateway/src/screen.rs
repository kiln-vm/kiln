//! The remote screen for browsers: a WebSocket at
//! `/api/v1/vms/{name}/vnc`, carried to kilnd's raw VNC stream. kilnd
//! decides what passes; this end only moves bytes.

use std::collections::HashMap;

use axum::Json;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::{AppState, json_error};

pub async fn vnc(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    extensions: axum::http::Extensions,
    ws: WebSocketUpgrade,
) -> Response {
    if !kiln_api::valid_vm_name(&name) {
        return json_error(StatusCode::BAD_REQUEST, "bad_name", "not a VM name");
    }
    let control = query
        .get("control")
        .is_some_and(|v| v == "true" || v == "1");
    let path = format!(
        "/v1/vms/{name}/vnc{}",
        if control { "?control=true" } else { "" }
    );
    // Ask kilnd first, so a refusal reaches the browser as an answer.
    let client = crate::client_label(&extensions);
    let stream = match state
        .client
        .upgrade_as(&path, "kiln-vnc", Some(&client))
        .await
    {
        Ok(s) => s,
        Err(kiln_client::Error::Api { status, body }) => {
            return (status, Json(body)).into_response();
        }
        Err(e) => {
            return json_error(StatusCode::BAD_GATEWAY, "daemon_unavailable", e.to_string());
        }
    };
    ws.protocols(["binary"])
        .on_upgrade(move |socket| async move { pump(socket, stream).await })
}

/// Moves bytes both ways until either side closes.
async fn pump<S: AsyncRead + AsyncWrite + Unpin>(mut ws: WebSocket, stream: S) {
    let (mut from_kilnd, mut to_kilnd) = tokio::io::split(stream);
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        tokio::select! {
            msg = ws.recv() => match msg {
                Some(Ok(Message::Binary(b))) => {
                    if to_kilnd.write_all(&b).await.is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Text(_) | Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Close(_)) | Err(_)) | None => break,
            },
            n = from_kilnd.read(&mut buf) => match n {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if ws.send(Message::Binary(buf[..n].to_vec().into())).await.is_err() {
                        break;
                    }
                }
            },
        }
    }
    let _ = to_kilnd.shutdown().await;
    let _ = ws.send(Message::Close(None)).await;
}
