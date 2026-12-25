"""Time schema inference with csv-sql-inference and other tools; append each run to a CSV.

    python benchmarks/run.py orders.csv --runs 10 --out benchmarks/results.csv

Run it with a Python that has duckdb, polars, pandas, sqlite-utils and csvkit installed, and
with qsv on PATH; build csv-sql-inference first (cargo build --release). Each run is one
process: wall-clock time from a monotonic clock, and the peak resident memory of that process
from the operating system. --tools runs a subset, and --slow-runs sets the run count for
sqlite-utils and csvkit, which take seconds to minutes per run and are not warmed up.
"""

from __future__ import annotations

import argparse
import csv
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SLOW = {"sqlite-utils", "csvkit"}


def commands(path: str, binary: str, scratch: str) -> dict[str, list[str]]:
    """The command for each tool: every row first, then the ones that sample."""
    py = sys.executable
    bindir = Path(py).parent
    database = os.path.join(scratch, "bench.db")
    return {
        # Every row
        "csv-sql-inference": [binary, "--quiet", "--dialect", "postgres", path],
        "qsv": ["qsv", "stats", "--typesonly", "--infer-dates", "--dates-whitelist", "all", path],
        "polars-all-rows": [
            py, "-c",
            f"import polars as pl; print(pl.scan_csv({path!r}, infer_schema_length=None).collect_schema())",  # noqa: E501
        ],
        "pandas": [
            py, "-c",
            f"import pandas as pd; print(pd.io.sql.get_schema(pd.read_csv({path!r}), 't'))",
        ],
        "duckdb-all-rows": [
            py, "-c",
            f"import duckdb; print(duckdb.sql(\"DESCRIBE SELECT * FROM read_csv({path!r}, sample_size=-1)\").fetchall())",  # noqa: E501
        ],
        "sqlite-utils": [str(bindir / "sqlite-utils"), "insert", database, "t", path, "--csv"],
        "csvkit": [str(bindir / "csvsql"), "-i", "postgresql", path],
        # Sampled
        "csv-sql-inference-20480-rows": [
            binary, "--quiet", "--dialect", "postgres", "--max-rows", "20480", path,
        ],
        "polars": [py, "-c", f"import polars as pl; print(pl.scan_csv({path!r}).collect_schema())"],
        "duckdb": [
            py, "-c",
            f"import duckdb; print(duckdb.sql(\"DESCRIBE SELECT * FROM read_csv({path!r})\").fetchall())",  # noqa: E501
        ],
        "pandas-20480-rows": [
            py, "-c",
            f"import pandas as pd; print(pd.io.sql.get_schema(pd.read_csv({path!r}, nrows=20480), 't'))",  # noqa: E501
        ],
        "qsv-sniff": ["qsv", "sniff", "--json", path],
    }  # fmt: skip


def measure(command: list[str]) -> tuple[float, float]:
    """Run one command; return (seconds, peak resident MiB) for that process alone."""
    with tempfile.TemporaryFile() as stderr:
        start = time.perf_counter()
        process = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=stderr)
        _, status, usage = os.wait4(process.pid, 0)
        seconds = time.perf_counter() - start
        process.returncode = os.waitstatus_to_exitcode(status)
        if process.returncode != 0:
            stderr.seek(0)
            message = stderr.read().decode(errors="replace")
            sys.exit(f"{command[0]} failed ({process.returncode}):\n{message}")
    # ru_maxrss is in bytes on macOS and in KiB on Linux.
    rss = usage.ru_maxrss if sys.platform == "darwin" else usage.ru_maxrss * 1024
    return seconds, rss / 2**20


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("csv", type=Path)
    parser.add_argument("--runs", type=int, default=10)
    parser.add_argument(
        "--slow-runs", type=int, default=None, help="runs for sqlite-utils and csvkit"
    )
    parser.add_argument("--warmup", type=int, default=1, help="untimed runs per tool first")
    parser.add_argument("--tools", nargs="*", help="only these tools (default: all)")
    parser.add_argument("--binary", default=str(ROOT / "target/release/csv-sql-inference"))
    parser.add_argument("--out", type=Path, default=ROOT / "benchmarks/results.csv")
    args = parser.parse_args()

    if shutil.which("qsv") is None:
        sys.exit("qsv is not on PATH")
    path = str(args.csv.resolve())
    new_file = not args.out.exists()
    with tempfile.TemporaryDirectory() as scratch, open(args.out, "a", newline="") as f:
        writer = csv.writer(f)
        if new_file:
            writer.writerow(["tool", "run", "seconds", "mib"])
        for tool, command in commands(path, args.binary, scratch).items():
            if args.tools and tool not in args.tools:
                continue
            runs = args.slow_runs if tool in SLOW and args.slow_runs is not None else args.runs
            # Warm-up runs load the file and the tool into the OS cache, so the first timed
            # run is not penalized for being first.
            for _ in range(args.warmup if tool not in SLOW else 0):
                Path(scratch, "bench.db").unlink(missing_ok=True)
                measure(command)
            for run in range(1, runs + 1):
                Path(scratch, "bench.db").unlink(missing_ok=True)
                seconds, mib = measure(command)
                writer.writerow([tool, run, f"{seconds:.4f}", f"{mib:.1f}"])
                f.flush()
                print(f"{tool:<30} run {run:>2}: {seconds:8.3f} s {mib:8.1f} MiB", flush=True)


if __name__ == "__main__":
    main()
