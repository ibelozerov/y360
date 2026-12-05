"""Compare CLI exit statuses and measure warm --help subprocess startup."""

import argparse
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import time

CASES = (
    (("--help",), 0),
    ((), 2),
    (("--configure",), 2),
    (("--estimate",), 2),
    (("--email", "not-an-email"), 2),
    (("--vdhash", "shared"), 2),
    (("--email", "user@example.org", "--vdhash", "bad/hash"), 2),
    (("--email", "user@example.org", "--status-interval", "0"), 2),
    (("--email", "user@example.org", "--status-interval", "NaN"), 2),
    (("--csv", "missing.csv"), 2),
    (("--csv", "broken.csv"), 2),
    (("--csv", "users.csv", "--estimate"), 1),
    (("--email", "reader@example.org", "--vdhash-csv", "shared.csv"), 1),
    (("--email", "reader@example.org", "--vdhash", "shared_A"), 1),
)


def environment():
    keys = {"CLIENT_ID", "CLIENT_SECRET", "MAX_RETRIES", "DOWNLOAD_DIR", "MODIFIED_SINCE", "VERIFY_TLS"}
    return {key: value for key, value in os.environ.items() if key not in keys}


def sample(command, directory, env):
    start = time.perf_counter_ns()
    with subprocess.Popen(command, cwd=directory, env=env, stdin=subprocess.DEVNULL,
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as process:
        _, status, usage = os.wait4(process.pid, 0)
        process.returncode = os.waitstatus_to_exitcode(status)
        if process.returncode != 0:
            raise RuntimeError(f"Help returned {process.returncode}")
    return (time.perf_counter_ns() - start) / 1e6, usage.ru_maxrss / (1024**2 if sys.platform == "darwin" else 1024)


def check(command, directory, env):
    for arguments, expected in CASES:
        result = subprocess.run([*command, *arguments], cwd=directory, env=env,
                                stdin=subprocess.DEVNULL, capture_output=True, timeout=10)
        if result.returncode != expected:
            raise RuntimeError(f"{arguments}: expected {expected}, got {result.returncode}\n"
                               f"{result.stderr.decode(errors='replace')}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--rust", type=Path, required=True)
    parser.add_argument("--python", type=Path)
    parser.add_argument("--legacy-script", type=Path, default=Path(__file__).resolve().parents[1] / "downloader.py")
    parser.add_argument("--samples", type=int, default=12)
    args = parser.parse_args()
    commands = {"rust": [args.rust.absolute()]}
    if args.python:
        commands["python"] = [args.python.absolute(), args.legacy_script.absolute()]
    env = environment()
    with tempfile.TemporaryDirectory() as work:
        directory = Path(work).resolve()
        (directory / "broken.csv").write_text("email,email\na@example.org,b@example.org\n")
        (directory / "users.csv").write_text("email\na@example.org\n")
        (directory / "shared.csv").write_text("VDHASH\nshared_A\n")
        for command in commands.values():
            check(command, directory, env)
        samples = {name: [] for name in commands}
        for _ in range(args.samples):
            for name, command in commands.items():
                samples[name].append(sample([*command, "--help"], directory, env))
        result = {
            name: {"median_ms": round(statistics.median(t for t, _ in runs), 3),
                   "peak_rss_mib": round(max(rss for _, rss in runs), 3)}
            for name, runs in samples.items() if runs
        }
        print(json.dumps({"cases": len(CASES), "samples": args.samples, "result": result}))


if __name__ == "__main__":
    main()
