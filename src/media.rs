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
    task::AbortHandle,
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
    /// Stops the download. Its worker process is killed with it.
    #[serde(skip)]
    task: Option<AbortHandle>,
}

impl Job {
    /// Neither waiting for the worker nor using it.
    fn idle(&self) -> bool {
        matches!(self.state, "Ready" | "Failed" | "Paused")
    }
}

/// Update a running job, unless it was paused in the meantime.
async fn update(file: &str, change: impl FnOnce(&mut Job)) {
    if let Some(job) = JOBS.lock().await.get_mut(file)
        && !job.idle()
    {
        change(job);
    }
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

/// The percentage of segments in a playlist, which notes the total as "# 1415 segments".
fn listed(playlist: &str) -> u32 {
    let total = playlist
        .lines()
        .find_map(|line| line.strip_prefix("# ")?.strip_suffix(" segments"))
        .and_then(|total| total.parse::<usize>().ok());
    let done = playlist.matches("#EXTINF").count();
    total
        .and_then(|total| (done * 100).checked_div(total))
        .unwrap_or_default() as u32
}

async fn run(settings: Selection, file: String) {
    let _permit = WORKER.acquire().await.unwrap();
    update(&file, |job| job.state = "Preparing").await;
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
                // Segments arrive in bursts, so average over a few seconds. The first
                // line only sets the starting point: a resumed file is not new data.
                let (since, before) = *measured.get_or_insert((Instant::now(), bytes));
                let mut speed = None;
                if since.elapsed() >= Duration::from_secs(2) {
                    let new = bytes.saturating_sub(before) as f64;
                    speed = Some((new / since.elapsed().as_secs_f64()) as u64);
                    measured = Some((Instant::now(), bytes));
                }
                update(&file, |job| {
                    job.percent = percent;
                    job.bytes = bytes;
                    job.speed = speed.unwrap_or(job.speed);
                    job.state = "Downloading";
                    if percent == 100 {
                        job.state = "Finalising";
                        job.speed = 0;
                    }
                })
                .await;
            }
            if let Some(error) = line.lines().find(|l| l.starts_with("Error: Cannot find")) {
                failure = error.chars().take(120).collect();
            }
        }
        if child.wait().await.is_ok_and(|s| s.success())
            && let Ok(data) = fs::metadata(format!("media/{file}")).await
        {
            update(&file, |job| {
                job.state = "Ready";
                job.percent = 100;
                job.bytes = data.len();
            })
            .await;
            return;
        }
    }
    update(&file, |job| {
        job.state = "Failed";
        job.speed = 0;
        job.error = failure;
    })
    .await;
}

async fn job(settings: Selection, state: &'static str, percent: u32, bytes: u64) -> Job {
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
        state,
        percent,
        error: String::new(),
        bytes,
        speed: 0,
        task: None,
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
    let mut task = job(settings.clone(), "Queued", 0, 0).await;
    let mut jobs = JOBS.lock().await;
    if let Some(old) = jobs.get(&file) {
        if !matches!(old.state, "Failed" | "Paused") {
            return Err((StatusCode::CONFLICT, "This video is already in Downloads."));
        }
        // The worker continues from here.
        (task.percent, task.bytes) = (old.percent, old.bytes);
    }
    if jobs.values().filter(|j| !j.idle()).count() >= 6 {
        return Err((
            StatusCode::TOO_MANY_REQUESTS,
            "The queue is full. Try again later.",
        ));
    }
    // The new task waits for the lock held here, so it finds its job.
    task.task = Some(tokio::spawn(run(settings, file.clone())).abort_handle());
    jobs.insert(file, task);
    Ok(StatusCode::ACCEPTED)
}

/// Stop a download but keep its finished segments. Queue it again to resume.
pub async fn pause(headers: HeaderMap, Path(file): Path<String>) -> Result<StatusCode, ApiError> {
    check_origin(&headers)?;
    let mut jobs = JOBS.lock().await;
    let job = jobs
        .get_mut(&file)
        .ok_or((StatusCode::NOT_FOUND, "This video is not in Downloads."))?;
    if !matches!(job.state, "Queued" | "Preparing" | "Downloading") {
        return Err((StatusCode::CONFLICT, "This video is not downloading."));
    }
    if let Some(task) = job.task.take() {
        task.abort();
    }
    job.state = "Paused";
    job.speed = 0;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn remove(headers: HeaderMap, Path(file): Path<String>) -> Result<StatusCode, ApiError> {
    check_origin(&headers)?;
    let mut jobs = JOBS.lock().await;
    // Only names of known jobs reach the file system.
    let job = jobs
        .get(&file)
        .ok_or((StatusCode::NOT_FOUND, "This video is not in Downloads."))?;
    if !job.idle() {
        return Err((StatusCode::CONFLICT, "Pause this download first."));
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
    // The other qualities of a movie use the same subtitles.
    if let Some(job) = jobs.remove(&file)
        && !has_movie(&jobs, &job.selection.id)
    {
        delete_subtitles(&job.selection.id).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

fn subtitle_path(id: &str) -> String {
    format!("media/{id}.vtt")
}

fn has_movie(jobs: &BTreeMap<String, Job>, id: &str) -> bool {
    jobs.values().any(|job| job.selection.id == id)
}

async fn delete_subtitles(id: &str) -> Result<(), ApiError> {
    match fs::remove_file(subtitle_path(id)).await {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            eprintln!("Cannot delete the subtitles of {id}: {error}");
            Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                "Unable to delete the subtitles.",
            ))
        }
        _ => Ok(()),
    }
}

/// The WebVTT subtitles of a movie, empty when it has none.
pub async fn subtitles(Path(id): Path<String>) -> Result<Response, ApiError> {
    if !valid_id(&id) {
        return Err(INVALID);
    }
    let text = fs::read_to_string(subtitle_path(&id))
        .await
        .unwrap_or_default();
    Ok(([(header::CONTENT_TYPE, "text/vtt; charset=utf-8")], text).into_response())
}

/// Keep subtitles for a movie in Downloads. The page has converted them to WebVTT.
pub async fn save_subtitles(
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(text): Json<String>,
) -> Result<StatusCode, ApiError> {
    check_origin(&headers)?;
    if !valid_id(&id) || !text.starts_with("WEBVTT") {
        return Err((StatusCode::BAD_REQUEST, "Invalid subtitles."));
    }
    let jobs = JOBS.lock().await;
    if !has_movie(&jobs, &id) {
        return Err((StatusCode::NOT_FOUND, "This movie is not in Downloads."));
    }
    fs::write(subtitle_path(&id), text).await.map_err(|error| {
        eprintln!("Cannot save the subtitles of {id}: {error}");
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to save the subtitles.",
        )
    })?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn remove_subtitles(
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    check_origin(&headers)?;
    if !valid_id(&id) {
        return Err(INVALID);
    }
    delete_subtitles(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn list() -> Json<Vec<Job>> {
    Json(JOBS.lock().await.values().cloned().collect())
}

pub async fn restore() -> std::io::Result<()> {
    let mut dir = fs::read_dir("media").await?;
    while let Some(entry) = dir.next_entry().await? {
        let entry_name = entry.file_name().to_string_lossy().into_owned();
        // A partial file is a download that was paused, or cut off by a restart.
        let unfinished = entry_name
            .strip_prefix('.')
            .and_then(|name| name.strip_suffix(".av.part"));
        let name = unfinished.unwrap_or(&entry_name).to_owned();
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
            let item = if unfinished.is_none() {
                job(settings, "Ready", 100, size).await
            } else if fs::try_exists(format!("media/{name}")).await? {
                continue;
            } else {
                let list = fs::read_to_string(playlist(&name))
                    .await
                    .unwrap_or_default();
                job(settings, "Paused", listed(&list), size).await
            };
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
        let queued = job(settings, "Queued", 0, 0).await;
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
        let stop = async || match pause(headers.clone(), Path(file.clone())).await {
            Ok(status) | Err((status, _)) => status,
        };
        assert_eq!(stop().await, StatusCode::NO_CONTENT);
        assert_eq!(stop().await, StatusCode::CONFLICT);
        // A last line from the stopped worker must not start the job again.
        update(&file, |job| job.state = "Downloading").await;
        assert_eq!(JOBS.lock().await[&file].state, "Paused");
        assert_eq!(status(&headers, &file).await, StatusCode::NO_CONTENT);
        assert_eq!(status(&headers, &file).await, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn saves_subtitles_only_for_known_movies_from_the_own_page() {
        let save = async |headers: &HeaderMap, id: &str, text: &str| match save_subtitles(
            headers.clone(),
            Path(id.to_owned()),
            Json(text.to_owned()),
        )
        .await
        {
            Ok(status) | Err((status, _)) => status,
        };
        let mut headers = HeaderMap::new();
        assert_eq!(
            save(&headers, "tt0000002", "WEBVTT").await,
            StatusCode::FORBIDDEN
        );
        headers.insert("x-ftor", "1".parse().unwrap());
        assert_eq!(
            save(&headers, "../tt0000002", "WEBVTT").await,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            save(&headers, "tt0000002", "<html>").await,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            save(&headers, "tt0000002", "WEBVTT").await,
            StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn percentage_of_an_unfinished_download_comes_from_its_playlist() {
        assert_eq!(
            listed("#EXTM3U\n# 8 segments\n#EXTINF:6,\n#EXTINF:6,\n"),
            25
        );
        assert_eq!(listed("#EXTM3U\n#EXTINF:6,\n"), 0);
        assert_eq!(listed(""), 0);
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
