"""Join the linked call graph and allocation data with replay frequencies."""

import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import re


FUNCTION = re.compile(r"^func (.+?) 0x([0-9a-f]+)\.\.0x([0-9a-f]+) (.+) frame (\d+)$")
ALLOCATION = re.compile(r"^# frame (\d+) gpr-spill (\d+) fpu-spill (\d+)$")
INSTRUCTION = re.compile(r"^  ([0-9a-f]+): ((?:[0-9a-f]{4} )+)\s*(\S+)(?: (.*))?$")
CAPACITY_WORDS = 65536


def artifact_text(root, manifest, name):
    relative = Path(name)
    if relative.is_absolute() or ".." in relative.parts:
        raise ValueError(f"artifact file must stay under the artifact directory: {name}")
    data = (root / relative).read_bytes()
    expected = manifest["files"][name]
    if len(data) != expected["bytes"] or hashlib.sha256(data).hexdigest() != expected["sha256"]:
        raise ValueError(f"artifact file differs: {name}")
    return data.decode("utf-8")


def read_image(root, manifest):
    functions, instructions, owners, thunks, segments = {}, {}, {}, {}, []
    entries = manifest["code_segments"] + [{
        "cseg": manifest["target"]["code_segment"], "debug": manifest["debug"],
        "listing": manifest["listing"], "bytes": manifest["files"][manifest["code"]]["bytes"],
    }]
    for row in entries:
        segment = row["cseg"]
        entry = None
        for line in artifact_text(root, manifest, row["debug"]).splitlines():
            if not line:
                entry = None
            if entry is not None and re.match(r"^  r\d+ ", line):
                entry["register_parameters"] += 1
            match = FUNCTION.match(line)
            if match is None:
                continue
            name, first, end, file, frame = match.groups()
            first, end = int(first, 16), int(end, 16)
            address = segment, first
            entry = {
                "segment": segment, "pc": first, "name": name, "file": file.replace("\\", "/").split("/")[-1],
                "words": end - first, "frame_words": int(frame),
                "gpr_spill_words": None, "fpu_spill_area_words": None,
                "register_parameters": 0,
            }
            functions[address] = entry
            for pc in range(first, end):
                owners[segment, pc] = address
        destination = {}
        address = None
        for line in artifact_text(root, manifest, row["listing"]).splitlines():
            if " @ 0x" in line and not line.startswith(" "):
                _, _, first = line.rpartition(" @ 0x")
                address = segment, int(first, 16)
                destination = {}
                continue
            match = ALLOCATION.match(line)
            if match and address in functions:
                frame, gpr, fpu = map(int, match.groups())
                entry = functions[address]
                if frame != entry["frame_words"]:
                    raise ValueError(f"frame sizes differ at {address}")
                entry.update(gpr_spill_words=gpr, fpu_spill_area_words=fpu)
                continue
            match = INSTRUCTION.match(line)
            if match is None:
                continue
            pc, raw, mnemonic, operands = match.groups()
            start, width = int(pc, 16), len(raw.split())
            # The sim retires an immediate prefix before the operation.
            site = segment, (start + width - 1 if mnemonic in {"jrel", "jalrel"} else start)
            instructions[site] = (mnemonic, operands, start + width)
            if address in functions and functions[address]["name"].startswith(f"<cseg-{segment}-"):
                if mnemonic == "ldui":
                    register, _, value = operands.partition(", ")
                    destination[register] = int(value)
                    if "r12" in destination and "r15" in destination:
                        thunks[address] = destination["r12"], destination["r15"]
        words = row["bytes"] // 2
        segments.append({"segment": segment, "words": words, "free_words": CAPACITY_WORDS - words})
    return functions, instructions, owners, thunks, sorted(segments, key=lambda row: row["segment"])


def graph(root, captures):
    manifest = json.loads((root / "application.build.json").read_text(encoding="utf-8"))
    functions, instructions, owners, thunks, segments = read_image(root, manifest)
    edges, indirect = {}, set()

    def add(site, target, frame=None, count=0):
        source = owners.get(site)
        target = thunks.get(target, target)
        if source is None or target not in functions:
            return
        if functions[source]["name"].startswith("<") or functions[target]["name"].startswith("<"):
            return
        mnemonic = instructions[site][0]
        if source == target and mnemonic not in {"jalrel", "jalr"}:
            return
        entry = edges.setdefault((site, target), Counter())
        if frame is not None:
            entry[frame] += count

    for site, (mnemonic, operands, next_pc) in instructions.items():
        if mnemonic in {"jrel", "jalrel"}:
            add(site, (site[0], (next_pc + int(operands)) & 65535))
        elif mnemonic == "jalr":
            indirect.add(site)
    for label, capture in captures:
        trace = json.loads(Path(capture).read_text(encoding="utf-8"))
        if trace["artifact_id"] != manifest["artifact_id"] or not trace["passed"]:
            raise ValueError(f"profile must pass and match artifact: {capture}")
        for frame in trace["frames"]:
            for cseg, pc, dest, target, count in frame["transfers"]:
                site = cseg, pc
                if site not in instructions:
                    raise ValueError(f"trace transfer absent in assembly: {site}")
                add(site, (dest, target), label, count)
    return {
        "artifact_id": manifest["artifact_id"],
        "segments": segments,
        "functions": [functions[address] for address in sorted(functions)],
        "callsites": [
            {"caller": list(owners[site]), "pc": site[1], "callee": list(target),
             "kind": "call" if instructions[site][0].startswith("jal") else "tail",
             "calls_by_replay": count}
            for (site, target), count in sorted(edges.items())
        ],
        "unresolved_indirect_sites": [list(site) for site in sorted(indirect - {site for site, _ in edges})],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("artifact", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--replay", nargs=2, action="append", default=[], metavar=("LABEL", "PROFILE"))
    args = parser.parse_args()
    report = graph(args.artifact, args.replay)
    args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
