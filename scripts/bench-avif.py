#!/usr/bin/env python3
"""Compare AVIF bytes and SSIMULACRA2 against decoded original pixels."""
import argparse
import concurrent.futures
import csv
import shutil
import subprocess
import tempfile
from pathlib import Path


def run(*args):
    return subprocess.check_output([str(arg) for arg in args], text=True, stderr=subprocess.STDOUT)


def measure(app, work, source, frames, delays, loop, quality, yuv):
    target = work / f"{source.stem}-{yuv}-{quality}.avif"
    args = ["avifenc", "--jobs", "2", "--codec", "aom", "--speed", "2",
            "--cicp", "1/13/0" if quality == 100 else "1/13/6", "--qalpha", "100"]
    args += ["--lossless"] if quality == 100 else ["--qcolor", str(quality), "--yuv", yuv]
    if len(frames) > 1:
        args += ["--timescale", "100", "--repetition-count", str(loop)]
    for frame, delay in zip(frames, delays, strict=True):
        if len(frames) > 1:
            args += ["--duration", str(delay)]
        args.append(frame)
    run(*args, target)
    metadata = run("avifdec", "--jobs", "2", "--info", target)
    if len(frames) > 1:
        for index, delay in enumerate(delays):
            line = next(line for line in metadata.splitlines() if f"Decoded frame [{index}]" in line)
            if f"({delay} timescales)" not in line.split("[duration ")[1]:
                raise ValueError(f"{target}: frame timing changed")
        if f"Repeat Count   : {loop}" not in metadata and loop != "infinite":
            raise ValueError(f"{target}: loop count changed")
    scores = []
    matches = []
    for index, frame in enumerate(frames):
        decoded = work / f"{target.stem}-{index}.png"
        run("avifdec", "--jobs", "2", "--index", index, "--depth", 8, target, decoded)
        score, alpha = run(app, "media-score", frame, decoded).split()
        scores.append(float(score))
        matches.append(alpha == "true")
        decoded.unlink()
    return source.name, yuv, quality, source.stat().st_size, target.stat().st_size, min(scores), all(matches), target


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app", type=Path, default=Path("target/release/miropencart-app"))
    parser.add_argument("--kind", choices=("photo", "graphics"), default="photo")
    parser.add_argument("--levels", nargs="+", type=int, default=[55, 65, 75, 85, 95, 100])
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("sources", type=Path, nargs="+")
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    minimum = 85 if args.kind == "photo" else 90
    with tempfile.TemporaryDirectory() as directory:
        work = Path(directory)
        with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
            jobs = []
            for source in args.sources:
                directory = work / source.stem
                directory.mkdir()
                metadata = run("magick", source.resolve(), "-coalesce", "-auto-orient", "-colorspace", "sRGB",
                               "-strip", "-format", "%T\n", "-write", "info:", directory / "frame-%03d.png")
                frames = sorted(directory.glob("frame-*.png"))
                delays = [max(1, int(value)) for value in metadata.splitlines()]
                loop = 0
                data = source.read_bytes()
                if (pos := data.find(b"NETSCAPE2.0\x03\x01")) != -1:
                    loops = int.from_bytes(data[pos + 13:pos + 15], "little")
                    loop = loops if loops else "infinite"
                for yuv in (("420", "444") if args.kind == "photo" else ("444",)):
                    for quality in (q for q in args.levels if q < 100 or yuv == "444"):
                        jobs.append(pool.submit(measure, args.app.resolve(), directory, source, frames, delays, loop, quality, yuv))
            rows = [job.result() for job in jobs]
        with (args.output / "results.tsv").open("w") as file:
            table = csv.writer(file, delimiter="\t")
            table.writerow(["source", "yuv", "quality", "original_bytes", "avif_bytes", "min_ssimulacra2", "alpha_exact", "selected"])
            for source in args.sources:
                variants = [row for row in rows if row[0] == source.name]
                accepted = [row for row in variants if row[5] >= minimum and row[6]]
                if not accepted:
                    raise ValueError(f"No matching profile for {source}")
                best = min(accepted, key=lambda row: row[4])
                shutil.copyfile(best[-1], args.output / f"{source.stem}.avif")
                for row in variants:
                    table.writerow([*row[:-1], row == best])
                print(source.name, best[1:7])


if __name__ == "__main__":
    main()
