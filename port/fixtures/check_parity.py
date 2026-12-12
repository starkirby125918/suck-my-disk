"""Validate the bilingual source mapping. This checks references, not test results."""
from collections import Counter
from functools import lru_cache
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[2]
DOCS = ROOT / "docs"


@lru_cache(maxsize=None)
def read(path):
    return path.read_text(encoding="utf-8")


def verify(path, title):
    source = read(path)
    if path.suffix == ".rs":
        return re.search(r"#\[test\]\s*(?:#\[[^\n]+\]\s*)*fn\s+" + re.escape(title) + r"\s*\(", source)
    if path.suffix == ".js":
        return f'test("{title}"' in source or f"test('{title}'" in source
    if path.suffix == ".py":
        return re.search(r"(?m)^\s*def " + re.escape(title) + r"\s*\(", source)
    return False


def mapping(doc, statuses):
    rows = []
    names = []
    for line in read(doc).splitlines():
        section = re.match(r"## \[.+?\]\(([^)]+\.swift)\)", line)
        if section:
            source = read(DOCS / section[1])
            names.extend(re.findall(r"(?m)^\s*@Test(?:\([^\n]*\))?\s+func\s+(\w+)\(", source))
        if not re.match(r"^\| \d+ \|", line):
            continue
        _, number, title, tests, status, detail, _ = (s.strip() for s in line.split("|"))
        label = statuses.index(status)
        refs = re.findall(r"\[\x60([^\x60]+)\x60\]\(([^)]+)\)", tests)
        if int(number) != len(rows) + 1 or not detail or (not refs and label != 2):
            raise ValueError(f"{doc.name} invalid row {number}")
        for check, target in refs:
            path = (DOCS / target).resolve()
            if not path.is_relative_to(ROOT / "port") or not verify(path, check):
                raise ValueError(f"{doc.name} row {number}, unresolved test {check} in {target}")
        rows.append((title.strip(chr(96)), refs, label))
    declared = sum(len(re.findall(r"(?m)^\s*@Test\b", read(f))) for f in
                   (ROOT / "Packages/DiskCore/Tests").rglob("*.swift"))
    if len(rows) != declared or [r[0] for r in rows] != names:
        raise ValueError(f"{doc.name} inconsistent Swift mapping ({len(rows)} rows, {declared} tests)")
    counts = Counter(r[2] for r in rows)
    if [int(n) for n in re.findall(r"\d+", read(doc).splitlines()[4].split("**")[1])] != [counts[i] for i in range(3)]:
        raise ValueError("Summary count does not match rows")
    return rows


def main():
    en = mapping(DOCS / "test-parity.md", ["Equivalent", "Intent covered", "Gap"])
    zh = mapping(DOCS / "test-parity.zh-CN.md", ["等价", "意图覆盖", "缺口"])
    if en != zh:
        raise ValueError("Different tests or labels across languages")
    print(f"{len(en)} Swift cases, {sum(len(r[1]) for r in en)} matching test references per language")
    print(dict(Counter(["equivalent", "intent", "gap"][r[2]] for r in en)))


if __name__ == "__main__":
    main()
