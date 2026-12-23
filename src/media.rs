use crate::{ApiError, catalogue::Movie};
use axum::{
    Json,
    extract::{Path, Request},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    process::Stdio,
    sync::LazyLock,
    time::{Duration, Instant},
};
use tokio::{
    fs,
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    sync::{Mutex, Semaphore},
};
use tower_http::services::ServeFile;

static JOBS: Mutex<BTreeMap<String, Job>> = Mutex::const_new(BTreeMap::new());
static WORKER: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(1));
const INVALID: ApiError = (StatusCode::BAD_REQUEST, "Invalid movie or quality.");

pub fn valid_id(s: &str) -> bool {
    (9..=12).contains(&s.len()) && s.starts_with("tt") && s[2..].bytes().all(|c| c.is_ascii_digit())
}

#[derive(Deserialize, Serialize, Clone)]
pub struct Selection {
    id: String,
    quality: u16,
    sample: bool,
}

impl Selection {
    fn filename(&self) -> String {
        let suffix = if self.sample { "-sample" } else { "" };
        format!("{}-{}p{suffix}.mp4", self.id, self.quality)
    }

    fn valid(&self) -> bool {
        valid_id(&self.id) && matches!(self.quality, 480 | 720 | 1080 | 1600)
    }
}

#[derive(Clone, Serialize)]
pub struct Job {
    #[serde(flatten)]
    selection: Selection,
    file: String,
    state: &'static str,
    percent: u32,
    error: String,
    title: String,
    poster: String,
    /// Size on disk, still growing during a download.
    bytes: u64,
    /// Bytes per second, 0 when nothing is being downloaded.
    speed: u64,
}

/// Read the percentage and file size from "720p video: 17/100 segments 52428800 bytes".
fn progress(line: &str) -> Option<(u32, u64)> {
    let mut words = line.split_once("video: ")?.1.split_whitespace();
    let (n, total) = words.next()?.split_once('/')?;
    let percent = (n.parse::<u32>().ok()?.checked_mul(100)?).checked_div(total.parse().ok()?)?;
    Some((percent, words.nth(1)?.parse().ok()?))
}

/// The finished segments of a download, written by vidcore.py until the MP4 is complete.
fn partial(file: &str) -> String {
    format!("media/.{file}.av.part")
}

/// The HLS playlist of those segments.
fn playlist(file: &str) -> String {
    format!("media/.{file}.m3u8")
}

async fn run(settings: Selection, file: String) {
    let _permit = WORKER.acquire().await.unwrap();
    JOBS.lock().await.get_mut(&file).unwrap().state = "Preparing";
    let mut command = Command::new("python");
    command.args([
        "-u",
        "vidcore.py",
        &settings.id,
        "-q",
        &settings.quality.to_string(),
        "-o",
        &format!("media/{file}"),
    ]);
    if settings.sample {
        command.arg("--sample");
    }
    let mut failure = "Could not start the video worker.".to_string();
    if let Ok(mut child) = command.stderr(Stdio::piped()).kill_on_drop(true).spawn() {
        let mut lines = BufReader::new(child.stderr.take().unwrap()).split(b'\r');
        failure = "Video unavailable. Retry to resume any completed segments.".to_owned();
        let mut measured: Option<(Instant, u64)> = None;
        while let Ok(Some(bytes)) = lines.next_segment().await {
            let line = String::from_utf8_lossy(&bytes);
            if let Some((percent, bytes)) = progress(&line) {
                let mut jobs = JOBS.lock().await;
                let job = jobs.get_mut(&file).unwrap();
                job.percent = percent;
                job.bytes = bytes;
                // Segments arrive in bursts, so average over a few seconds. The first
                // line only sets the starting point: a resumed file is not new data.
                let (since, before) = *measured.get_or_insert((Instant::now(), bytes));
                if since.elapsed() >= Duration::from_secs(2) {
                    job.speed = (bytes.saturating_sub(before) as f64
                        / since.elapsed().as_secs_f64()) as u64;
                    measured = Some((Instant::now(), bytes));
                }
                job.state = "Downloading";
                if percent == 100 {
                    job.state = "Finalising";
                    job.speed = 0;
                }
            }
            if let Some(error) = line.lines().find(|l| l.starts_with("Error: Cannot find")) {
                failure = error.chars().take(120).collect();
            }
        }
        if child.wait().await.is_ok_and(|s| s.success())
            && let Ok(data) = fs::metadata(format!("media/{file}")).await
        {
            let mut jobs = JOBS.lock().await;
            let job = jobs.get_mut(&file).unwrap();
            job.state = "Ready";
            job.percent = 100;
            job.bytes = data.len();
            return;
        }
    }
    let mut jobs = JOBS.lock().await;
    let job = jobs.get_mut(&file).unwrap();
    job.state = "Failed";
    job.speed = 0;
    job.error = failure;
}

async fn job(settings: Selection, bytes: u64) -> Job {
    let file = settings.filename();
    let info: Movie = serde_json::from_slice(
        &fs::read(format!("cache/{}.json", settings.id))
            .await
            .unwrap_or_default(),
    )
    .unwrap_or_default();
    Job {
        title: if info.title.is_empty() {
            settings.id.clone()
        } else {
            info.title
        },
        poster: info.poster,
        selection: settings,
        file,
        state: if bytes > 0 { "Ready" } else { "Queued" },
        percent: if bytes > 0 { 100 } else { 0 },
        error: String::new(),
        bytes,
        speed: 0,
    }
}

/// Accept changes only from FTor's own page, not from other websites.
fn check_origin(headers: &HeaderMap) -> Result<(), ApiError> {
    if !headers.contains_key("x-ftor")
        || headers.get("origin").is_some_and(|o| {
            headers
                .get("host")
                .is_none_or(|h| o.as_bytes().strip_prefix(b"http://") != Some(h.as_bytes()))
        })
    {
        return Err((StatusCode::FORBIDDEN, "Invalid origin."));
    }
    Ok(())
}

pub async fn enqueue(
    headers: HeaderMap,
    Json(settings): Json<Selection>,
) -> Result<StatusCode, ApiError> {
    check_origin(&headers)?;
    if !settings.valid() {
        return Err(INVALID);
    }
    let file = settings.filename();
    let task = job(settings.clone(), 0).await;
    let mut jobs = JOBS.lock().await;
    if jobs.get(&file).is_some_and(|j| j.state != "Failed") {
        return Err((StatusCode::CONFLICT, "This video is already in Downloads."));
    }
    if jobs
        .values()
        .filter(|j| !matches!(j.state, "Ready" | "Failed"))
        .count()
        >= 6
    {
        return Err((
            StatusCode::TOO_MANY_REQUESTS,
            "The queue is full. Try again later.",
        ));
    }
    jobs.insert(file.clone(), task);
    tokio::spawn(run(settings, file));
    Ok(StatusCode::ACCEPTED)
}

pub async fn remove(headers: HeaderMap, Path(file): Path<String>) -> Result<StatusCode, ApiError> {
    check_origin(&headers)?;
    let mut jobs = JOBS.lock().await;
    // Only names of known jobs reach the file system.
    let job = jobs
        .get(&file)
        .ok_or((StatusCode::NOT_FOUND, "This video is not in Downloads."))?;
    if !matches!(job.state, "Ready" | "Failed") {
        return Err((StatusCode::CONFLICT, "Wait for this download to finish."));
    }
    for path in [format!("media/{file}"), partial(&file), playlist(&file)] {
        if let Err(error) = fs::remove_file(&path).await
            && error.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("Cannot delete {path}: {error}");
            return Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                "Unable to delete this video.",
            ));
        }
    }
    jobs.remove(&file);
    Ok(StatusCode::NO_CONTENT)
}

pub async fn list() -> Json<Vec<Job>> {
    Json(JOBS.lock().await.values().cloned().collect())
}

pub async fn restore() -> std::io::Result<()> {
    let mut dir = fs::read_dir("media").await?;
    while let Some(entry) = dir.next_entry().await? {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some((id, rest)) = name.split_once('-') else {
            continue;
        };
        let Some((height, suffix)) = rest.split_once('p') else {
            continue;
        };
        let settings = Selection {
            id: id.to_owned(),
            quality: height.parse().unwrap_or_default(),
            sample: suffix == "-sample.mp4",
        };
        if !settings.valid() || settings.filename() != name || !entry.file_type().await?.is_file() {
            continue;
        }
        let size = entry.metadata().await?.len();
        if size > 0 {
            let item = job(settings, size).await;
            JOBS.lock().await.insert(name, item);
        }
    }
    Ok(())
}

pub async fn video(Path(file): Path<String>, request: Request) -> Result<Response, ApiError> {
    if JOBS
        .lock()
        .await
        .get(&file)
        .is_none_or(|j| j.state != "Ready")
    {
        return Err((StatusCode::NOT_FOUND, "Video unavailable."));
    }
    ServeFile::new(format!("media/{file}"))
        .try_call(request)
        .await
        .map(IntoResponse::into_response)
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Unable to read video."))
}

/// Play a download that is not complete yet: `index.m3u8` lists its finished
/// segments and `video.mp4` is the growing file they are in.
pub async fn live(
    Path((file, part)): Path<(String, String)>,
    request: Request,
) -> Result<Response, ApiError> {
    let missing = (StatusCode::NOT_FOUND, "Video unavailable.");
    if !JOBS.lock().await.contains_key(&file) {
        return Err(missing);
    }
    let (path, mime) = match part.as_str() {
        "index.m3u8" => (playlist(&file), "application/vnd.apple.mpegurl"),
        "video.mp4" => (partial(&file), "video/mp4"),
        _ => return Err(missing),
    };
    let mut response = ServeFile::new(path)
        .try_call(request)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Unable to read video."))?
        .into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_paths_in_place_of_ids() {
        assert!(
            [
                "tt0",
                "tt0015324.mp4",
                "../tt0015324",
                "tt0015324/..",
                "nm0015324"
            ]
            .iter()
            .all(|id| !valid_id(id))
        );
    }

    #[tokio::test]
    async fn deletes_only_known_and_idle_jobs_from_the_own_page() {
        let settings = Selection {
            id: "tt0000001".into(),
            quality: 480,
            sample: true,
        };
        let file = settings.filename();
        let queued = job(settings, 0).await;
        JOBS.lock().await.insert(file.clone(), queued);
        let status = async |headers: &HeaderMap, name: &str| match remove(
            headers.clone(),
            Path(name.to_owned()),
        )
        .await
        {
            Ok(status) | Err((status, _)) => status,
        };

        let mut headers = HeaderMap::new();
        assert_eq!(status(&headers, &file).await, StatusCode::FORBIDDEN);
        headers.insert("x-ftor", "1".parse().unwrap());
        assert_eq!(status(&headers, &file).await, StatusCode::CONFLICT);
        assert_eq!(
            status(&headers, "../Cargo.toml").await,
            StatusCode::NOT_FOUND
        );
        JOBS.lock().await.get_mut(&file).unwrap().state = "Failed";
        assert_eq!(status(&headers, &file).await, StatusCode::NO_CONTENT);
        assert_eq!(status(&headers, &file).await, StatusCode::NOT_FOUND);
    }

    #[test]
    fn progress_comes_from_completed_segments() {
        assert_eq!(
            progress("720p video: 17/100 segments 52428800 bytes"),
            Some((17, 52_428_800))
        );
        assert_eq!(progress("Saved video with audio to media/x.mp4"), None);
    }
}
