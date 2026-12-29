"""Regenerates parity_cases.json: what the real Python parsers in
components/researchEngine.py make of the fixtures next to this file.

websearch.rs compares its own parsers with these results, so a change to the
Python scrapers shows up as a diff here and a failing Rust test.

Run from the repository root:
    .venv/bin/python -I gui/quill-core/tests/fixtures/websearch/gen_cases.py
"""

import json
import pathlib
import sys

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[4]))

from components.researchEngine import ResearchEngine as R  # noqa: E402
from utilis.safety import is_blocked_url  # noqa: E402


def engine_answering(body: bytes) -> R:
    """An engine whose one HTTP path returns ``body``, so only parsing runs."""
    engine = R.__new__(R)
    engine._http_get = lambda url, **kwargs: body
    return engine


def fixture(name: str) -> bytes:
    return (HERE / name).read_bytes()


HREFS = [
    "",
    "//duckduckgo.com/l/?uddg=https%3A%2F%2Fa.example%2Fx%3Fq%3D1%2B2&rut=z",
    "https://duckduckgo.com/l/?uddg=",
    "https://duckduckgo.com/l/?rut=only",
    "https://duckduckgo.com/y.js?ad_provider=bingv7aa",
    "/l/?uddg=https%3A%2F%2Fx.example%2F",
    "https://example.com/plain",
    "//example.org/proto-relative",
    "https://html.duckduckgo.com/l/?uddg=https%3A%2F%2Fsub.example%2F",
    "https://duckduckgo.com.evil.example/l/?uddg=https%3A%2F%2Fevil.example%2F",
    "https://duckduckgo.com/l/?uddg=https%3A%2F%2Ffirst.example%2F&uddg=https%3A%2F%2Fsecond.example%2F",
    "https://duckduckgo.com/l/?uddg=https%3A%2F%2Fcafe.example%2F%E2%82%AC+menu",
    "https://duckduckgo.com/lite/?uddg=https%3A%2F%2Fnot-l.example%2F",
]

URLS = [
    "",
    "   ",
    "https://example.com/pornhub-news",
    "https://es.pornhub.com/pornstars",
    "https://notpornhub.com/",
    "HTTP://BIT.LY/abc",
    "https://user@bit.ly:8080/abc",
    "https://t.co./x",
    "https://xxx.example.com/",
    "https://example.xxx/",
    "https://www.example.com/",
    "https://en.wikipedia.org/wiki/Rust_(programming_language)",
    "ftp://files.example.org/a",
    "javascript:alert(1)",
    "data:text/html,hi",
    "/relative/path",
    "http:///go/v1/token",
    "http:example.com",
    "https://",
    "http://127.0.0.1:8080/search?q=x",
    "https://stake.com/casino",
    "https://sub.stake.com.example.org/",
]

cases = {
    "duckduckgo": [
        {"fixture": name, "hits": engine_answering(fixture(name))._ddg("rust")}
        for name in ("ddg.html", "ddg_empty.html")
    ],
    "bing": [
        {"fixture": name, "hits": engine_answering(fixture(name))._bing("rust")}
        for name in ("bing.rss", "bing_bad.xml")
    ],
    "openalex": [
        {
            "fixture": "openalex.json",
            "hits": engine_answering(fixture("openalex.json"))._openalex_hits("rust"),
        }
    ],
    "resolve_ddg": [{"href": href, "url": R._resolve_ddg(href)} for href in HREFS],
    "blocked": [{"url": url, "blocked": is_blocked_url(url)[0]} for url in URLS],
}

(HERE / "parity_cases.json").write_text(
    json.dumps(cases, indent=1, ensure_ascii=False) + "\n", encoding="utf-8"
)
print({k: [len(c["hits"]) if "hits" in c else 1 for c in v] for k, v in cases.items()})
print([c["url"] for c in cases["blocked"] if c["blocked"]])
