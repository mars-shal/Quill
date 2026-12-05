import os
import sys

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
    print(f"\n{'ALL PASS' if all(RESULTS) else 'FAILURES'}: {sum(RESULTS)}/{len(RESULTS)}")
    return 0 if all(RESULTS) else 1


if __name__ == "__main__":
    raise SystemExit(main())
