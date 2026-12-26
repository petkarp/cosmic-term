"""Read paired v39 workload times and WAYLAND_DEBUG logs from nested v42."""
from collections import Counter
from pathlib import Path
import re
import sys


def rectangles(path, start, end):
    selected = True
    with path.open(errors="replace") as stream:
        for line in stream:
            if "cosmic_redraw" in line:
                selected = bool(re.search(r"clients=[0-9].*damaged=true", line))
                continue
            match = re.search(
                r"\[([\d:.]+)\].*wl_surface#\d+\.damage(_buffer)?\(([^)]*)\)", line
            )
            if match and selected and start <= match[1] < end:
                yield tuple(map(int, match[3].split(",")))


def report(times):
    a, b, c = times.read_text().splitlines()
    for name, start, end in (("repeat", a, b), ("change", b, c)):
        for suffix in (".log", ".host"):
            path = times.with_suffix(suffix)
            if path.exists():
                counts = Counter(rectangles(path, start, end))
                print(path.name, name, sum(counts.values()), dict(counts))


if __name__ == "__main__":
    for arg in sys.argv[1:]:
        report(Path(arg))
