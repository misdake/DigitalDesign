"""Fetch the original licensed planetary maps into a local DigitalDesign workspace."""
import hashlib
from pathlib import Path
import sys
import urllib.request

base="https://www.solarsystemscope.com/textures/download/"
target=Path(sys.argv[1])/"target"/"solmaps"
target.mkdir(exist_ok=True,parents=True)
for line in Path(__file__).with_name("maps.sha256").read_text().splitlines():
    expected, name=line.split()
    path=target/name
    payload=path.read_bytes() if path.is_file() else urllib.request.urlopen(base+name,timeout=60).read()
    if hashlib.sha256(payload).hexdigest()!=expected:
        raise RuntimeError("Unexpected source data: "+name)
    if not path.exists():
        path.write_bytes(payload)
    print(name,"OK")
