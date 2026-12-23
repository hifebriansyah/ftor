#!/usr/bin/env python3
"""Save video with audio from a Vidcore movie page with a fragmented MP4 playlist.

Requires Chrome (Playwright Firefox on Linux), FFmpeg, playwright and urllib3.
Repeat an interrupted command to resume. Allow room for the partial file and MP4.
    python vidcore.py tt0015324 --sample
    python vidcore.py https://vidcore.io/movie/tt0427340 -q 720 -o movie.mp4
"""
import argparse
import math
import re
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from struct import Struct
from struct import error as StructError
from tempfile import TemporaryDirectory
from urllib.parse import urljoin

import urllib3
from playwright.sync_api import Error as BrowserError
from playwright.sync_api import sync_playwright

BOX = Struct(">I4s")
WORKERS = 4


def discover(url):
    """Let the browser initialise the player, stopping before it loads media."""
    with sync_playwright() as playwright:
        if sys.platform == "linux":
            browser = playwright.firefox.launch(headless=True)
        else:
            browser = playwright.chromium.launch(
                channel="chrome", headless=False, chromium_sandbox=True, args=["--start-minimized"]
            )
        page = browser.new_page(accept_downloads=False)
        page.route(re.compile(r"\.(m3u8|m4s|mp4|ts)(\?|$)"), lambda route: route.abort())
        with page.expect_request(re.compile(r"\.m3u8(\?|$)"), timeout=45000) as request:
            response = page.goto(url, wait_until="domcontentloaded")
            if not response or not response.ok:
                raise ValueError(f"Vidcore page failed (HTTP {response.status if response else 'unknown'})")
        master = request.value
        headers = {k: v for k, v in master.headers.items() if k in ("user-agent", "origin", "referer")}
        browser.close()
        return master.url, headers


def select_variant(master, height):
    """Select the requested picture height without changing the playlist URL."""
    variants = dict(re.findall(r"RESOLUTION=\d+x(\d+)[^\n]*\n([^#\s]+)", master))
    if str(height) not in variants:
        raise ValueError(f"Cannot find {height}p. Available heights: {', '.join(variants) or 'none'}")
    return variants[str(height)]


def boxes(data):
    """Iterate over ordinary 32-bit MP4 boxes, rejecting truncated data."""
    while data:
        if len(data) < BOX.size:
            raise ValueError("Truncated MP4 box")
        size, tag = BOX.unpack_from(data)
        if not BOX.size <= size <= len(data):
            raise ValueError("Invalid MP4 box size")
        yield tag, data[BOX.size:size]
        data = data[size:]


def box(tag, data):
    """Pack a 32-bit MP4 box with its length and type."""
    return BOX.pack(BOX.size + len(data), tag) + data


def require_clear_tracks(init):
    """Require unencrypted audio and video sample entries."""
    tracks = set()
    for tag, data in boxes(dict(boxes(init))[b"moov"]):
        if tag != b"trak":
            continue
        media = dict(boxes(dict(boxes(data))[b"mdia"]))
        handler = media[b"hdlr"][8:12]
        if handler not in (b"vide", b"soun"):
            continue
        table = dict(boxes(dict(boxes(media[b"minf"]))[b"stbl"]))
        entries = list(boxes(table[b"stsd"][8:]))
        if not entries or any(codec in (b"encv", b"enca", b"drms", b"drmi") or b"sinf" in info
                              for codec, info in entries):
            raise ValueError("Encrypted or unsupported audio/video track")
        tracks.add(handler)
    if tracks != {b"vide", b"soun"}:
        raise ValueError("No audio or video track in this playlist")


def fetch(http, url):
    if not url.startswith("https://"):
        raise ValueError("Expected HTTPS media URL")
    with http.request("GET", url, preload_content=False) as response:
        if response.status != 200:
            raise ValueError(f"Unexpected HTTP {response.status} from media server")
        return response.read()


def fragment(http, url):
    data = fetch(http, url)
    if len(data) < BOX.size:
        raise ValueError("Truncated MP4 fragment")
    size, tag = BOX.unpack_from(data)
    if tag != b"moof" or not BOX.size < size <= len(data) - BOX.size:
        raise ValueError("Unsupported MP4 fragment header")
    media_size, tag = BOX.unpack_from(data, size)
    if tag != b"mdat" or media_size <= BOX.size or size + media_size != len(data):
        raise ValueError("Incomplete or unsupported MP4 media fragment")
    return data


def resume(stream, initial):
    """Skip complete moof/mdat pairs, discard a torn final write and return their sizes."""
    length = stream.seek(0, 2)
    if not length:
        stream.write(initial)
        return []
    stream.seek(0)
    if stream.read(len(initial)) != initial:
        raise ValueError("Partial file differs from this stream. Choose another output path.")
    sizes = []
    while stream.tell() < length:
        start = stream.tell()
        for expected in (b"moof", b"mdat"):
            header = stream.read(BOX.size)
            if len(header) < BOX.size:
                break
            size, tag = BOX.unpack(header)
            if tag != expected or size < BOX.size:
                raise ValueError("Invalid partial MP4")
            if stream.seek(size - BOX.size, 1) > length:
                break
        else:
            sizes.append(stream.tell() - start)
            continue
        stream.seek(start)
        stream.truncate()
        break
    return sizes


class LivePlaylist:
    """An HLS playlist of the finished segments, to watch the partial file while it grows."""

    def __init__(self, path, init_size, durations, total):
        self.file = path.open("w")
        self.durations = iter(durations)
        self.offset = init_size
        self.file.write("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-PLAYLIST-TYPE:EVENT\n"
                        f"#EXT-X-TARGETDURATION:{math.ceil(max(durations))}\n"
                        f"#EXT-X-START:TIME-OFFSET=0\n# {total} segments\n"
                        f'#EXT-X-MAP:URI="video.mp4",BYTERANGE="{init_size}@0"\n')

    def add(self, size):
        self.file.write(f"#EXTINF:{next(self.durations):.6f},\n"
                        f"#EXT-X-BYTERANGE:{size}@{self.offset}\nvideo.mp4\n")
        self.file.flush()
        self.offset += size

    def __enter__(self):
        return self

    def __exit__(self, error, *_):
        if not error:
            self.file.write("#EXT-X-ENDLIST\n")
        self.file.close()


def download(url, height, output, sample):
    """Resolve a fresh playlist and publish a complete MP4 without overwriting files."""
    if output.exists():
        raise FileExistsError(f"{output} already exists")
    master, headers = discover(url)
    retries = urllib3.Retry(total=3, backoff_factor=0.5, status_forcelist=(500, 502, 503, 504))
    partial = output.with_name(f".{output.name}.av.part")
    live = output.with_name(f".{output.name}.m3u8")
    with urllib3.PoolManager(headers=headers, timeout=30, retries=retries, maxsize=WORKERS) as http:
        master_playlist = fetch(http, master).decode()
        if "#EXT-X-SESSION-KEY" in master_playlist:
            raise ValueError("Expected an unencrypted movie playlist")
        variant = urljoin(master, select_variant(master_playlist, height))
        playlist = fetch(http, variant).decode()
        init = re.search(r'#EXT-X-MAP:URI="([^"]+)"', playlist)
        if not init or "#EXT-X-KEY" in playlist or "#EXT-X-ENDLIST" not in playlist:
            raise ValueError("Expected an unencrypted fragmented MP4 movie playlist")
        initial = fetch(http, urljoin(variant, init[1]))
        require_clear_tracks(initial)
        segments = [urljoin(variant, line) for line in playlist.splitlines() if line and line[0] != "#"]
        durations = [float(value) for value in re.findall(r"^#EXTINF:([\d.]+)", playlist, re.M)]
        if not segments or len(durations) != len(segments):
            raise ValueError("Empty or incomplete playlist")
        if sample:
            segments = segments[:2]

        with (partial.open("a+b") as stream, ThreadPoolExecutor(WORKERS) as pool,
              LivePlaylist(live, len(initial), durations, len(segments)) as finished):
            sizes = resume(stream, initial)
            done = len(sizes)
            if done > len(segments):
                raise ValueError("Partial file is longer than this download")
            for size in sizes:
                finished.add(size)
            while done < len(segments):
                batch = segments[done:done + WORKERS * 2]
                for data in pool.map(lambda link: fragment(http, link), batch):
                    stream.write(data)
                    stream.flush()  # list a segment only once it can be read
                    finished.add(len(data))
                    done += 1
                    print(f"\r{height}p video: {done}/{len(segments)} segments {stream.tell()} bytes",
                          end="", file=sys.stderr, flush=True)
    with TemporaryDirectory(dir=output.parent) as folder:
        temp = Path(folder) / "video.mp4"
        subprocess.run(["ffmpeg", "-v", "error", "-abort_on", "empty_output_stream", "-i", partial,
                        "-map", "0:v:0", "-map", "0:a:0", "-c", "copy", "-movflags", "+faststart", temp],
                       check=True)
        output.hardlink_to(temp)
    partial.unlink()
    live.unlink()
    print(f"\nSaved video with audio to {output}", file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description="Download an MP4 with audio from a Vidcore movie page.")
    parser.add_argument("movie", nargs="?", default="tt0427340",
                        help="IMDb ID or Vidcore movie URL (default %(default)s)")
    parser.add_argument("-q", "--quality", type=int, default=720, help="picture height (default 720)")
    parser.add_argument("-o", "--output", type=Path, help="MP4 path (default in ~/Downloads)")
    parser.add_argument("--sample", action="store_true", help="save only the first two segments")
    args = parser.parse_args()
    movie = re.fullmatch(r"(?:https://vidcore\.io/movie/)?(tt\d+|\d+)/?", args.movie)
    if not movie:
        parser.error("Expected an IMDb ID or https://vidcore.io/movie/<movie ID>")
    suffix = "-sample" if args.sample else ""
    output = args.output or Path.home() / "Downloads" / f"{movie[1]}-{args.quality}p{suffix}.mp4"
    try:
        download(f"https://vidcore.io/movie/{movie[1]}", args.quality, output, args.sample)
    except KeyboardInterrupt:
        sys.exit("\nStopped. Repeat the command to resume.")
    except (BrowserError, urllib3.exceptions.HTTPError, OSError, ValueError, KeyError,
            StructError, subprocess.CalledProcessError) as error:
        sys.exit(f"Error: {error}")


if __name__ == "__main__":
    main()
