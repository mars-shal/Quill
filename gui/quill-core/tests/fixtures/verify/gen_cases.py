"""Generate gui/quill-core/tests/fixtures/verify_cases.json from the real Python
helpers in utilis/verification.py. Pure functions only; nothing here touches
the network.

Run from the repository root:

  .venv/bin/python -I -c "import sys; sys.path.insert(0, '.'); \
      exec(open('gui/quill-core/tests/fixtures/verify/gen_cases.py').read())"
"""

import json
import random
import re
import struct
import urllib.parse

from bs4 import BeautifulSoup

from utilis import verification as v

OUT = "gui/quill-core/tests/fixtures/verify_cases.json"


def fl(x: float) -> str:
    """A float as its IEEE-754 bits (hex), so the comparison is exact."""
    return struct.pack(">d", x).hex()


def ranges(predicate) -> list[list[int]]:
    out: list[list[int]] = []
    for cp in range(0x110000):
        if 0xD800 <= cp <= 0xDFFF:
            continue
        if predicate(chr(cp)):
            if out and out[-1][1] == cp - 1:
                out[-1][1] = cp
            else:
                out.append([cp, cp])
    return out


word = re.compile(r"\w")
digit = re.compile(r"\d")
space = re.compile(r"\s")
doi_class = re.compile(r"[-._;()/:A-Z0-9]", re.I)
literal_i = re.compile("i", re.I)
literal_s = re.compile("s", re.I)

cases: dict = {
    "classes": {
        "word": ranges(lambda c: word.fullmatch(c) is not None),
        "digit": ranges(lambda c: digit.fullmatch(c) is not None),
        "space": ranges(lambda c: space.fullmatch(c) is not None),
        "doi_char": ranges(lambda c: doi_class.fullmatch(c) is not None),
        "ci_i": ranges(lambda c: literal_i.fullmatch(c) is not None),
        "ci_s": ranges(lambda c: literal_s.fullmatch(c) is not None),
        "digit_values": [[ord(c), int(c)] for c in map(chr, range(0x110000)) if digit.fullmatch(c)],
    }
}

# -- extract_dois -----------------------------------------------------------
doi_texts = [
    "",
    "no identifiers here",
    "See 10.1038/nature12373 and 10.1038/NATURE12373.",
    "(doi:10.1000/xyz123).",
    "10.123/short is too short, 10.1234567890/long is too long",
    "x10.1234/abc has no boundary before it, but _10.1234/abc neither",
    "10.1234/abc_def and 10.1234/abc- and 10.1234/abc.",
    "10.5555/a;b:c(d)e/f, then 10.5555/g(h).",
    "https://doi.org/10.1016/j.cell.2020.01.001.",
    "10.1234/\u00e9 and 10.1234/abc\u00e9 and 10.1234/\u00e9abc",
    "10.\u0661\u0662\u0663\u0664/abc and 10.1234/\u0661",
    "10.1234/\u017ftudy and 10.1234/\u212a and 10.1234/\u0130\u0131",
    "10.1000/182\n10.1000/183\n10.1000/182",
    "10.12345/a-- and 10.1234/(abc) and 10.1234/a)b)",
    "10.1234/ nothing after the slash, 10.1234// and 10.1234/_ and 10.1234/__a",
    "10.12345/ab.cd.ef..., 10.12345/ab:cd; 10.12345/Z",
    "[10.1038/s41586-020-2649-2] (10.1126/science.abc1234)",
    "10.1234/abc10.5678/def",
    "10.1234/\u00e0b_\u00e0",
    "\u0661 10.1234/ok \u0661",
    "10.1234/abc\u0301 and 10.1234/abc\u0301d",
    "10.1007/978-3-030-12345-6_7, 10.1002/(SICI)1097-0258(19980815/30)17:15/16<1661::AID-SIM968>3.0.CO;2-2",
    "10.1109/5.771073 10.1109/5.771073.",
    "DOI 10.48550/arXiv.2303.08774, accessed 2024.",
    "10.1234/abc\u2028def and 10.1234/abc\u00a0def",
    "10.1234/ABC and 10.1234/abc and 10.1234/Abc",
]
cases["extract_dois"] = [{"in": t, "out": v.extract_dois(t)} for t in doi_texts]

# -- extract_urls -----------------------------------------------------------
url_texts = [
    "",
    "plain text",
    "http://a.com/x, https://b.org/y). HTTP://C.NET/Z",
    "see https://doi.org/10.1/x and https://dx.doi.org/10.2/y",
    "<http://e.com/a> and [x](http://f.com/p) and (http://g.com/q)",
    "http://a.com/x http://a.com/x http://a.com/x.",
    "https:// and http:/x and httpss://x and hTTpS://x.y/ z",
    "http://a.com/x; https://b.com/y: https://c.com/z,",
    "HTTPS://DOI.ORG/10.1/x kept, https://doi.org/10.1/x dropped",
    "https://ex.com/a]b and https://ex.com/a\u00a0b and https://ex.com/a\u3000b",
    "\u017fttp://nope and http\u017f://yes.example/p and http://\u017f",
    "http://" + "a" * 50 + ".com/" + "b" * 50,
    "https://ex.com/path?q=1&r=2#frag.",
    "see http://\u00e9xample.org/\u00fc),",
    "http://x\nhttps://y\thttp://z",
    "ftp://nope and file:///nope and https://yes.example/",
    "http://a.com/x..;;::)))",
]
cases["extract_urls"] = [{"in": t, "out": v.extract_urls(t)} for t in url_texts]

# -- title_similarity -------------------------------------------------------
rng = random.Random(20260101)
pairs = [
    ("", ""),
    ("abc", ""),
    ("", "abc"),
    ("Attention Is All You Need", "attention is all you need"),
    ("Attention Is All You Need", "Attention is all we need"),
    ("The quick brown fox", "A quick brown dog"),
    ("\u00c0 la recherche du temps perdu", "a la recherche du temps perdu"),
    ("\u0130stanbul", "istanbul"),
    ("\u03a3\u03af\u03c3\u03c5\u03c6\u03bf\u03c2", "\u03c3\u03af\u03c3\u03c5\u03c6\u03bf\u03c3"),
    ("aaaa", "aaaaaaaa"),
    ("ab" * 100, "ab" * 101),
    ("a" * 250, "a" * 250),
    ("a" * 250, "b" * 250),
    ("xyz " * 80, "xyz " * 60 + "abc"),
]
text_pool = (
    "Deep learning for citation verification across open scholarly indexes and "
    "a survey of plagiarism detection methods in long form academic writing "
)
for _ in range(60):
    la, lb = rng.randint(1, 400), rng.randint(1, 400)
    pairs.append((
        "".join(rng.choice(text_pool) for _ in range(la)),
        "".join(rng.choice(text_pool) for _ in range(lb)),
    ))
alphabet = "ab c"
for _ in range(60):
    la, lb = rng.randint(150, 700), rng.randint(150, 700)
    pairs.append((
        "".join(rng.choice(alphabet) for _ in range(la)),
        "".join(rng.choice(alphabet) for _ in range(lb)),
    ))
for _ in range(60):
    base = "".join(rng.choice(text_pool) for _ in range(rng.randint(200, 500)))
    cut = rng.randint(0, len(base) // 2)
    pairs.append((base, base[cut:] + base[:cut]))
for _ in range(80):
    la, lb = rng.randint(0, 30), rng.randint(0, 30)
    pairs.append((
        "".join(rng.choice("abcde ") for _ in range(la)),
        "".join(rng.choice("abcde ") for _ in range(lb)),
    ))
cases["title_similarity"] = [{"a": a, "b": b, "out": fl(v.title_similarity(a, b))} for a, b in pairs]

# -- reference_query --------------------------------------------------------
queries = [
    "",
    "   ",
    "1. Attention is all you need. (2017). NeurIPS. https://arxiv.org/abs/1706.03762",
    "[12] Smith J. A title here. 2020. doi:10.1234/abc",
    "  [3]   Spaced   title (2019) HTTP://EXAMPLE.ORG/X  ",
    "7.Title without space after the dot",
    "12. 2020",
    "[1]",
    "1.",
    "Plain title, 2001. DOI: 10.1000/182",
    "A title doi:10.1000/182 https://example.org/x",
    "A title https://example.org/x doi:10.1000/182",
    "A title https://example.org/x and more",
    "A title doi: 10.1000/182 extra words",
    "Title\thttps://example.org/\u00e9\n",
    "[x] not a mark 1. nor this",
    "\u0661\u0662. Arabic digits title (2020)",
    "Title   DOI:   10.1/x   ",
    "Title \u0131\u0130 DOI:10.1/x",
    "Title http://",
    "Title https:// x",
    "https://example.org/only-a-url",
    "doi:10.1/only",
    "1. doi:10.1/only",
    "T HTTPS://x.y/z",
    "T \u017fttps://x.y/z T HTTP\u017f://x.y/z",
]
cases["reference_query"] = [{"in": q, "out": v.reference_query(q)} for q in queries]

# -- title_match_score ------------------------------------------------------
score_pairs = [
    ("", ""),
    ("1. Attention is all you need. (2017). NeurIPS. https://arxiv.org/abs/1706.03762", "Attention Is All You Need"),
    ("Attention Is All You Need (2017)", "Attention"),
    ("The role of the in of and", "of the and in"),
    ("Deep residual learning for image recognition. He et al. (2016)", "Deep Residual Learning for Image Recognition"),
    ("Deep residual learning", "Identity mappings in deep residual networks"),
    ("Language models are few-shot learners, 2020", "Language Models are Few-Shot Learners"),
    ("A completely different reference", "Quantum chromodynamics on a lattice"),
    ("x", "y z"),
    ("Caf\u00e9 society and the 1920s (n.d.)", "Caf\u00e9 Society and the 1920s"),
    ("BERT: pre-training of deep bidirectional transformers (2019)", "BERT: Pre-training of Deep Bidirectional Transformers for Language Understanding"),
    ("one two three four", "four three two one"),
    ("a b", "a b"),
    ("ab cd", "ab cd ef"),
    ("1. Title 12 34 (2020)", "Title 12 34"),
]
cases["title_match_score"] = [
    {"reference": r, "title": t, "out": fl(v.title_match_score(r, t))} for r, t in score_pairs
]

# -- _sentences -------------------------------------------------------------
long_s = "This sentence has well over twelve separate words in it so it will be kept by the splitter."
sent_texts = [
    "",
    "Short one. Another short. Yet another.",
    long_s,
    long_s + " " + long_s,
    long_s + "\n\n" + long_s + "\t" + long_s,
    long_s.replace(".", "!") + " " + long_s.replace(".", "?"),
    "One two three four five six seven eight nine ten eleven twelve. Next",
    "One two three four five six seven eight nine ten eleven twelve.Glued words stay together here as one long piece of text indeed.",
    "# A heading with plenty of words in it so that it passes the twelve word threshold easily.\n\nBody.",
    long_s + "\u00a0" + long_s + "\u2003" + long_s + "\u3000end",
    "Dr. Smith went to Washington D.C. on Tuesday to meet the board about the annual budget review.   Then he left.",
    "word " * 12,
    "word " * 11 + "word.   word " * 12,
    "   leading space. " + long_s,
    "  \x1c\x1d" + long_s + "\x1e\x1f next.",
    "Line one has twelve words in total, count them: a b c d e f g.\nLine two has twelve words in total, count them: a b c d e f g.",
    long_s + " \u0130 " + long_s,
]
cases["sentences"] = [{"in": t, "out": v._sentences(t)} for t in sent_texts]

# -- _ngram_overlap ---------------------------------------------------------
ngram_pairs = [
    ("", "", 4),
    ("a b c d", "a b c d", 4),
    ("a b c", "a b c d", 4),
    ("the quick brown fox jumps over the lazy dog", "a quick brown fox jumps over the sleepy cat", 4),
    ("the quick brown fox jumps over the lazy dog", "the quick brown fox jumps over the lazy dog", 4),
    ("Don't stop believing, hold on to that feeling", "don't stop believing hold on", 4),
    ("one two three four five", "five four three two one", 3),
    ("repeat repeat repeat repeat repeat repeat", "repeat repeat repeat repeat", 4),
    ("Caf\u00e9 au lait is a drink made of coffee and milk", "Caf\u00e9 au lait is a drink", 4),
    ("\u0130stanbul is a big city in the north west of the country", "i\u0307stanbul is a big city", 4),
    ("x1 y2 z3 w4 v5", "x1 y2 z3 w4 u6", 4),
    ("a-b c-d e-f g-h", "a b c d e f g h", 2),
]
cases["ngram_overlap"] = [
    {"a": a, "b": b, "n": n, "out": fl(v._ngram_overlap(a, b, n))} for a, b, n in ngram_pairs
]

# -- _reference_lines -------------------------------------------------------
ref_docs = [
    "",
    "Intro text.\n\nReferences\n1. Smith, J. (2020). A study of things. Journal of Stuff. https://example.org/smith\n2. Jones, K. (2019). Another study of other things. https://example.org/jones",
    "[1] Attention is all you need (2017) https://arxiv.org/abs/1706.03762\n[2] Short (n.d.) http://x.y/z\n[3] No year here http://x.y/z",
    "- Smith J. (2020) A long title that goes on for a while without a url or a number marker here\n* Another Author (1999) Another long title that goes on for a while without a url or marker",
    "Smith J, Doe A (2021) A paper with an author-year start and a long enough title to count",
    "Smith J. (2021) A paper with an author-year start and a long enough title to count",
    "1. Some numbered line that has no year and no link at all in it, but many words for the check",
    "1. 2020 doi 10.1234/abc is already resolved\n2. Another (2021) doi reference line with enough words to count as one doi",
    "Plain sentence from 1999 with many words and nothing reference-like about its start at all here.",
    "Plain sentence from 1999 with many words and doi mentioned somewhere inside the sentence itself.",
    "1.\u00a0Smith (2020) http://example.org/with-nbsp\n1.\u3000Jones (2020) http://example.org/with-ideographic-space",
    "\u0661. Smith (2020) http://example.org/arabic-digit\n[\u0662] Jones (2020) http://example.org/arabic-digit-bracket",
    "A\u2028B 1. Smith (2020) http://example.org/ls\u2029[3] Jones (2020) http://example.org/ps\x85[4] Lee (2020) http://x.y/z\x0b[5] Kim (2020) http://x.y/z\x0c[6] Poe (2020) http://x.y/z\x1c[7] Ray (2020) http://x.y/z",
    "[1] Smith (2020) http://a.b/c\r\n[2] Jones (2020) http://a.b/c\r[3] Lee (2020) http://a.b/c\n\n\n[4] Kim (2020) http://a.b/c",
    "\t - * [1] Tabbed and bulleted (2020) http://a.b/c * - \t",
    "Smith 2020 mentions year 12020 and 20201 and 1999a and a1999 and _2020 and 2020_ here for the boundary check yes",
    "Title With Capital Start, 2019 and a rather long continuation that has more than eight words overall",
    "Title (2019) and a rather long continuation that has more than eight words overall in the line",
    "Ti" + "x" * 85 + " (2019) a rather long continuation that has more than eight words overall in the line",
    "T" + "x" * 78 + "(2019) a rather long continuation that has more than eight words overall in the line",
    "T" + "x" * 79 + "(2019) a rather long continuation that has more than eight words overall in the line",
    "Tx.y (2019) the dot early on prevents the author-year pattern from matching here, many words in line",
    "Tx(2019) a rather long continuation that has more than eight words overall in the line",
    "Txy2019 a rather long continuation that has more than eight words overall in the line",
    "Txy(2019 a rather long continuation that has more than eight words overall in the line",
    " ".join(["word"] * 61) + " (2020) http://too.long/",
    " ".join(["word"] * 60) + " (2020) http://sixty.words/",
    "[1] " + "z" * 400 + " (2020) http://very.long/line",
    "\u00e9 Starts with accent (2020) and a rather long continuation that has more than eight words http://x.y",
    "[1] Entry (2020) DOI: 10.1234/ABC\n[2] Entry two (2021) http://x.y/10.1234/abc",
    "[1] \u0130 caf\u00e9 (2020) HTTP://X.Y\n[2] Plain (2020) Http://x.y",
]
ref_cases = []
for doc in ref_docs:
    dois = v.extract_dois(doc)
    ref_cases.append({"in": doc, "dois": dois, "out": v._reference_lines(doc, dois)})
    ref_cases.append({"in": doc, "dois": [], "out": v._reference_lines(doc, [])})
cases["reference_lines"] = ref_cases

# -- reference_numbers / dangling_citations ---------------------------------
cit_docs = [
    "",
    "No references at all [1] [2].",
    "Body cites [1] and [2] and [4].\n\n1. First\n2. Second\n3. Third",
    "Body cites [1], [1], [7], [7], [8].\n1. First\n2) Second\n",
    "A markdown [link](http://x.y) and a cite [9] and [9](not a cite) then [9].\n9) Nine",
    "[1](x) [2] [3](y) [3]\n1. one\n",
    "Four digits [1234] and [12] and [0] and [007] and [ 5 ] and [5 ].\n12. twelve\n7. seven",
    "Intro\n  3.  indented\n 03. zero three\n4.tight\n5. \n6.\t tab\n10)\tparen\n",
    "[\u0661] and [\u0662\u0663] and [\u0663]\n\u0661. one\n\u0662\u0663. twenty-three",
    "99999999999999999999999. huge number\n[1]",
    "See [1].\n1.\u00a0nbsp\n",
    "Line one\r\n1. one\r\n2. two\rcite [3] and [2]",
    "cite [3]\n1.\u2028 2. after separator\n3. three\x85 4. four",
    "text [12][13][14] and [15] [16]\n13. thirteen\n15. fifteen",
    "[5]: reference style link\n5. five\n",
    "  \x1c 1. odd leading separator\n[2]",
]
cases["reference_numbers"] = [
    {"in": t, "out": sorted(v.reference_numbers(t))} for t in cit_docs if "9999999999" not in t
]
cases["dangling_citations"] = [{"in": t, "out": v.dangling_citations(t)} for t in cit_docs]

# -- round(x, 3) ------------------------------------------------------------
vals = [0.0, 1.0, 0.0625, 0.1875, 0.4375, 0.5625, 0.3125, 0.8125, 2 / 3, 1 / 3, 0.0005, 0.0015, 0.0025, 0.9995, 0.35, 0.745, 0.7495, 0.7505]
for _ in range(300):
    n = rng.randint(1, 600)
    vals.append(2.0 * rng.randint(0, n) / (n + rng.randint(1, 600)))
cases["round3"] = [{"in": fl(x), "out": fl(round(x, 3))} for x in vals]

# -- quote ------------------------------------------------------------------
quote_in = [
    "10.1038/nature12373",
    "10.5555/a;b:c(d)e/f",
    "\"a phrase\" with spaces & symbols? #1 100%",
    "caf\u00e9 \u00fc\u4e2d\u6587 \U0001f600",
    "Title_with_underscores-and.dots~tilde",
    "",
    "a/b/c",
    "* ' ! ( ) , ; : @ = + $",
]
cases["quote"] = [{"in": s, "out": urllib.parse.quote(s)} for s in quote_in]

# -- html text (BeautifulSoup html.parser) ----------------------------------
snippets = [
    "",
    "plain text",
    "  plain   text with   spaces  ",
    'a <span class="searchmatch">phrase</span> in a snippet',
    'before<span class="searchmatch">mid</span>after',
    "&quot;quoted&quot; and &amp; ampersand &lt;tag&gt; &#39;apos&#39; &#x27;hex&#x27;",
    "non&nbsp;breaking and&nbsp;&nbsp;two",
    "<b>bold</b> <i>italic</i><br>line<br/>break",
    "<span class=\"a\">one</span>\n<span>two</span>",
    "5 &lt; 6 and 7 > 6 and a < b",
    "tom &amp jerry &copy; 2020 &unknown; &xyz",
    "&#8212; dash &#150; cp1252 &#128;",
    "<!-- comment -->visible<!-- another -->",
    "<script>var x = 1;</script>after script<style>p{}</style> end",
    "<p>para one</p><p>para two</p>",
    "<div class='x y' data-a=\"b > c\">attr gt</div>",
    "unterminated <span",
    "a &amp",
    "&",
    "&#",
    "&#x;",
    "tail &lt;",
    "<span>\u00e9\u00e8 unicode \u4e2d\u6587</span>",
    "<SPAN CLASS=\"X\">Upper</SPAN> case",
    "<?xml version=\"1.0\"?>text<!DOCTYPE html>after",
]
cases["html_text"] = [
    {"in": s, "out": BeautifulSoup(s, "html.parser").get_text(" ", strip=True)} for s in snippets
]

titles = [
    "",
    "<html><head><title>Hello</title></head><body>x</body></html>",
    "<html><head><title>  Padded \n title  </title></head></html>",
    "<title></title>",
    "<TITLE>Upper</TITLE>",
    "<title>A &amp; B &lt;c&gt;</title>",
    "<body>no title here</body>",
    "<title>First</title><title>Second</title>",
    "<svg><title>Svg title</title></svg><title>Doc title</title>",
    "<title>Caf\u00e9 \u4e2d\u6587</title>",
    "<title>with <b>markup</b> inside</title>",
    "<title>unclosed title text",
    "<title lang=\"en\">attr</title>",
    "<title>a</title><p>b</p>",
    "<head><title>x" + "y" * 300 + "</title></head>",
]
page_cases = []
for h in titles:
    soup = BeautifulSoup(h, "html.parser")
    title = (soup.title.string or "").strip() if soup.title else ""
    page_cases.append({"in": h, "out": title})
cases["page_title"] = page_cases

# -- quality helpers --------------------------------------------------------
qualities = [
    {},
    {"2yr_mean_citedness": 2.0},
    {"2yr_mean_citedness": 1.99, "cited_by": 49},
    {"cited_by": 50},
    {"2yr_mean_citedness": None, "cited_by": None},
    {"2yr_mean_citedness": 0, "cited_by": 50.0},
    {"2yr_mean_citedness": 3.5, "cited_by": 0},
]
cases["is_high_impact"] = [{"in": q, "out": v._is_high_impact(q)} for q in qualities]
quality_in = [
    ({}, {}, {}),
    ({"venue": "Nature", "year": 2020, "cited_by": 5, "is_oa": True, "is_retracted": False}, {"venue": "X", "year": 1999}, {"2yr_mean_citedness": 3.5}),
    ({"venue": "", "year": 0}, {"venue": "Crossref Venue", "year": 2001}, None),
    ({}, {"venue": "Only crossref"}, {"2yr_mean_citedness": None}),
    ({"venue": None, "year": None, "cited_by": 0, "is_oa": False, "is_retracted": True}, {}, {}),
]
cases["quality"] = [
    {"openalex": o, "crossref": c, "metrics": m, "out": v._quality(o, c, m)} for o, c, m in quality_in
]

with open(OUT, "w", encoding="utf-8") as handle:
    json.dump(cases, handle, ensure_ascii=True, separators=(",", ":"))
print({k: (len(x) if isinstance(x, list) else {kk: len(vv) for kk, vv in x.items()}) for k, x in cases.items()})
