"""Write the benchmark CSV: synthetic orders, one row per order.

    python benchmarks/generate.py 2000000 orders.csv

The output is the same for the same row count (the random seed is fixed). Columns:
id (integer), customer (short text), qty (integer, about half blank), amount (2 decimal
places), rate (4 decimal places), active (true/false), order_date (date), shipped_at
(timestamp, 10% blank), zip (5 digits with leading zeros), ref (UUID, half without dashes),
comment (free text, some blank, some with quoted commas).
"""

import csv
import datetime as dt
import random
import sys
import uuid


def main() -> None:
    rows, path = int(sys.argv[1]), sys.argv[2]
    random.seed(1)
    start = dt.datetime(2020, 1, 1)
    with open(path, "w", newline="") as f:
        writer = csv.writer(f)
        writer.writerow(
            ["id", "customer", "qty", "amount", "rate", "active", "order_date", "shipped_at", "zip",
             "ref", "comment"]
        )  # fmt: skip
        for i in range(1, rows + 1):
            t = start + dt.timedelta(seconds=random.randrange(150_000_000))
            writer.writerow(
                [
                    i,
                    f"cust_{random.randrange(100000)}",
                    random.choice(["", random.randrange(1000)]),
                    f"{random.randrange(10**7) / 100:.2f}",
                    f"{random.random():.4f}",
                    random.choice(["true", "false"]),
                    t.date().isoformat(),
                    "" if random.random() < 0.1 else t.isoformat(sep=" "),
                    f"{random.randrange(100000):05d}",
                    uuid.UUID(int=random.getrandbits(128)).hex
                    if random.random() < 0.5
                    else str(uuid.UUID(int=random.getrandbits(128))),
                    random.choice(
                        ["", "ok", "late delivery", "gift, wrapped", "x" * random.randrange(60)]
                    ),
                ]
            )


if __name__ == "__main__":
    main()
