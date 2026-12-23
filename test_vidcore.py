import unittest
from io import BytesIO
from pathlib import Path
from unittest.mock import patch

from vidcore import box, discover, main, require_clear_tracks, resume, select_variant


class VidcoreTests(unittest.TestCase):
    @patch("sys.platform", "linux")
    @patch("vidcore.sync_playwright")
    def test_linux_discovery_uses_headless_firefox(self, playwright):
        discover("https://vidcore.io/movie/tt0015324")
        playwright.return_value.__enter__.return_value.firefox.launch.assert_called_once_with(headless=True)

    def test_imdb_id_selects_page_and_filename(self):
        with patch("sys.argv", ["vidcore.py", "tt0015324", "--sample"]), patch("vidcore.download") as download:
            main()
        download.assert_called_once_with(
            "https://vidcore.io/movie/tt0015324", 720,
            Path.home() / "Downloads" / "tt0015324-720p-sample.mp4", True,
        )

    def test_resolution_preserves_variant_query(self):
        master = """#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=100,RESOLUTION=3840x1600
large.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=80,RESOLUTION=1728x720
sd/index.m3u8?s=abc
"""
        self.assertEqual(select_variant(master, 720), "sd/index.m3u8?s=abc")

    def test_requires_clear_audio(self):
        def track(handler, codec):
            description = box(b"stsd", bytes(8) + box(codec, b""))
            media = box(b"hdlr", bytes(8) + handler) + box(b"minf", box(b"stbl", description))
            return box(b"trak", box(b"mdia", media))

        video = track(b"vide", b"avc1")
        require_clear_tracks(box(b"moov", video + track(b"soun", b"mp4a")))
        for audio in (b"", track(b"soun", b"enca")):
            with self.subTest(audio=audio), self.assertRaises(ValueError):
                require_clear_tracks(box(b"moov", video + audio))

    def test_resume_discards_only_incomplete_fragment(self):
        init = box(b"ftyp", b"isom")
        segment = box(b"moof", b"info") + box(b"mdat", b"frame")
        for cut in (0, 1, 12, len(segment) - 1):
            with self.subTest(cut=cut):
                stream = BytesIO(init + segment + segment[:cut])
                done = resume(stream, init)
                self.assertEqual((done, stream.getvalue(), stream.tell()),
                                 (1, init + segment, len(init + segment)))

    def test_resume_refuses_unrelated_file(self):
        with self.assertRaises(ValueError):
            resume(BytesIO(b"different movie"), b"expected")


if __name__ == "__main__":
    unittest.main()
