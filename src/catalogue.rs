use crate::{ApiError, media::valid_id};
use axum::{
    Json,
    extract::{Path, Query},
    http::StatusCode,
};
use chrono::{Datelike, Days, Local, NaiveDate};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use scraper::{ElementRef, Html, Selector};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{sync::LazyLock, time::Duration};
use tokio::{fs, process::Command, sync::Mutex};

const MOJO: &str = "https://www.boxofficemojo.com";
static REFRESH: Mutex<()> = Mutex::const_new(());
static REQUESTS: LazyLock<tokio::sync::Semaphore> =
    LazyLock::new(|| tokio::sync::Semaphore::new(6));
const UNAVAILABLE: ApiError = (
    StatusCode::BAD_GATEWAY,
    "Movie data is temporarily unavailable.",
);

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Movie {
    pub id: String,
    pub title: String,
    pub year: String,
    pub poster: String,
    date: String,
    genres: String,
    cast: String,
    director: String,
    plot: String,
    runtime: String,
    certificate: String,
    rating: String,
}

async fn load(url: &str) -> Option<String> {
    let _permit = REQUESTS.acquire().await.ok()?;
    let response = Command::new("curl")
        .args([
            "-q",
            "-fsSL",
            "--proto",
            "=https",
            "--compressed",
            "--connect-timeout",
            "5",
            "--max-time",
            "14",
            "--max-filesize",
            "4000000",
            url,
        ])
        .kill_on_drop(true)
        .output()
        .await
        .ok()?;
    response
        .status
        .success()
        .then(|| String::from_utf8_lossy(&response.stdout).into_owned())
}

async fn data(url: &str) -> Option<Value> {
    serde_json::from_str(&load(url).await?).ok()
}

fn poster(src: &str) -> String {
    if src.starts_with("https://m.media-amazon.com/") {
        if let Some((base, _)) = src.split_once("._V1") {
            return format!("{base}._V1_QL85_UX480_.jpg");
        }
        return src.into();
    }
    String::new()
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

fn suggestions(result: &Value) -> Vec<Movie> {
    result["d"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| {
            matches!(v["qid"].as_str(), Some("movie" | "tvMovie")) && valid_id(&text(&v["id"]))
        })
        .map(|v| Movie {
            id: text(&v["id"]),
            title: text(&v["l"]),
            cast: text(&v["s"]),
            year: v["y"].as_i64().map(|n| n.to_string()).unwrap_or_default(),
            poster: poster(&text(&v["i"]["imageUrl"])),
            ..Default::default()
        })
        .collect()
}

#[derive(Deserialize)]
pub struct Search {
    q: String,
}

pub async fn search(Query(query): Query<Search>) -> Result<Json<Vec<Movie>>, ApiError> {
    let q = query.q.trim().to_lowercase();
    if q.is_empty() || q.len() > 128 || q == "." || q == ".." {
        return Err((StatusCode::BAD_REQUEST, "Enter a movie title or IMDb ID."));
    }
    let url = format!(
        "https://v3.sg.media-imdb.com/suggestion/x/{}.json",
        utf8_percent_encode(&q, NON_ALPHANUMERIC)
    );
    Ok(Json(suggestions(&data(&url).await.ok_or(UNAVAILABLE)?)))
}

fn sel(s: &str) -> Selector {
    Selector::parse(s).expect("static selector")
}

fn content(e: ElementRef) -> String {
    e.text()
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
}

fn field(row: ElementRef, css: &str) -> String {
    row.select(&sel(css))
        .next()
        .map(content)
        .unwrap_or_default()
}

fn row_id(row: ElementRef) -> Option<String> {
    row.select(&sel("a[href*='/title/']")).find_map(|a| {
        let id = a
            .attr("href")?
            .split_once("/title/")?
            .1
            .split(['/', '?'])
            .next()?;
        valid_id(id).then(|| id.to_owned())
    })
}

fn calendar(html: &str) -> Vec<Movie> {
    let doc = Html::parse_document(html);
    let mut day = None;
    let mut films = vec![];
    for row in doc.select(&sel("table tr")) {
        if let Some(label) = row.select(&sel(".mojo-group-label-text")).next() {
            day = NaiveDate::parse_from_str(&content(label), "%a %b %e, %Y").ok();
        } else if let (Some(date), Some(id)) = (day, row_id(row)) {
            let title = field(row, "h3");
            if title.is_empty() {
                continue;
            }
            films.push(Movie {
                id,
                title,
                date: date.to_string(),
                year: date.year().to_string(),
                genres: field(row, ".mojo-schedule-genres"),
                poster: row
                    .select(&sel("img"))
                    .next()
                    .and_then(|i| i.attr("src"))
                    .map(poster)
                    .unwrap_or_default(),
                ..Default::default()
            });
        }
    }
    films
}

fn hits(html: &str) -> Vec<Movie> {
    Html::parse_document(html)
        .select(&sel("table tr"))
        .filter_map(|r| {
            Some(Movie {
                id: row_id(r)?,
                title: field(r, ".mojo-field-type-title"),
                year: field(r, ".mojo-field-type-year"),
                ..Default::default()
            })
        })
        .take(18)
        .collect()
}

fn week_start(day: NaiveDate) -> NaiveDate {
    day - Days::new(day.weekday().num_days_from_monday().into())
}

async fn fresh(path: &str, hours: u64) -> bool {
    fs::metadata(path)
        .await
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < Duration::from_secs(hours * 3600))
}

async fn store(path: &str, value: &impl Serialize) {
    static WRITER: Mutex<()> = Mutex::const_new(());
    let _guard = WRITER.lock().await;
    let temp = format!("{path}.new");
    if let Ok(bytes) = serde_json::to_vec(value)
        && fs::write(&temp, bytes).await.is_ok()
    {
        let _ = fs::rename(temp, path).await;
    }
}

// Keep earlier days of this week when they roll off the upcoming release calendar.
async fn chart(key: &str, path: &str, parse: fn(&str) -> Vec<Movie>) -> (Vec<Movie>, bool) {
    let file = format!("cache/{key}.json");
    let cached: Vec<Movie> =
        serde_json::from_slice(&fs::read(&file).await.unwrap_or_default()).unwrap_or_default();
    if !cached.is_empty() && fresh(&file, 4).await {
        return (cached, false);
    }
    let mut films = parse(&load(&format!("{MOJO}/{path}")).await.unwrap_or_default());
    if films.is_empty() {
        return (cached, true);
    }
    if key == "calendar" {
        let start = week_start(Local::now().date_naive()).to_string();
        let first = films[0].date.clone();
        let mut old: Vec<_> = cached
            .into_iter()
            .filter(|m| m.date >= start && m.date < first)
            .collect();
        old.append(&mut films);
        films = old;
    }
    store(&file, &films).await;
    (films, false)
}

pub async fn home() -> Result<Json<Value>, ApiError> {
    let _guard = REFRESH.lock().await;
    let ((films, stale), (popular, old)) = tokio::join!(
        chart("calendar", "calendar/", calendar),
        chart("hits", "chart/top_lifetime_gross/?area=XWW", hits)
    );
    if films.is_empty() && popular.is_empty() {
        return Err(UNAVAILABLE);
    }
    let today = Local::now().date_naive();
    let monday = week_start(today);
    let next = (monday + Days::new(7)).to_string();
    let start = monday.to_string();
    let week: Vec<_> = films
        .iter()
        .filter(|m| m.date >= start && m.date < next)
        .collect();
    let soon: Vec<_> = films.iter().filter(|m| m.date >= next).take(12).collect();
    Ok(Json(
        json!({"today":today.to_string(),"week":week,"soon":soon,"hits":popular,
                   "calendarUnavailable":films.is_empty(),"stale":stale||old}),
    ))
}

fn add_details(movie: &mut Movie, html: &str) {
    let doc = Html::parse_document(html);
    let root = doc.root_element();
    let heading = field(root, ".mojo-hero-body h1");
    if let Some((title, year)) = heading.rsplit_once(" (") {
        if movie.title.is_empty() {
            movie.title = title.to_string()
        }
        if movie.year.is_empty() {
            movie.year = year.trim_end_matches(')').to_string()
        }
    }
    if movie.poster.is_empty() {
        movie.poster = doc
            .select(&sel(".mojo-hero-poster img"))
            .next()
            .and_then(|i| i.attr("src"))
            .map(poster)
            .unwrap_or_default();
    }
    movie.plot = field(root, ".mojo-hero-logline");
    movie.genres = field(root, ".mojo-title-meta-genres");
    for item in doc.select(&sel(
        ".mojo-title-meta:not(.mojo-hero-distributor) li:not(.mojo-title-meta-genres)",
    )) {
        let label = content(item);
        if label.contains("min") || label.contains("hr") {
            movie.runtime = label
        } else {
            movie.certificate = label
        }
    }
}

pub async fn movie(Path(id): Path<String>) -> Result<Json<Movie>, ApiError> {
    if !valid_id(&id) {
        return Err((StatusCode::BAD_REQUEST, "Invalid IMDb ID."));
    }
    let file = format!("cache/{id}.json");
    let cached: Option<Movie> =
        serde_json::from_slice(&fs::read(&file).await.unwrap_or_default()).ok();
    if fresh(&file, 24).await
        && let Some(movie) = cached
    {
        return Ok(Json(movie));
    }
    let title_url = format!("{MOJO}/title/{id}/");
    let extra_url = format!("https://v3-cinemeta.strem.io/meta/movie/{id}.json");
    let (result, html, extra) = tokio::join!(
        search(Query(Search { q: id.clone() })),
        load(&title_url),
        data(&extra_url)
    );
    let mut m = result
        .ok()
        .and_then(|Json(items)| items.into_iter().find(|m| m.id == id))
        .unwrap_or_else(|| Movie {
            id: id.clone(),
            ..Default::default()
        });
    if let Some(source) = html {
        add_details(&mut m, &source)
    }
    if let Some(meta) = extra
        .as_ref()
        .map(|v| &v["meta"])
        .filter(|v| v["imdb_id"] == id && v["type"] == "movie")
    {
        let names = |key: &str| {
            meta[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        };
        m.director = names("director");
        m.rating = text(&meta["imdbRating"]);
        if m.title.is_empty() {
            m.title = text(&meta["name"])
        }
        if m.year.is_empty() {
            m.year = text(&meta["releaseInfo"])
        }
        if m.plot.is_empty() {
            m.plot = text(&meta["description"])
        }
        if m.genres.is_empty() {
            m.genres = names("genres")
        }
        if m.runtime.is_empty() {
            m.runtime = text(&meta["runtime"])
        }
        if m.cast.is_empty() {
            m.cast = names("cast")
        }
    }
    if m.title.is_empty() {
        return cached
            .map(Json)
            .ok_or((StatusCode::NOT_FOUND, "Movie unavailable."));
    }
    store(&file, &m).await;
    Ok(Json(m))
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_follows_date_headers_and_imdb_ids() {
        let movies = calendar(
            r#"<table>
        <tr><th><span class="mojo-group-label-text">Wed Dec 23, 2026</span></th></tr>
        <tr><td><h3>Film &amp; Co</h3><a href="https://pro.imdb.com/title/tt0015324?ref_=test"></a></td></tr>
        <tr><td><h3>Unknown</h3></td></tr></table>"#,
        );
        assert_eq!(
            (
                movies.len(),
                movies[0].date.as_str(),
                movies[0].title.as_str()
            ),
            (1, "2026-12-23", "Film & Co")
        );
    }

    #[test]
    fn excludes_ads_and_series() {
        let films = suggestions(&serde_json::json!({"d":[
            {"id":"/ad/"}, {"qid":"tvSeries","id":"tt0017925"},
            {"qid":"movie","id":"tt0015324","l":"Sherlock Jr.","y":1924}
        ]}));
        assert_eq!(
            films.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(),
            ["tt0015324"]
        );
    }

    #[test]
    fn handles_week_across_new_year() {
        let monday = NaiveDate::from_ymd_opt(2026, 12, 28).unwrap();
        assert_eq!(week_start(monday + Days::new(6)), monday);
    }
}
