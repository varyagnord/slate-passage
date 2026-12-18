"""Reproducibility checks for public fixtures only, never trace customer data."""
import hashlib
import json
import torch
from pathlib import Path


def digest(data):
    return hashlib.sha256(data).hexdigest()


class TrialTrace:
    def __init__(self, directory: Path):
        self.path = directory / "trace.jsonl"
        self.initial = False

    def begin(self, index, seed, img, args):
        self.index = index
        self.initial = True
        self.record("input", seed=seed, rgb=digest(img.tobytes()), **args)

    def inputs(self, module, args, kwargs):
        if self.initial:
            self.initial = False
            self.record("initial", hidden=kwargs["hidden_states"])

    def record(self, stage, **fields):
        row = dict(case=self.index, stage=stage)
        for key, value in fields.items():
            if isinstance(value, (str, int)):
                row[key] = value
            else:
                x = value.detach().contiguous().cpu()
                row[key] = digest(x.view(torch.uint8).numpy())
        with self.path.open("a", encoding="ascii") as f:
            print(json.dumps(row, sort_keys=True), file=f)
