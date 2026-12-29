"""Generate gui/quill-core/tests/fixtures/verify/e2e.json: a sample document,
the canned index responses (the routes a local mock server answers) and the
reports Python's own `analyse_document` / `annotate_references` produce for
that document when every service is redirected to the mock. Nothing here
reaches the real hosts: the session is wrapped so any URL that is not the mock
raises.

Run from the repository root:

  .venv/bin/python -I -c "import sys; sys.path.insert(0, '.'); \
      exec(open('gui/quill-core/tests/fixtures/verify/gen_e2e.py').read())"
"""

import json
import threading
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from utilis import verification as v

OUT = "gui/quill-core/tests/fixtures/verify/e2e.json"

S1 = (
    "The mitochondrion is a double membrane bound organelle found in most eukaryotic "
    "organisms and it generates most of the chemical energy needed to power the cell's "
    "biochemical reactions."
)
S2 = (
    "Our own original argument proposes an unusual synthesis of medieval trade routes "
    "and modern logistics networks that nobody has written down before this draft."
)
S3 = (
    "Large language models trained on web scale corpora often reproduce memorised "
    "passages verbatim when prompted with the opening words of a well known text."
)

DOCUMENT = f"""# Sample draft

Intro: the effect reported by Smith is real (10.1000/xyz123) and replicated [1], while a second claim cites [3] and [4]. Another DOI, 10.9999/missing404, does not resolve.

{S1} {S2}

{S3}

See {{{{BASE}}}}/page for the demo, {{{{BASE}}}}/old which redirects, and {{{{BASE}}}}/missing which is gone.

## References

1. Smith, J. (2020). A study of mock scholarship. Journal of Tests. doi:10.1000/xyz123
2. Doe, A. (2019). Deep learning for citation checks. Journal of Mock Studies.
4. Roe, B. (2018). An obscure unindexed pamphlet about nothing. Private press.
5. Poe, E. (2017). Totally unknown manuscript of the lost archive. Attic Press.
"""


def inverted(text: str) -> dict:
    index: dict[str, list[int]] = {}
    for pos, word in enumerate(text.split()):
        index.setdefault(word, []).append(pos)
    return index


def work(doi: str, title: str, **extra) -> dict:
    base = {
        "id": f"https://openalex.org/W-{doi.rsplit('/', 1)[-1]}",
        "doi": f"https://doi.org/{doi}",
        "title": title,
        "publication_year": 2020,
        "cited_by_count": 12,
        "is_retracted": False,
        "type": "article",
        "authorships": [],
        "primary_location": {
            "source": {"id": "https://openalex.org/S123", "display_name": "Journal of Tests", "issn_l": "1234-5678"}
        },
        "open_access": {"is_oa": True},
    }
    base.update(extra)
    return base


def route(path, body=None, query=(), status=200, headers=None, content_type="application/json"):
    return {
        "path": path,
        "query": list(query),
        "status": status,
        "headers": headers or {},
        "content_type": content_type,
        "body": body if isinstance(body, str) else json.dumps(body),
    }


ROUTES = [
    # Crossref: a resolvable DOI. 10.9999/missing404 has no route and 404s.
    route("/works/10.1000/xyz123", {"message": {
        "DOI": "10.1000/xyz123",
        "title": ["A study of mock scholarship"],
        "author": [{"given": "Jane", "family": "Smith"}, {"family": "Solo"}, {"given": "Only"}],
        "published-print": {"date-parts": [[2020, 5]]},
        "container-title": ["Journal of Tests"],
        "publisher": "Mock Press",
        "URL": "https://doi.org/10.1000/xyz123",
    }}),
    # OpenAlex work for the same DOI, with an ORCID and repeated institutions.
    route("/works/https://doi.org/10.1000/xyz123", work(
        "10.1000/xyz123", "A study of mock scholarship",
        authorships=[
            {"author": {"display_name": "Jane Smith", "orcid": "https://orcid.org/0000-0002-1825-0097"},
             "institutions": [{"display_name": "University of Mock", "country_code": "GB"},
                              {"display_name": "Mock Institute", "country_code": "GB"}]},
            {"author": {"display_name": "Solo", "orcid": None},
             "institutions": [{"display_name": "University of Mock", "country_code": "GB"}]},
        ],
    ), query=["mailto=eval@example.com"]),
    route("/works/https://doi.org/10.1000/deep2019", work(
        "10.1000/deep2019", "Deep Learning for Citation Checks",
        cited_by_count=7, is_retracted=True,
        primary_location={"source": {"id": "https://openalex.org/S456", "display_name": "Journal of Mock Studies", "issn_l": "8765-4321"}},
        open_access={"is_oa": False},
    )),
    route("/sources/S123", {
        "id": "https://openalex.org/S123", "display_name": "Journal of Tests", "issn_l": "1234-5678",
        "works_count": 1000, "cited_by_count": 50000,
        "summary_stats": {"2yr_mean_citedness": 3.5, "h_index": 80},
    }, query=["mailto=eval@example.com"]),
    route("/sources/S456", {
        "id": "https://openalex.org/S456", "display_name": "", "summary_stats": {"2yr_mean_citedness": 1.2, "works_count": 40},
    }),
    route("/w/api.php", {"search": [{"id": "Q42", "label": "A study of mock scholarship", "description": "a mock paper"}]},
          query=["action=wbsearchentities", "search=A study of mock scholarship", "limit=1"]),
    route("/v3.0/0000-0002-1825-0097/employments", {"affiliation-group": [
        {"summaries": [{"employment-summary": {"organization": {"name": "University of Mock"}}}]},
        {"summaries": [{"employment-summary": {"organization": {"name": "University of Mock"}}},
                       {"employment-summary": {"organization": {"name": "Mock Lab"}}},
                       {"employment-summary": {}}]},
    ]}),
    # Crossref bibliographic search: one good match, one weak match, one nothing.
    route("/works", {"message": {"items": [
        {"DOI": "10.1000/other", "title": ["Unrelated work"], "issued": {"date-parts": [[None]]}, "container-title": []},
        {"DOI": "10.1000/deep2019", "title": ["Deep Learning for Citation Checks"],
         "issued": {"date-parts": [[2019, 3]]}, "container-title": ["Journal of Mock Studies"]},
    ]}}, query=["query.bibliographic=", "Deep learning for citation checks", "rows=3", "mailto=eval@example.com"]),
    route("/works", {"message": {"items": [
        {"DOI": "10.1000/nope", "title": ["Completely different subject matter"],
         "issued": {"date-parts": [[2001]]}, "container-title": ["Other"]},
    ]}}, query=["query.bibliographic=", "obscure unindexed pamphlet"]),
    # Pages for the URL check.
    route("/page", "<html><head><title> Mock &amp; Page </title></head><body>hi</body></html>",
          content_type="text/html; charset=utf-8"),
    route("/old", "", status=301, headers={"Location": "/page"}, content_type="text/html"),
    # OpenAlex phrase search. S1: the exact search is empty, the plain search finds it.
    route("/works", {"results": []}, query=["filter=fulltext.search:", "mitochondrion is a double"]),
    route("/works", {"results": [{
        "id": "https://openalex.org/W-mito", "doi": "https://doi.org/10.1000/mito",
        "title": "Mitochondria and cellular energy", "abstract_inverted_index": inverted(S1),
    }]}, query=["search=The mitochondrion is a double", "per-page=3"]),
    # S3: the exact search finds a partial overlap (below the 0.35 threshold).
    route("/works", {"results": [{
        "id": "https://openalex.org/W-llm", "doi": None, "title": "Memorisation in language models",
        "abstract_inverted_index": inverted("large language models trained on web scale corpora"),
    }, {
        "id": "https://openalex.org/W-bare", "doi": "", "title": None, "abstract_inverted_index": None,
    }]}, query=["filter=fulltext.search:", "Large language models trained"]),
    # Wikipedia: S1 is a verbatim hit, S3 a snippet without the phrase.
    route("/w/api.php", {"query": {"search": [
        {"title": "Mitochondrion", "snippet": 'The <span class="searchmatch">mitochondrion is a double membrane bound organelle found in most eukaryotic organisms and</span> it generates most of the chemical &quot;energy&quot;'},
    ]}}, query=["action=query", "mitochondrion is a double membrane", "srlimit=3"]),
    route("/w/api.php", {"query": {"search": [
        {"title": "Language model", "snippet": 'A <span class="searchmatch">language</span> model is a &#039;probabilistic&#039; model of text'},
        {"title": "Large language model", "snippet": "x" * 400},
    ]}}, query=["action=query", "Large language models trained"]),
]


def matching_route(path: str, query: str):
    decoded_path = urllib.parse.unquote(path)
    decoded_query = urllib.parse.unquote_plus(query)
    for candidate in ROUTES:
        if candidate["path"] == decoded_path and all(part in decoded_query for part in candidate["query"]):
            return candidate
    return None


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):  # noqa: N802
        path, _, query = self.path.partition("?")
        found = matching_route(path, query)
        if found is None:
            self.send_response(404)
            self.send_header("Content-Length", "0")
            self.send_header("Connection", "close")
            self.end_headers()
            return
        body = found["body"].encode()
        self.send_response(found["status"])
        self.send_header("Content-Type", found["content_type"])
        for name, value in found["headers"].items():
            self.send_header(name, value)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
BASE = f"http://127.0.0.1:{server.server_address[1]}"
threading.Thread(target=server.serve_forever, daemon=True).start()

HOSTS = [
    "https://api.crossref.org",
    "https://api.openalex.org",
    "https://pub.orcid.org",
    "https://www.wikidata.org",
    "https://en.wikipedia.org",
]
original_get = v.SESSION.get
v.SESSION.trust_env = False


def guarded_get(url, **kwargs):
    for host in HOSTS:
        if url.startswith(host):
            url = BASE + url[len(host):]
            break
    else:
        assert url.startswith(BASE + "/"), f"refusing to leave the mock: {url}"
    return original_get(url, **kwargs)


v.SESSION.get = guarded_get

document = DOCUMENT.replace("{{BASE}}", BASE)
bundle = {
    "document": DOCUMENT,
    "routes": ROUTES,
    "analyse": v.analyse_document(document),
    "annotate": v.annotate_references(document),
}
server.shutdown()

text = json.dumps(bundle, indent=1, ensure_ascii=False).replace(BASE, "{{BASE}}")
with open(OUT, "w", encoding="utf-8") as handle:
    handle.write(text + "\n")
print(json.dumps(bundle["analyse"]["plagiarism"]["matches"][0], indent=1)[:600])
print("verified", bundle["analyse"]["verified_dois"], "dangling", bundle["analyse"]["dangling_citations"])
print([c["status"] for c in bundle["analyse"]["citations"]], [c["status"] for c in bundle["analyse"]["reference_lines"]])
print([(m["flagged"], m["best_similarity"], m["web_phrase_found"]) for m in bundle["analyse"]["plagiarism"]["matches"]])
print([u["status"] + ":" + u["title"] for u in bundle["analyse"]["url_checks"]])
print(bundle["annotate"]["summary"])
