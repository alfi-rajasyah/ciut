use std::{convert::Infallible, path::PathBuf, sync::Arc, time::Duration};

use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Query, State},
    http::{
        HeaderMap, StatusCode,
        header::{CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_TYPE},
    },
    middleware,
    response::{
        Html, IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::{delete, get, post},
};
use ciut_core::pdf::Password;
use futures_util::{StreamExt, stream};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{fs::File, io::AsyncWriteExt, time::timeout};
use tokio_util::io::ReaderStream;

use crate::{access, action::Action, download::NewDownload, error::Refused, store::App, zip};

/// An upload that sends nothing for this long has ended, for example because the Wi-Fi is gone.
const UPLOAD_SILENCE: Duration = Duration::from_secs(60);
/// Collects changes, so a fast job does not flood the browser.
const EVENT_INTERVAL: Duration = Duration::from_millis(100);

type Result<T> = std::result::Result<T, Refused>;
type Shared = State<Arc<App>>;

pub fn router(app: Arc<App>) -> Router {
    let asset = |kind: &'static str, content: &'static str| {
        get(move || async move { ([(CONTENT_TYPE, kind)], content) })
    };
    Router::new()
        .route(
            "/",
            get(|| async { Html(include_str!("../page/index.html")) }),
        )
        .route("/login", post(access::log_in))
        .route(
            "/style.css",
            asset("text/css; charset=utf-8", include_str!("../page/style.css")),
        )
        .route(
            "/app.js",
            asset(
                "text/javascript; charset=utf-8",
                include_str!("../page/app.js"),
            ),
        )
        .route(
            "/text.js",
            asset(
                "text/javascript; charset=utf-8",
                include_str!("../page/text.js"),
            ),
        )
        .route(
            "/common.js",
            asset(
                "text/javascript; charset=utf-8",
                include_str!("../page/common.js"),
            ),
        )
        .route(
            "/download.js",
            asset(
                "text/javascript; charset=utf-8",
                include_str!("../page/download.js"),
            ),
        )
        .route(
            "/icon.svg",
            asset("image/svg+xml", include_str!("../page/icon.svg")),
        )
        .route("/api/events", get(events))
        .route("/api/files", post(upload))
        .route("/api/files/{id}", delete(remove_file))
        .route("/api/look-up", post(look_up))
        .route("/api/downloads", post(create_download))
        .route("/api/jobs", post(create_job))
        .route("/api/jobs/{id}", delete(remove_job))
        .route("/api/jobs/{id}/cancel", post(cancel_job))
        .route("/api/jobs/{id}/results/{index}", get(download))
        .route("/api/jobs/{id}/results.zip", get(download_job))
        .route("/api/results.zip", get(download_all))
        .fallback(|| async { Refused::not_found() })
        .layer(middleware::from_fn_with_state(
            Arc::clone(&app),
            access::guard,
        ))
        .with_state(app)
}

/// Sends the complete state at once and after each change.
async fn events(State(app): Shared) -> impl IntoResponse {
    let mut changes = app.changes();
    changes.mark_changed();
    let events = stream::unfold((app, changes), |(app, mut changes)| async {
        changes.changed().await.ok()?;
        tokio::time::sleep(EVENT_INTERVAL).await;
        changes.mark_unchanged();
        let event = Event::default().data(app.snapshot().to_string());
        Some((Ok::<_, Infallible>(event), (app, changes)))
    });
    // Tells nginx not to hold the events back.
    let headers = [("x-accel-buffering", "no")];
    (headers, Sse::new(events).keep_alive(KeepAlive::default()))
}

#[derive(Deserialize)]
struct UploadName {
    name: String,
}

/// The body is the content of one file.
async fn upload(
    State(app): Shared,
    Query(UploadName { name }): Query<UploadName>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Value>> {
    let length = headers
        .get(CONTENT_LENGTH)
        .and_then(|length| length.to_str().ok()?.parse().ok());
    let mut incoming = App::receive(&app, &name, length.unwrap_or(0))?;
    let mut file = File::create_new(incoming.path()).await?;
    let mut body = body.into_data_stream();
    let interrupted = || Refused::new(StatusCode::BAD_REQUEST, "interrupted", "the upload stopped");
    while let Some(chunk) = timeout(UPLOAD_SILENCE, body.next())
        .await
        .map_err(|_| interrupted())?
    {
        let chunk = chunk.map_err(|_| interrupted())?;
        incoming.add(chunk.len() as u64)?;
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    drop(file);
    let id = tokio::task::spawn_blocking(move || incoming.finish())
        .await
        .map_err(|_| ciut_core::Error::Crashed)??;
    Ok(Json(json!({ "id": id })))
}

async fn remove_file(State(app): Shared, Path(id): Path<u64>) -> Result<StatusCode> {
    app.remove_file(id)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct NewJob {
    files: Vec<u64>,
    /// Opens protected PDFs.
    password: Option<String>,
    #[serde(flatten)]
    action: Action,
}

async fn create_job(State(app): Shared, Json(new): Json<NewJob>) -> Result<Json<Value>> {
    let password = new
        .password
        .filter(|text| !text.is_empty())
        .map(Password::new);
    let id = app.create_job(new.files, &new.action, password)?;
    Ok(Json(json!({ "id": id })))
}

#[derive(Deserialize)]
struct Address {
    url: String,
}

/// Tells what is at an address. This can take many seconds.
async fn look_up(State(app): Shared, Json(Address { url }): Json<Address>) -> Result<Json<Value>> {
    Ok(Json(app.look_up()?.run(&url).await?))
}

async fn create_download(State(app): Shared, Json(new): Json<NewDownload>) -> Result<Json<Value>> {
    let id = app.create_download(&new)?;
    Ok(Json(json!({ "id": id })))
}

async fn cancel_job(State(app): Shared, Path(id): Path<u64>) -> Result<StatusCode> {
    app.cancel_job(id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove_job(State(app): Shared, Path(id): Path<u64>) -> Result<StatusCode> {
    app.remove_job(id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn download(State(app): Shared, Path((id, index)): Path<(u64, usize)>) -> Result<Response> {
    let (name, path): (String, PathBuf) = app.result(id, index)?;
    let file = File::open(path).await.map_err(|_| Refused::not_found())?;
    let length = file.metadata().await?.len();
    let body = Body::from_stream(ReaderStream::with_capacity(file, 64 * 1024));
    Ok((
        [
            (CONTENT_TYPE, "application/octet-stream".to_owned()),
            (CONTENT_LENGTH, length.to_string()),
            (CONTENT_DISPOSITION, attachment(&name)),
        ],
        body,
    )
        .into_response())
}

async fn download_all(State(app): Shared) -> Result<Response> {
    archive("ciut.zip", app.results(None))
}

async fn download_job(State(app): Shared, Path(id): Path<u64>) -> Result<Response> {
    let name = app.archive_name(id)?;
    archive(&name, app.results(Some(id)))
}

fn archive(name: &str, files: Vec<(String, PathBuf)>) -> Result<Response> {
    if files.is_empty() {
        return Err(Refused::not_found());
    }
    Ok((
        [
            (CONTENT_TYPE, "application/zip".to_owned()),
            (CONTENT_DISPOSITION, attachment(name)),
        ],
        zip::body(files),
    )
        .into_response())
}

/// Makes the browser save the file, never open it. Browsers prefer the second name.
fn attachment(name: &str) -> String {
    let plain: String = name
        .chars()
        .map(|c| match c {
            '"' | '\\' | '%' => '_',
            ' '..='~' => c,
            _ => '_',
        })
        .collect();
    let mut encoded = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(byte.into());
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("attachment; filename=\"{plain}\"; filename*=UTF-8''{encoded}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_change_the_header() {
        assert_eq!(
            attachment("a \"é\r\n.jpg"),
            "attachment; filename=\"a ____.jpg\"; filename*=UTF-8''a%20%22%C3%A9%0D%0A.jpg"
        );
    }
}
