"""Attribution (PRD section 6): NOTICE.md's table of adapted files and the files' header lines agree, and the
AlphaDefect sources the table names are the ones kept in third_party/alphadefect/."""
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
HEADER = re.compile(r"^# Adapted from AlphaDefect \(https://github\.com/hmty-CHEN/AlphaDefect-Public, MIT, "
                    r"\(c\) 2026 Qiyue Chen\), (\S+) at 51b6ccb\.$")


def _adapted_table() -> set[tuple[str, str]]:
    """(AlphaDefect file, AlphaArena file) pairs from the "Adapted into AlphaArena" table."""
    text = (ROOT / "NOTICE.md").read_text()
    section = text.split("### Adapted into AlphaArena", 1)[1].split("###", 1)[0]
    pairs = set()
    for m in re.finditer(r"^\| `([^`]+)` \| `([^`]+)` \|", section, re.M):
        pairs.add((m.group(1), m.group(2)))
    return pairs


def test_notice_lists_exactly_the_files_with_the_header():
    with_header = set()
    for p in sorted((ROOT / "src" / "alphaarena").rglob("*.py")):
        first = p.read_text().splitlines()[0] if p.read_text() else ""
        m = HEADER.match(first)
        if m:
            with_header.add((m.group(1), p.relative_to(ROOT / "src" / "alphaarena").as_posix()))
        else:
            assert "AlphaDefect-Public" not in first, f"{p}: malformed attribution header"
    assert with_header and with_header == _adapted_table()
    for src, _ in with_header:
        assert (ROOT / "third_party" / "alphadefect" / src).is_file(), src
