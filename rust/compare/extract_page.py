#!/usr/bin/env python3
"""Extract PAGE from tracker.py into rust/assets/page.html, or check that the asset is up to date.

    python rust/compare/extract_page.py          # write rust/assets/page.html
    python rust/compare/extract_page.py --check  # exit 1 if it differs (used by cargo test / CI)
"""
import os
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
OUT = os.path.join(ROOT, "rust", "assets", "page.html")


def extract():
    with open(os.path.join(ROOT, "tracker.py"), encoding="utf-8") as f:
        src = f.read()
    page = src[src.index('PAGE = r"""'):]
    page = page[page.index('"""') + 3:]
    return page[:page.index('"""')]


def main():
    text = extract()
    if "--check" in sys.argv:
        try:
            with open(OUT, encoding="utf-8", newline="") as f:
                have = f.read()
        except OSError:
            have = None
        if have != text:
            sys.exit("rust/assets/page.html differs from PAGE in tracker.py; run python rust/compare/extract_page.py")
        return
    os.makedirs(os.path.dirname(OUT), exist_ok=True)
    with open(OUT, "w", encoding="utf-8", newline="") as f:
        f.write(text)


if __name__ == "__main__":
    main()
