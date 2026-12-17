"""Summarize finished Red benchmark batches offline, without prompts or image content."""
import json
from pathlib import Path
from statistics import mean, median
import sys


def summarize(folder):
    if not (folder / ".complete").is_file():
        raise ValueError("Incomplete batch")
    load = json.loads((folder / "load.json").read_bytes())
    rows = [json.loads(p.read_bytes()) for p in sorted(folder.glob("timing-*.json"), key=lambda p: int(p.stem.split("-")[-1]))]
    if not 1 <= len(rows) <= 12 or any(
        (r["profile"], r["width"], r["height"]) != (load["profile"], 1280, 720)
        for r in rows
    ):
        raise ValueError("Expected one model and 1280x720 images")
    times = [r["seconds"] for r in rows]
    encoding = [r["validate_avif_ms"]/1000 for r in rows]
    total = sum(times) + sum(encoding) + load["seconds"] + load["stages_s"]["imports_and_cuda"]
    return dict(
        profile=load["profile"], count=len(rows), preparation_s=load["stages_s"],
        first_s=times[0], mean_s=round(mean(times), 3), median_s=median(times),
        warm_mean_s=round(mean(times[1:]), 3) if len(times)>1 else None,
        range_s=[min(times), max(times)],
        stream_mean_ms={k:round(mean(sum(r["stream_ms"][k]) for r in rows), 2)
                        for k in rows[0]["stream_ms"]},
        avif_mean_ms=round(mean(encoding)*1000, 2),
        measured_stages_s=round(total, 2),
        peak_allocated_mib=max(load["peak_allocated_mib"], max(r["allocated_mib"] for r in rows)),
        peak_reserved_render_mib=max(r["reserved_mib"] for r in rows),
        total_bytes=sum(r["bytes"] for r in rows),
    )


if __name__ == "__main__":
    print(json.dumps([summarize(Path(p)) for p in sys.argv[1:]], indent=2))
