#!/usr/bin/env python3
"""Search 1337x movies (most seeders first) and print JSON: [{title, url, size, se, le}, ...]

Standard library only.

    python3 scrape_1337x.py batman
    python3 scrape_1337x.py "the dark knight" --pages 3 -o out.json
"""
import argparse
import json
import re
import sys
import time
from html.parser import HTMLParser
from urllib.error import URLError
from urllib.parse import quote, urljoin
from urllib.request import Request, urlopen

SEARCH_URL = "https://1337x.fi/sort-category-search/{query}/Movies/seeders/desc/{page}/"
# Class on each <td> -> output key
COLUMNS = {"name": "title", "size": "size", "seeds": "se", "leeches": "le"}


class ListingParser(HTMLParser):
    def __init__(self, base_url):
        super().__init__()
        self.base_url = base_url
        self.rows = []
        self.row = None
        self.field = None

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if tag == "tr":
            self.row = {"title": "", "url": "", "size": "", "se": "", "le": ""}
        elif tag == "td" and self.row is not None:
            classes = (attrs.get("class") or "").split()
            self.field = next((COLUMNS[c] for c in classes if c in COLUMNS), None)
        elif tag == "a" and self.field == "title":
            href = attrs.get("href") or ""
            if href.startswith("/torrent/"):
                self.row["url"] = urljoin(self.base_url, href)

    def handle_data(self, data):
        if self.row is not None and self.field:
            self.row[self.field] += data

    def handle_endtag(self, tag):
        if tag == "td":
            self.field = None
        elif tag == "tr" and self.row is not None:
            if self.row["url"]:  # skips the header row
                row = {k: " ".join(v.split()) for k, v in self.row.items()}
                for key in ("se", "le"):
                    digits = row[key].replace(",", "")
                    row[key] = int(digits) if digits.isdigit() else None
                self.rows.append(row)
            self.row = None


def fetch(url):
    request = Request(url, headers={"User-Agent": "Mozilla/5.0"})
    with urlopen(request, timeout=30) as response:
        return response.read().decode("utf-8", errors="replace")


def words_in(text):
    return re.findall(r"[^\W_]+", re.sub("['’]", "", text.lower()))


def matches(words, title):
    """True if every search word starts a word in the title (numbers must be exact)."""
    tokens = words_in(title)
    return all(
        w in tokens or (not w.isdigit() and any(t.startswith(w) for t in tokens))
        for w in words
    )


def fetch_rows(url):
    parser = ListingParser(url)
    parser.feed(fetch(url))
    return parser.rows


def scrape(search, pages=None, delay=1.5):
    words = words_in(search)
    if not words:
        raise ValueError("search text is empty")
    if pages is None:
        pages = 1 if len(words) == 1 else 5
    # The site returns titles matching ANY word, so "the dark knight" is mostly
    # noise. Search for the longest word and keep titles containing all of them.
    query = quote(max(words, key=len), safe="")

    results, seen = [], set()
    for page in range(1, pages + 1):
        if page > 1:
            time.sleep(delay)
        url = SEARCH_URL.format(query=query, page=page)
        try:
            rows = fetch_rows(url)
            if not rows:  # the site sometimes serves an empty page; retry once
                time.sleep(delay)
                rows = fetch_rows(url)
        except (URLError, TimeoutError) as error:
            if not results:
                raise
            print(f"page {page}: {error}; keeping earlier pages", file=sys.stderr)
            break
        new = [r for r in rows if r["url"] not in seen]
        if not new:  # past the last page
            break
        seen.update(r["url"] for r in new)
        found = [r for r in new if matches(words, r["title"])]
        print(f"page {page}: {len(found)} of {len(new)} rows match", file=sys.stderr)
        results.extend(found)
    return results


def write(rows, stream):
    json.dump(rows, stream, indent=2, ensure_ascii=False)
    stream.write("\n")


def main():
    ap = argparse.ArgumentParser(description="Search 1337x movies and output JSON.")
    ap.add_argument("search", help='text to search for, e.g. "the dark knight"')
    ap.add_argument("-p", "--pages", type=int, help="pages to fetch (default: 1, or 5 for several words)")
    ap.add_argument("-d", "--delay", type=float, default=1.5, help="seconds between pages")
    ap.add_argument("-o", "--output", help="JSON file (default: stdout)")
    args = ap.parse_args()

    try:
        rows = scrape(args.search, args.pages, args.delay)
    except (URLError, TimeoutError, ValueError) as error:
        sys.exit(f"error: {error}")
    if not rows:
        sys.exit("error: no matching results")

    if args.output:
        with open(args.output, "w", encoding="utf-8") as f:
            write(rows, f)
        print(f"saved {len(rows)} rows to {args.output}", file=sys.stderr)
    else:
        write(rows, sys.stdout)


if __name__ == "__main__":
    main()
