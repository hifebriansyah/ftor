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
MP4 with audio when the source provides unencrypted audio and video. Each job needs enough room for both the partial file and the final
MP4. Requeue the same title, quality and sample setting to resume an interrupted
download. Ready files are rediscovered when the service starts.

## ASUS installation

- Source lives in `~/ftor` and the Rust binary in `~/.local/bin/ftor`.
- The user service runs in `~/.local/share/ftor`. It contains the `media` and
  `cache` folders and a link to `~/ftor/vidcore.py`.
- The worker uses the Python environment in `tools/venv`, Playwright Firefox
  in `tools/browsers` and FFmpeg from imageio-ffmpeg. The server also uses curl.
- Check service status with `systemctl --user status ftor` and logs with
  `journalctl --user -u ftor -n 50`. Restart only when the queue is idle.

## Build and test

The Rust binary embeds the HTML, CSS and JavaScript. From this folder, run
`cargo test --locked` and `python -m unittest -v` in a Python environment with
Playwright and urllib3. For an x86-64 Linux build on a Mac with rustup, use

```sh
rustup target add x86_64-unknown-linux-musl
CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld \
  cargo build --release --locked --target x86_64-unknown-linux-musl
```

The executable is `target/x86_64-unknown-linux-musl/release/ftor`. Without
`FTOR_ADDR` it listens on `127.0.0.1:3005`.
