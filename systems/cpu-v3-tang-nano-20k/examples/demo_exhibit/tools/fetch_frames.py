"""Rebuild the per-frame IAU body transforms with spiceypy and NASA NAIF kernels."""
import hashlib,sys,urllib.request
from datetime import datetime,timezone
from pathlib import Path
import numpy as np
import spiceypy as sp
import route

root=Path(sys.argv[1])
root.mkdir(exist_ok=True,parents=True)
for key,digest in [
 ('pck/pck00011.tpc','3dff7b1dbeceaa01f25467767d3fa25816051c85d162d1edf04acb310ee28bb1'),
 ('lsk/naif0012.tls','678e32bdb5a744117a467cd9601cd6b373f0e9bc9bbde1371d5eee39600a039b'),
 ('spk/planets/de432s.bsp','363f32e14f5255359ac32c4d38080cf28ab55564a5e16696a75f63394b666e9b')]:
    p=root/Path(key).name
    if not p.exists():
        urllib.request.urlretrieve('https://naif.jpl.nasa.gov/pub/naif/generic_kernels/'+key,p)
    assert hashlib.sha256(p.read_bytes()).hexdigest()==digest
    sp.furnsh(str(p))
stamp=route.clock()(route.F)
times=[sp.str2et(datetime.fromtimestamp(t,timezone.utc).strftime('%Y-%m-%dT%H:%M:%S.%f')) for t in stamp]
names='SUN MERCURY VENUS EARTH MARS JUPITER SATURN URANUS NEPTUNE MOON'.split()
# Local north is +Y, longitude zero is +Z and east is -X in the mesh.
mesh=np.array([[0,0,1],[-1,0,0],[0,1,0]])
poses=np.array([[sp.pxform('IAU_'+name,'ECLIPJ2000',et)[[0,2,1]]@mesh for name in names] for et in times])
moon=np.array([sp.spkpos('MOON',et,'ECLIPJ2000','NONE','EARTH')[0] for et in times])
np.savez_compressed(route.HERE/'ephemeris'/'frames.npz',time=stamp,poses=poses,moon=moon)
print('SPICE',sp.__version__,poses.shape)
