use crate::{ApiError, catalogue::Movie};
use axum::{
    Json,
    extract::{Path, Request},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, process::Stdio, sync::LazyLock};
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
    bytes: u64,
}

fn progress(line: &str) -> Option<u32> {
    let (n, total) = line
        .split_once("video: ")?
        .1
        .split_whitespace()
        .next()?
        .split_once('/')?;
    (n.parse::<u32>().ok()?.checked_mul(100)?).checked_div(total.parse().ok()?)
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
        while let Ok(Some(bytes)) = lines.next_segment().await {
            let line = String::from_utf8_lossy(&bytes);
            if let Some(percent) = progress(&line) {
                let mut jobs = JOBS.lock().await;
                let job = jobs.get_mut(&file).unwrap();
                job.percent = percent;
                job.state = if percent == 100 {
                    "Finalising"
                } else {
                    "Downloading"
                };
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
    }
}

pub async fn enqueue(
    headers: HeaderMap,
    Json(settings): Json<Selection>,
) -> Result<StatusCode, ApiError> {
    if !headers.contains_key("x-ftor")
        || headers.get("origin").is_some_and(|o| {
            headers
                .get("host")
                .is_none_or(|h| o.as_bytes().strip_prefix(b"http://") != Some(h.as_bytes()))
        })
    {
        return Err((StatusCode::FORBIDDEN, "Invalid origin."));
    }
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

    #[test]
    fn progress_comes_from_completed_segments() {
        assert_eq!(progress("720p video: 17/100 segments"), Some(17));
    }
}
