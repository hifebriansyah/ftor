mod catalogue;
mod media;

use axum::{
    Router,
    http::StatusCode,
    response::Html,
    routing::{delete, get, post},
};
use std::env;
use tokio::{fs, net::TcpListener};

type ApiError = (StatusCode, &'static str);

#[tokio::main(worker_threads = 2)]
async fn main() -> std::io::Result<()> {
    fs::create_dir_all("media").await?;
    fs::create_dir_all("cache").await?;
    media::restore().await?;
    let app = Router::new()
        .route("/", get(async || Html(include_str!("../index.html"))))
        .route(
            "/app.css",
            get(async || ([("content-type", "text/css")], include_str!("../app.css"))),
        )
        .route(
            "/app.js",
            get(async || {
                (
                    [("content-type", "text/javascript")],
                    include_str!("../app.js"),
                )
            }),
        )
        .route(
            "/hls.js",
            get(async || {
                (
                    [("content-type", "text/javascript")],
                    include_str!("../vendor/hls.light.min.js"),
                )
            }),
        )
        .route("/api/home", get(catalogue::home))
        .route("/api/movie/{id}", get(catalogue::movie))
        .route("/api/search", get(catalogue::search))
        .route("/api/downloads", get(media::list))
        .route("/api/download", post(media::enqueue))
        .route("/api/download/{file}", delete(media::remove))
        .route("/api/download/{file}/pause", post(media::pause))
        .route(
            "/api/subtitles/{id}",
            get(media::subtitles)
                .put(media::save_subtitles)
                .delete(media::remove_subtitles),
        )
        .route("/video/{file}", get(media::video))
        .route("/live/{file}/{part}", get(media::live));
    let addr = env::var("FTOR_ADDR").unwrap_or_else(|_| "127.0.0.1:3005".into());
    let listener = TcpListener::bind(&addr).await?;
    eprintln!("FTor listening on {addr}");
    axum::serve(listener, app).await
}
