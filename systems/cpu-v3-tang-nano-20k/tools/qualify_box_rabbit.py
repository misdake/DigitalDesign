"""Qualify a routed 20K candidate against the installed Box + Rabbit orbit app."""
import argparse
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import sys
import time

from instance_order_search import OUTPUT, digest, inputs, metrics

CAPTURE = Path(__file__).resolve().parents[3] / "hardware/vendor/gowin/scripts/capture_bl616_uart.ps1"
STARTUP = 24
SWEEP = 360 * 5


class Failure(Exception):
    def __init__(self, code, message):
        super().__init__(message)
        self.code = code


class Orbit:
    def __init__(self):
        self.buf = bytearray()
        self.last = self.first = None
        self.count = 0
        self.worst = 0
        self.sweeping = False

    def feed(self, chunk):
        self.buf.extend(chunk)
        # The BL616 route can start part way through a packet. Once locked,
        # do not silently resync or accept a damaged run as a pass.
        if not self.count:
            at = self.buf.find(b"DDGD")
            if at < 0:
                del self.buf[:-3]
                return
            del self.buf[:at]
        while len(self.buf) >= 11:
            tag, version, status, frame, us, _ = struct.unpack_from("<4sBBHHB", self.buf)
            xor = 0
            for byte in self.buf[4:11]:
                xor ^= byte
            del self.buf[:11]
            if tag != b"DDGD" or version != 3 or xor:
                raise Failure(5, f"invalid DDGD packet after frame {self.last}")
            if status & 128:
                device = {138: "GPU", 140: "display"}.get(status, f"0x{status:02x}")
                raise Failure(6, f"board timeout {device}")
            if status & 4:
                reason = {0: "startup", 16: "color", 32: "depth", 48: "color+depth",
                          64: "cache invalidation"}.get(status & 112, "unknown")
                where = ""
                if status & 8 and self.last is not None and frame == self.last + 1 and reason != "startup":
                    angle, repeat = divmod(frame - 2 - STARTUP, 5)
                    where = f" degree={angle % 360} render={repeat + 1}"
                raise Failure(7, f"RED frame={frame} status=0x{status:02x} {reason}{where}")
            if not self.count:
                if not 1 <= frame <= STARTUP + 120:
                    raise Failure(5, f"unexpected first frame {frame} after programming")
                self.first = frame
            if self.last is not None and frame != self.last + 1:
                raise Failure(5, f"discontinuous frames {self.last}->{frame}")
            if frame <= STARTUP:
                if status != 1:
                    raise Failure(5, f"invalid startup status {status} at {frame}")
            elif status == 11:
                self.sweeping = True
            else:
                raise Failure(5, f"expected verified degree sweep, got 0x{status:02x} at {frame}")
            self.last = frame
            self.count += 1
            self.worst = max(us, self.worst)

    def complete(self):
        # Marker applies to the previous retired frame. A late listener still
        # observes a full sweep and one more report, including the wrap.
        return self.sweeping and self.last >= max(STARTUP + 1, self.first) + SWEEP


def audit(project, wanted):
    root = project / "impl/pnr"
    fs = root / (OUTPUT + ".fs")
    if digest(fs.read_bytes()) != wanted.lower():
        raise Failure(2, "unexpected bitstream SHA256")
    report = (root / (OUTPUT + ".tr")).read_text()
    data = metrics(project)
    if data["unrouted_nets"]:
        raise Failure(2, "unrouted nets")
    resources = (root / (OUTPUT + ".rpt.txt")).read_text()
    if not re.search(r"I/O Register as FF\s+\| 94/", resources):
        raise Failure(2, "expected the qualified 20K layout with 94 I/O registers")
    receipt = project / "result.json"
    if receipt.exists():
        job = json.loads(receipt.read_text())
        if job.get("tool_exit") != 0 or job.get("inputs") != inputs(project):
            raise Failure(2, "candidate inputs changed or PnR did not succeed")
        if not job.get("qualified", True):
            raise Failure(2, "candidate failed search qualification")
        if "artifact_sha256" in job:
            for path in (fs, root / (OUTPUT + ".tr"), root / (OUTPUT + ".rpt.txt")):
                key = path.relative_to(project).as_posix()
                if job["artifact_sha256"].get(key) != digest(path.read_bytes()):
                    raise Failure(2, f"changed artifact {key}")
    for kind in ("setup", "hold"):
        slack = data[kind + "_wns_ns"]
        if data[kind + "_violations"] or slack is None or slack < 0:
            raise Failure(2, f"{kind} timing failed, WNS={slack} ns")
    clocks = []
    for net, minimum in (("cpu", 54), ("controller", 108)):
        match = re.search(rf"\s{net}_clk\s+([\d.]+)\(MHz\)\s+([\d.]+)\(MHz\)", report)
        if not match or min(map(float, match.groups())) < minimum:
            raise Failure(2, f"{net} clock budget or Fmax below {minimum} MHz")
        clocks.append(match[2])
    print(f"{project.name} {wanted[:12]} {data['area']['Logic']} Logic "
          f"Fmax={'/'.join(clocks)} MHz setup/hold=0/0", flush=True)
    return fs


def program(fs, cable, out):
    exe = Path(os.environ["GOWIN_HOME"]) / "Programmer/bin/programmer_cli.exe"
    log = out / "program.log"
    with log.open("wb") as stream:
        result = subprocess.run([exe, "--device", "GW2AR-18C", "--operation_index", "2",
                                 "--fsFile", fs, "--cable-index", str(cable)],
                                stdout=stream, stderr=subprocess.STDOUT, timeout=45)
    text = log.read_text(errors="replace")
    if (result.returncode or 'Operation "SRAM Program"' not in text or "Finished." not in text
            or re.search(r"failed|error\s*\(", text, re.I)):
        raise Failure(3, f"SRAM programming failed, inspect {log}")


def observe(port, out):
    raw = out / "orbit.uart"
    ready, stop = out / "ready", out / "stop"
    log = out / "capture.log"
    cmd = ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", CAPTURE,
           "-Port", port, "-Out", raw, "-Seconds", "185", "-WriteTiming",
           "-ReadyFile", ready, "-StopFile", stop]
    monitor = Orbit()
    with log.open("wb") as stream:
        proc = subprocess.Popen(cmd, stdout=stream, stderr=subprocess.STDOUT)
        try:
            start = time.monotonic()
            while not ready.exists():
                if proc.poll() is not None or time.monotonic() - start > 12:
                    raise Failure(4, f"BL616 route not ready, inspect {log}")
                time.sleep(0.05)
            last_rx = start = time.monotonic()
            with raw.open("rb") as data:
                while not monitor.complete():
                    if proc.poll() is not None:
                        raise Failure(4, f"capture exited early, inspect {log}")
                    now = time.monotonic()
                    previous = monitor.count
                    chunk = data.read()
                    if chunk:
                        monitor.feed(chunk)
                    if previous != monitor.count:
                        last_rx = now
                    if now - last_rx > (3 if monitor.count else 10):
                        raise Failure(8, f"no valid UART progress, last frame={monitor.last}")
                    if now - start > 180:
                        raise Failure(8, f"sweep incomplete at frame {monitor.last}")
                    time.sleep(0.05)
        finally:
            stop.touch()
            try:
                proc.wait(timeout=8)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
                raise Failure(4, "serial capture did not close cleanly")
    if proc.returncode:
        raise Failure(4, f"serial capture failed, inspect {log}")
    print(f"PASS frames={monitor.first}..{monitor.last} packets={monitor.count} "
          f"max_render_us={monitor.worst} elapsed={time.monotonic() - start:.1f}s")


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("project", type=Path)
    ap.add_argument("--sha256", required=True, help="approved .fs digest")
    ap.add_argument("--program-sram", action="store_true", help="otherwise only audit")
    ap.add_argument("--out", type=Path, help="new run directory")
    ap.add_argument("--port")
    ap.add_argument("--cable-index", type=int)
    args = ap.parse_args()
    if args.program_sram and not (args.port and args.out and args.cable_index is not None):
        ap.error("specify --out, --port and --cable-index to program")
    stage = 2
    try:
        fs = audit(args.project.resolve(), args.sha256)
        if args.program_sram:
            stage = 3
            out = args.out.resolve()
            out.mkdir(parents=True, exist_ok=False)
            (out / "bitstream.sha256").write_text(args.sha256 + "\n")
            program(fs, args.cable_index, out)
            stage = 4
            observe(args.port, out)
    except Failure as exc:
        print(f"FAIL {exc.code} {exc}", file=sys.stderr)
        return exc.code
    except (OSError, subprocess.SubprocessError, KeyError, TypeError, IndexError, ValueError) as exc:
        print(f"FAIL {stage} {exc}", file=sys.stderr)
        return stage
    return 0


if __name__ == "__main__":
    sys.exit(main())
