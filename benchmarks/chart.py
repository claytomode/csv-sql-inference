"""Draw benchmarks/benchmark.svg from benchmarks/results.csv (see run.py).

    python benchmarks/chart.py

Inference time and peak memory, linear scale.
Vertical bars in two groups (every row, sampled). Bars past the axis maximum are cut with a
break mark and labeled with their real value. Bars are the mean of 10 runs (csvkit: 1 run);
time whiskers are +-1 standard error of the mean.
"""

# ruff: noqa: E501 -- long lines here are SVG markup, clearer unwrapped.

import csv
import math
import statistics
from pathlib import Path

HERE = Path(__file__).parent
with open(HERE / "results.csv", newline="") as f:
    runs = list(csv.DictReader(f))


def stats(tool: str, field: str) -> tuple[float, float]:
    """Mean and standard error (0 for a single run)."""
    values = [float(r[field]) for r in runs if r["tool"] == tool]
    se = statistics.stdev(values) / math.sqrt(len(values)) if len(values) > 1 else 0.0
    return statistics.mean(values), se


OURS = "csv-sql-inference"
# (group, name lines, note, key in runs.csv)
LAYOUT = [
    ("Every row", ["csv-sql-", "inference"], None, "csv-sql-inference"),
    ("Every row", ["qsv"], None, "qsv"),
    ("Every row", ["Polars"], None, "polars-all-rows"),
    ("Every row", ["pandas"], None, "pandas"),
    ("Every row", ["DuckDB"], None, "duckdb-all-rows"),
    ("Every row", ["sqlite-", "utils"], None, "sqlite-utils"),
    ("Every row", ["csvkit"], "1 run", "csvkit"),
    ("Sampled", ["csv-sql-", "inference"], "20K rows", "csv-sql-inference-20480-rows"),
    ("Sampled", ["Polars"], "100 rows", "polars"),
    ("Sampled", ["DuckDB"], "20K rows", "duckdb"),
    ("Sampled", ["pandas"], "20K rows", "pandas-20480-rows"),
    ("Sampled", ["qsv", "sniff"], "1K rows", "qsv-sniff"),
]
COLS = []
for group, lines, note, key in LAYOUT:
    seconds = stats(key, "seconds")
    COLS.append(
        {
            "group": group,
            "lines": lines,
            "note": note,
            "ours": key.startswith(OURS),
            "time": seconds,
            "mem": stats(key, "mib"),
        }
    )

W = 760
PAD = 32
AXIS_W = 52  # y tick labels
PLOT_X = PAD + AXIS_W
PLOT_W = W - PLOT_X - PAD
GROUP_GAP = 34
PLOT_H = 168
BAR_W = 28
NAMES_H = 54


def fmt_time(s: float) -> str:
    return f"{s:.2f} s" if s < 10 else f"{s:.0f} s"


def fmt_mem(m: float) -> str:
    return f"{m:,.0f} MiB" if m < 1000 else f"{m / 1024:.1f} GiB"


def column_centers() -> list[float]:
    """Evenly spaced columns, with an extra gap between the two groups."""
    slot = (PLOT_W - GROUP_GAP) / len(COLS)
    xs, x = [], PLOT_X
    for i, c in enumerate(COLS):
        if i and c["group"] != COLS[i - 1]["group"]:
            x += GROUP_GAP
        xs.append(x + slot / 2)
        x += slot
    return xs


XS = column_centers()


def panel(top: float, title: str, field: str, ymax: float, ticks, fmt, whiskers: bool) -> list[str]:
    base = top + PLOT_H

    def sy(v: float) -> float:
        return base - min(v, ymax) / ymax * PLOT_H

    out = [f'<text class="t1 h" x="{PAD}" y="{top - 16}">{title}</text>']
    for t, label in ticks:
        y = sy(t)
        cls = "axis" if t == 0 else "grid"
        out.append(
            f'<line class="{cls}" x1="{PLOT_X}" y1="{y:.1f}" x2="{PLOT_X + PLOT_W}" y2="{y:.1f}"/>'
        )
        out.append(
            f'<text class="t2 tick" x="{PLOT_X - 8}" y="{y + 4:.1f}" text-anchor="end">{label}</text>'
        )
    for c, x in zip(COLS, XS, strict=True):
        v, se = c[field]
        cls = "ours" if c["ours"] else "other"
        x0 = x - BAR_W / 2
        clipped = v > ymax
        h = max(base - sy(v), 1.5)
        y = base - h - (10 if clipped else 0)  # clipped bars poke 10px above the axis maximum
        h += 10 if clipped else 0
        r = min(4, h / 2, BAR_W / 2)
        out.append(
            f'<path class="{cls}" d="M{x0},{base} V{y + r:.1f} a{r},{r} 0 0 1 {r},-{r} H{x0 + BAR_W - r} '
            f'a{r},{r} 0 0 1 {r},{r} V{base} z"/>'
        )
        label_y = y - 8
        if clipped:
            # Break mark: two parallel diagonal cuts in the surface color.
            by = sy(ymax) + 14
            for dy in (0, 6):
                out.append(
                    f'<line class="cut" x1="{x0 - 3}" y1="{by + dy + 4}" x2="{x0 + BAR_W + 3}" y2="{by + dy - 4}"/>'
                )
        elif whiskers and se > 0:
            a, b = sy(v - se), sy(v + se)
            out.append(
                f'<path class="err" d="M{x:.1f},{a:.1f} V{b:.1f} M{x - 5:.1f},{a:.1f} H{x + 5:.1f} '
                f'M{x - 5:.1f},{b:.1f} H{x + 5:.1f}"/>'
            )
            label_y = min(label_y, b - 8)
        weight = ' font-weight="650"' if c["ours"] else ""
        out.append(
            f'<text class="t1 val" x="{x:.1f}" y="{label_y:.1f}" text-anchor="middle"{weight}>{fmt(v)}</text>'
        )
    return out


def names(top: float) -> list[str]:
    out = []
    for c, x in zip(COLS, XS, strict=True):
        weight = ' font-weight="650"' if c["ours"] else ""
        y = top + 16
        for line in c["lines"]:
            out.append(
                f'<text class="t1 name" x="{x:.1f}" y="{y}" text-anchor="middle"{weight}>{line}</text>'
            )
            y += 14
        if c["note"]:
            out.append(
                f'<text class="t2 note" x="{x:.1f}" y="{y}" text-anchor="middle">{c["note"]}</text>'
            )
    # Group labels and the divider between the groups.
    first = {g: i for i, g in reversed(list(enumerate(c["group"] for c in COLS)))}
    last = {c["group"]: i for i, c in enumerate(COLS)}
    for g in first:
        mid = (XS[first[g]] + XS[last[g]]) / 2
        out.append(
            f'<text class="t2 group" x="{mid:.1f}" y="{top + NAMES_H + 10}" text-anchor="middle">{g.upper()}</text>'
        )
    return out


TIME_TOP = 168
MEM_TOP = TIME_TOP + PLOT_H + NAMES_H + 74
H = MEM_TOP + PLOT_H + NAMES_H + 112
split = (XS[6] + XS[7]) / 2

svg = [
    f'<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{H}" viewBox="0 0 {W} {H}" '
    'role="img" aria-labelledby="title desc">',
    '<title id="title">Schema inference on a 2-million-row, 241 MB CSV</title>',
    '<desc id="desc">'
    + "; ".join(
        f"{' '.join(c['lines']).replace('- ', '-')}{' (' + c['note'] + ')' if c['note'] else ''}, {c['group'].lower()}: "
        f"{fmt_time(c['time'][0])}, {fmt_mem(c['mem'][0])}"
        for c in COLS
    )
    + "</desc>",
    """<style>
  svg { font-family: system-ui, -apple-system, "Segoe UI", Helvetica, Arial, sans-serif; }
  .bg { fill: #ffffff; stroke: #d0d7de; stroke-width: 1; }
  .t1 { fill: #1f2328; } .t2 { fill: #59636e; }
  .grid { stroke: #eaeef2; stroke-width: 1; } .axis { stroke: #afb8c1; stroke-width: 1; }
  .split { stroke: #d0d7de; stroke-width: 1; stroke-dasharray: 3 3; }
  .ours { fill: #257de0; } .other { fill: #b4b4b4; }
  .cut { stroke: #ffffff; stroke-width: 2.5; }
  .err { stroke: #1f2328; stroke-width: 1.25; fill: none; }
  .title { font-size: 19px; font-weight: 700; } .sub { font-size: 13px; }
  .h { font-size: 14px; font-weight: 650; } .unit { font-size: 12px; font-weight: 400; }
  .tick { font-size: 11px; font-variant-numeric: tabular-nums; }
  .group { font-size: 10.5px; font-weight: 700; letter-spacing: 0.08em; }
  .name { font-size: 12px; } .note { font-size: 10.5px; } .val { font-size: 12px; }
  .foot { font-size: 11px; }
  @media (prefers-color-scheme: dark) {
    .bg { fill: #0d1117; stroke: #30363d; }
    .t1 { fill: #f0f6fc; } .t2 { fill: #9198a1; }
    .grid { stroke: #21262d; } .axis { stroke: #3d444d; } .split { stroke: #3d444d; }
    .ours { fill: #338ced; } .other { fill: #5c5c5c; }
    .cut { stroke: #0d1117; }
    .err { stroke: #f0f6fc; }
  }
</style>""",
    f'<rect class="bg" x="0.5" y="0.5" width="{W - 1}" height="{H - 1}" rx="12"/>',
    f'<text class="t1 title" x="{PAD}" y="{PAD + 16}">Inferring a schema from a 2-million-row, 241 MB CSV</text>',
    f'<text class="t2 sub" x="{PAD}" y="{PAD + 40}">Reading every row, csv-sql-inference is the fastest and uses the '
    "least memory. Lower is better.</text>",
    f'<text class="t2 sub" x="{PAD}" y="{PAD + 58}">The file: synthetic orders with 11 columns: integers, decimals, '
    "true/false, dates, timestamps, ZIP codes, UUIDs and</text>",
    f'<text class="t2 sub" x="{PAD}" y="{PAD + 76}">free text, with blanks in 3 columns. Generated by generate.py '
    "(fixed seed).</text>",
    f'<line class="split" x1="{split:.1f}" y1="{TIME_TOP - 6}" x2="{split:.1f}" y2="{TIME_TOP + PLOT_H + NAMES_H + 14}"/>',
    f'<line class="split" x1="{split:.1f}" y1="{MEM_TOP - 6}" x2="{split:.1f}" y2="{MEM_TOP + PLOT_H + NAMES_H + 14}"/>',
]
svg += panel(
    TIME_TOP,
    "Time",
    "time",
    2.5,
    [(0, "0 s"), (0.5, "0.5 s"), (1, "1 s"), (1.5, "1.5 s"), (2, "2 s"), (2.5, "2.5 s")],
    fmt_time,
    whiskers=True,
)
svg += names(TIME_TOP + PLOT_H)
svg += panel(
    MEM_TOP,
    "Peak memory",
    "mem",
    1000,
    [(0, "0"), (250, "250 MiB"), (500, "500 MiB"), (750, "750 MiB"), (1000, "1000 MiB")],
    fmt_mem,
    whiskers=False,
)
svg += names(MEM_TOP + PLOT_H)
foot_y = MEM_TOP + PLOT_H + NAMES_H + 42
FOOT = [
    "Mean of 10 runs (csvkit: 1 run); whiskers show ±1 standard error. Cut bars run past the axis. Sampling",
    "tools infer types from the first rows only (20K = 20,480, DuckDB's default; 1K = 1,000, qsv sniff's default).",
    "Apple M5 MacBook Air; csv-sql-inference 0.3.0, qsv 30.0, Polars 2.2, pandas 3.1, DuckDB 2.0, sqlite-utils 4.4,",
    "csvkit 2.2; default options except the sample sizes shown.",
]
svg += [
    f'<text class="t2 foot" x="{PAD}" y="{foot_y + 15 * i}">{line}</text>'
    for i, line in enumerate(FOOT)
]
svg.append("</svg>")

out = HERE / "benchmark.svg"
out.write_text("\n".join(svg) + "\n")
print(out)
