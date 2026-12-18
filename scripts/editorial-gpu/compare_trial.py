"""Find the first divergence in two offline edit runs without exporting tensors."""
import argparse
import hashlib
import json
import re
from pathlib import Path


def load(directory, steps):
    if not (directory / ".complete").is_file():
        raise ValueError(f"Incomplete run {directory.name}")
    stages = ["input", "initial", *(f"step_{i+1}" for i in range(steps)), "output"]
    expected = {key: {"latent"} for key in stages[2:-1]}
    expected.update(input={"seed", "rgb", "prompt_embeds", "prompt_embeds_mask"},
                    initial={"hidden"}, output={"pixels", "rgb"})
    if steps == 40:
        expected["input"].update({"negative_prompt_embeds", "negative_prompt_embeds_mask"})
    cases = {i: {} for i in range(1, 18)}
    with (directory / "trace.jsonl").open(encoding="ascii") as f:
        for line in f:
            log = json.loads(line)
            index = log.pop("case", None)
            if type(index) is not int or index not in cases:
                raise ValueError("Unexpected fixture number")
            case = cases[index]
            stage = log.pop("stage", None)
            if stage in case or expected.get(stage) != log.keys() or any(
                not isinstance(value, str) or not re.fullmatch(r"[a-f0-9]{64}", value)
                for key,value in log.items() if key != "seed"
            ):
                raise ValueError(f"Bad stage {stage}")
            case[stage] = log
    for i, case in cases.items():
        if list(case) != stages or case["input"]["seed"] != (422 if i == 17 else 415+i):
            raise ValueError(f"Bad trace for case {i}")
        file = directory / f"{i:02}.avif"
        case["avif"] = {"bytes": hashlib.sha256(file.read_bytes()).hexdigest()}
    return cases


def compare(left, right):
    if list(left) != list(right):
        raise ValueError("Incompatible traces")
    for stage, fields in left.items():
        changed = sorted(k for k in fields.keys() | right[stage].keys()
                         if fields.get(k) != right[stage].get(k))
        if changed:
            return dict(first=stage, fields=changed)
    return dict(first=None, fields=[])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--steps", type=int, required=True, choices=(4, 8, 40))
    parser.add_argument("--other", type=Path)
    args = parser.parse_args()
    base = load(args.directory, args.steps)
    checks = {"repeat": compare(base[7], base[17])}
    if args.other:
        other = load(args.other, args.steps)
        checks["other_repeat"] = compare(other[7], other[17])
        checks.update({str(i): compare(base[i], other[i]) for i in range(1,17)})
    print(json.dumps(checks, indent=2))
    if any(row["first"] for row in checks.values()):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
