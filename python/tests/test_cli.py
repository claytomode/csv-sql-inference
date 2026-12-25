"""The command-line tool shipped in the wheel: ``csv-sql-inference`` and ``python -m``."""

from __future__ import annotations

import shutil
import subprocess
import sys
from pathlib import Path

import pytest
from csv_sql_inference import __version__

CSV = "id,price,when\n1,9.99,2024-01-15\n2,19.50,2024-02-01\n"


def run(*args: str, stdin: str = "") -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-m", "csv_sql_inference", *args],
        input=stdin,
        capture_output=True,
        text=True,
        check=False,
    )


def test_version() -> None:
    result = run("--version")
    assert result.returncode == 0
    assert result.stdout.strip() == f"csv-sql-inference {__version__}"


def test_reads_stdin() -> None:
    result = run("-", "--table-name", "orders", stdin=CSV)
    assert result.returncode == 0, result.stderr
    assert 'CREATE TABLE "orders"' in result.stdout
    assert "DATE" in result.stdout


def test_reads_a_file(tmp_path: Path) -> None:
    path = tmp_path / "orders.csv"
    path.write_text(CSV)
    result = run(str(path), "--format", "python")
    assert result.returncode == 0, result.stderr
    assert "class Orders(SQLModel, table=True):" in result.stdout


def test_notes_go_to_stderr_and_quiet_hides_them() -> None:
    csv = "when\n2024-01-15\n2024-02-01\nnot-a-date\n"
    loud = run("-", stdin=csv)
    assert loud.returncode == 0
    assert '"not-a-date" (row 3) is not a date' in loud.stderr
    assert "note" not in loud.stdout
    assert run("-", "--quiet", stdin=csv).stderr == ""


def test_exit_statuses(tmp_path: Path) -> None:
    missing = run(str(tmp_path / "missing.csv"))
    assert missing.returncode == 1
    assert missing.stderr.startswith("error:")
    assert run("--no-such-flag").returncode == 2


def test_console_script() -> None:
    script = shutil.which("csv-sql-inference", path=str(Path(sys.executable).parent))
    if script is None:
        pytest.skip("csv-sql-inference script is not installed next to this Python")
    result = subprocess.run([script, "--version"], capture_output=True, text=True, check=False)
    assert result.returncode == 0
    assert result.stdout.strip() == f"csv-sql-inference {__version__}"
