"""The ``csv-sql-inference`` command, also run as ``python -m csv_sql_inference``.

It runs the same Rust code as the standalone binary; see ``csv-sql-inference --help``.
"""

from __future__ import annotations

import signal
import sys

from ._core import _cli


def main() -> None:
    """Runs the command-line tool with this process's arguments and exits with its status."""
    # The work happens in Rust without returning to Python, so Python's own Ctrl-C handling
    # would only notice once it is done; restore the default so Ctrl-C stops it at once.
    signal.signal(signal.SIGINT, signal.SIG_DFL)
    sys.stdout.flush()
    sys.exit(_cli(["csv-sql-inference", *sys.argv[1:]]))


if __name__ == "__main__":
    main()
