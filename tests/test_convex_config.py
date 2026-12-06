import os
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import utilis.generations as gen

RESULTS = []


def check(name, cond, detail=""):
    RESULTS.append(cond)
    print(("PASS  " if cond else "FAIL  ") + name + ("" if cond else f"   [{detail}]"))


def main() -> int:
    check("a default Convex URL is bundled", gen.DEFAULT_CONVEX_URL.endswith("/generations"),
          gen.DEFAULT_CONVEX_URL)
    check("the URL is https", gen.DEFAULT_CONVEX_URL.startswith("https://"), gen.DEFAULT_CONVEX_URL)
    # No _MEIPASS in a dev process, so the bundled token resolves to empty.
    check("no bundled token in dev", gen._bundled_token() == "", repr(gen._bundled_token()))

    # PyInstaller extracts data files to sys._MEIPASS. Simulate it, including
    # a UTF-8 BOM, which Windows tooling likes to add and which would otherwise
    # ride along inside the Authorization header and 401 every post.
    previous = getattr(sys, "_MEIPASS", None)
    with tempfile.TemporaryDirectory() as tmp:
        Path(tmp, "convex_token.txt").write_bytes(b"\xef\xbb\xbftok-from-bundle\n")
        sys._MEIPASS = tmp
        try:
            resolved = gen._bundled_token()
        finally:
            if previous is None:
                del sys._MEIPASS
            else:
                sys._MEIPASS = previous
    check("bundled token is read from _MEIPASS", resolved == "tok-from-bundle", repr(resolved))

    print(f"\n{'ALL PASS' if all(RESULTS) else 'FAILURES'}: {sum(RESULTS)}/{len(RESULTS)}")
    return 0 if all(RESULTS) else 1


if __name__ == "__main__":
    raise SystemExit(main())
