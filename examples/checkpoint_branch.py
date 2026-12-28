"""Measure a real 900 + 100 continuation. Run with the installed Heyit wheel."""

import json
from time import perf_counter_ns
from heyit import Circuit


def build(angle):
    c = Circuit(10)
    for i in range(1000):
        c = (
            c.ry(i % 10, angle if i == 949 else 0.013 * (i % 7 + 1))
            if i % 3
            else c.cx(i % 10, (i + 1) % 10)
        )
    return c


def main():
    base = build(0.22)
    branch = build(0.31)
    rows = []
    for _ in range(20):
        t = perf_counter_ns()
        saved = base.checkpoint(900)
        a = perf_counter_ns()
        output = branch.checkpoint(metadata=saved["metadata"], state=saved["state"])
        b = perf_counter_ns()
        full = branch.checkpoint()
        end = perf_counter_ns()
        assert (
            output["state"] == full["state"]
            and output["executed"] == 100
            and output["restored"] == 900
        )
        rows.append(
            {
                "prefix_ns": a - t,
                "resume_ns": b - a,
                "full_ns": end - b,
                "executed": output["executed"],
            }
        )
    print(json.dumps(rows))


if __name__ == "__main__":
    main()
