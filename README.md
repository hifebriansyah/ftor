# FTor

Open [FTor](http://mf-asus.local:3005/) on the home network. The service listens on
`192.168.0.42:3005` without a login. Anyone who can reach that address can read
the library and queue downloads. Keep it on a trusted network.

Search by title or IMDb ID. The calendar uses US theatrical dates from
[Box Office Mojo by IMDbPro](https://www.boxofficemojo.com/calendar/), with the
day and Monday to Sunday week calculated on the server. IMDb provides title
suggestions. Box Office Mojo supplies film details and all-time worldwide
box office rankings. Cinemeta supplements film details and MetaHub supplies artwork.

My list and playback position are stored per browser and address. Downloads are
shared. Sample saves the first two video segments. Download saves the complete
MP4 with audio when the source provides unencrypted audio and video. Each job
needs enough room for both the partial file and the final MP4. Pause stops a
download and lets the next one start; Resume continues where it stopped. A
download cut off by a restart comes back as paused. A running download shows its
percentage, size so far and speed, and can already be watched: Play works in the
part that is on the server, and moves on to the complete file when it is ready.
Ready files are rediscovered when the service starts. The trash button deletes a
finished, paused or failed video from the server for everyone, together with its
partial file. Pause a running download to delete it.

## Subtitles

The subtitle button in the player bar lists the subtitles OpenSubtitles has for the
movie, by language. The page asks Stremio's public OpenSubtitles add-on for them by
IMDb ID, so it needs no account, only internet on the watching device. "Use my own
file" takes an `.srt` or `.vtt` file of up to 1 MB instead.

The page converts the choice to WebVTT and the server keeps it as
`media/<IMDb ID>.vtt`, for every quality and device. Deleting the last video of a movie
deletes it too. Versions of a movie differ, so try another entry, or move the text by
half a second with − and +, when it does not match the sound. The timing, the language
and whether subtitles are shown are remembered per browser.

Keys: Space plays and pauses, the arrows skip 5 seconds, F is full screen, M mutes and
C shows or hides the subtitles.

## ASUS installation

- `~/ftor` is a git checkout of `main` and the Rust binary is `~/.local/bin/ftor`.
  Do not edit files there: the deploy script refuses to run over local changes.
- The user service runs in `~/.local/share/ftor`. It contains the `media` and
  `cache` folders and a link to `~/ftor/vidcore.py`.
- The worker uses the Python environment in `tools/venv`, Playwright Firefox
  in `tools/browsers` and FFmpeg from imageio-ffmpeg. The server also uses curl.
- Check service status with `systemctl --user status ftor` and logs with
  `journalctl --user -u ftor -n 50`. Restart only when the queue is idle.

## Watching an unfinished download

`vidcore.py` appends finished segments to `media/.<file>.av.part` and lists each
one, with its place in that file, in the HLS playlist `media/.<file>.m3u8`. The
server offers both under `/live/<file>/`. The page plays them with hls.js
(`vendor/`, loaded only when needed), or with the browser's own HLS support. Both
files are removed when the MP4 is complete, and the page then switches to it.

## Deploy

Push to `main`, then run the script on the ASUS:

```sh
ssh mf@192.168.0.42 '~/ftor/deploy.sh'
```

It pulls only the latest commit of `main`, runs the Python and Rust tests, builds
on the ASUS and restarts the service. It stops if a download is running, unless
you add `--force`. If the new build does not answer, it puts the previous binary
back. It needs git, gcc and Rust (rustup, in `~/.cargo`), none of which run in the
background.

## Build and test

The Rust binary embeds the HTML, CSS and JavaScript. From this folder, run
`cargo test --locked` and `python -m unittest -v` in a Python environment with
Playwright and urllib3. `cargo build --release --locked` writes the executable to
`target/release/ftor`. Without `FTOR_ADDR` it listens on `127.0.0.1:3005`.
