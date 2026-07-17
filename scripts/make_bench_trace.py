"""Realistic large Kineto trace generator.

Tiles sdpa_eager.json with per-copy transforms that mimic real workloads:
  * 4 CPU threads x 4 GPU streams, overlapping in time (copies round-robin
    across threads; nesting stays valid because it is per-thread)
  * kernel-name variety: tile sizes / stage counts substituted (~dozens of
    unique kernel templates, like a real model with many layer shapes)
  * Input Dims batch/seq variation
  * globally increasing ProfilerStep#N, jittered inter-step gaps
  * correlation / External id / flow ids remapped per copy
Streams JSON to disk to keep generator memory flat.
"""
import json
import random
import re
import sys

import pathlib
SRC = str(pathlib.Path(__file__).resolve().parent.parent / "examples" / "sdpa_eager.json")
DST = sys.argv[1]
TARGET_MB = float(sys.argv[2]) if len(sys.argv) > 2 else 150.0
NT = 4  # concurrent CPU threads / GPU streams

random.seed(42)
root = json.load(open(SRC))
events = root["traceEvents"]
one_copy = len(json.dumps(events))
copies = max(1, int(TARGET_MB * 1024 * 1024 / one_copy))

ts_vals = [e["ts"] for e in events if isinstance(e.get("ts"), (int, float))]
t_min, span = min(ts_vals), (max(ts_vals) - min(ts_vals))

TILES = ["64x64", "128x64", "128x128", "256x64", "256x128"]
STAGES = ["16x3", "32x3", "32x5", "64x3", "64x5"]
BATCH = [1, 2, 4, 8, 16]
SEQ = [128, 256, 512, 1024, 2048]

def kernel_variant(name: str, rng: random.Random) -> str:
    name = re.sub(r"\d+x\d+_ldg", f"{rng.choice(TILES)}_ldg", name)
    name = re.sub(r"stages_\d+x\d+", f"stages_{rng.choice(STAGES)}", name)
    name = re.sub(r"traits<64, \d+, \d+,", f"traits<64, {rng.choice([64,128,256])}, {rng.choice([64,128])},", name)
    return name

step_re = re.compile(r"ProfilerStep#(\d+)")

meta_written = False
out = open(DST, "w")
head = {k: v for k, v in root.items() if k != "traceEvents"}
out.write(json.dumps(head)[:-1])  # strip closing brace
out.write(', "traceEvents": [')
first = True

for c in range(copies):
    rng = random.Random(c)
    thread = c % NT
    seq_idx = c // NT
    # Each thread runs its own sequence of steps with jittered gaps.
    off = seq_idx * span * (1.05 + 0.1 * rng.random()) + thread * span * 0.25
    idoff = (c + 1) * 1_000_000
    batch, seqlen = rng.choice(BATCH), rng.choice(SEQ)

    for e in events:
        ph = e.get("ph")
        if ph == "M":
            if meta_written:
                continue
        e2 = dict(e)
        if isinstance(e2.get("ts"), (int, float)):
            e2["ts"] = e2["ts"] + off
        if "id" in e2 and isinstance(e2["id"], int):
            e2["id"] = e2["id"] + idoff
        name = e2.get("name", "")
        cat = e2.get("cat", "")

        # Thread / stream remapping for concurrency.
        if e2.get("pid") == 0:  # GPU side: tid is the stream
            e2["tid"] = 7 + thread
        elif isinstance(e2.get("tid"), int):
            e2["tid"] = e2["tid"] + thread

        if cat in ("kernel",):
            e2["name"] = kernel_variant(name, rng)
        m = step_re.search(name)
        if m:
            e2["name"] = f"ProfilerStep#{seq_idx * 3 + int(m.group(1))}"

        if "args" in e2 and isinstance(e2["args"], dict):
            a = dict(e2["args"])
            for k in ("correlation", "External id", "Record function id", "Ev Idx"):
                if isinstance(a.get(k), int):
                    a[k] = a[k] + idoff
            if isinstance(a.get("stream"), int):
                a["stream"] = 7 + thread
            dims = a.get("Input Dims")
            if isinstance(dims, list):
                dims = json.loads(json.dumps(dims))  # deep copy
                for d in dims:
                    if isinstance(d, list) and len(d) >= 3:
                        d[0], d[1] = batch, seqlen
                a["Input Dims"] = dims
            e2["args"] = a
        if not first:
            out.write(",")
        out.write(json.dumps(e2))
        first = False
    meta_written = True

out.write("]}")
out.close()
import os
print(f"copies={copies} threads={NT} size={os.path.getsize(DST)/1e6:.1f} MB")
