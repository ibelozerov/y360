"""Generate deterministic path-map reference data from the original Python CLI."""

import json
import logging
import random
import sys
import tempfile
from pathlib import Path

PROJECT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(PROJECT))

from downloader import LocalPaths  # noqa: E402


def cases():
    names = [
        "CONIN$", "COM¹.txt", "LPT³.txt", "PRN", "a?", "a_", "ß.txt", "SS.txt",
        "é", "e\u0301", "архив", ".disk-downloader", ".", "..", "🙂",
        "报告", "z" * 250 + ".txt", "🙂" * 80 + ".mp4",
    ]
    for seed in range(64):
        rng = random.Random(seed)
        selected = rng.sample(names, 8)
        remotes = [f"/{parent}/{name}" for parent in ("Folder", "folder") for name in selected]
        remotes.extend(f"/{name}" for name in selected)
        rng.shuffle(remotes)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            with LocalPaths(root, persistent=True, state_dir=root / ".disk-downloader", read_only=True) as paths:
                paths.prepare(remotes)
                yield {
                    "seed": seed,
                    "paths": {path: paths.get(path).relative_to(root).as_posix() for path in remotes},
                }


if __name__ == "__main__":
    logging.disable(logging.CRITICAL)
    print(json.dumps(list(cases()), ensure_ascii=False, separators=(",", ":")))
