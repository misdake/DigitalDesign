"""Rebuild visibility.z using unculled fixed-step builds of both camera paths.

Run from the DigitalDesign working copy after compiling the production system
in release mode. GPU source instrumentation stays inside target/voyager/pvs.
"""
from pathlib import Path
import functools
import hashlib
import json
import operator
import re
import shutil
import subprocess
import sys
import zlib

WORK = Path('target/voyager/pvs')
HERE = Path(__file__).resolve().parent
GROUPS = {"dome":24,"table":32,"face":64,"case":96,"probe":64,"scanner":96,"gear":96,"wheel":96,"jupiterhi":48,"saturnhi":48,"sunhi":32,"uranushi":96,"neptunehi":96,"arm1":64,"arm2":64,"arm3":64,"arm4":64,"arm5":64,"arm6":64,"arm7":64,"arm8":64,"sunlo":64,"mercurylo":64,"venuslo":64,"earthlo":64,"marslo":64,"jupiterlo":64,"saturnlo":64,"uranuslo":64,"neptunelo":64,"moonlo":64}
STEPS = list(GROUPS.values())
secondary = list(GROUPS)[13:]



def trace_source():
    dst = WORK / 'src'
    shutil.copytree('ip/gpu-v2/src', dst, dirs_exist_ok=True)
    shutil.copytree('ip/gpu-v2/spec', WORK / 'spec', dirs_exist_ok=True)

    def edit(name,old,new):
        path=dst/'system'/name
        s=path.read_text()
        if s.count(old) != 1:
            raise RuntimeError(f'Profiler requires a matching GPU revision: {path}')
        path.write_text(s.replace(old,new))

    # One tag per pixel before transparent draws. The seven low address bits
    # of each aligned meshlet are available for the triangle number.
    edit('functional.rs','    probe_meshlet: u32,','''    pub owner: Vec<u32>,
    pub ids: Vec<(u32,usize,usize)>,
    probe_meshlet: u32,''')
    edit('functional.rs','if self.report.textures.is_some() {\n                    self.report.probe_meshlet = self.page_sources[slot];\n                }', 'self.report.probe_meshlet = self.page_sources[slot];')
    edit('functional/geometry.rs','    for indices in &mesh.triangles {','''    if report.owner.is_empty() { report.owner.resize(400*240,0); }
    report.ids.push((report.probe_meshlet,mesh.triangles.len(),0));
    for indices in &mesh.triangles {''')
    edit('functional/shading.rs','    if let Some(probe) = &mut report.samples {\n        if let Some(index) = report.probe_sample {','''    visible(report,state,xy,result);
    if let Some(probe) = &mut report.samples {
        if let Some(index) = report.probe_sample {''')
    edit('functional/shading.rs','    rop(memory, xy, depth, color, state).map(|_| ())','''    let result=rop(memory, xy, depth, color, state)?;
    visible(report,state,xy,result);
    Ok(())
}
fn visible(report:&mut Report,state:&DrawState,xy:[usize;2],result:Option<u8>){
    report.ids.last_mut().unwrap().2+=1;
    if state.render.control & 16 == 0 && result.is_some() {
        report.owner[xy[1]*400+xy[0]]=report.probe_meshlet;
    }''')

    edit('functional/geometry.rs','    for indices in &mesh.triangles {','''    for (t,indices) in mesh.triangles.iter().enumerate() {
        report.probe_meshlet=(report.probe_meshlet& !127) | t as u32;''')


def read(root):
    assets = root/'flight-assets'
    resources = json.loads((assets/'assets.json').read_text())['resources']
    omit = {'fire','air','limb','corona','mercuryhi','venushi','marshi','moonhi'}
    used = [r for r in resources if Path(r['file']).stem not in omit]
    pattern = r'COPY byte_address=0x([a-f0-9]+) bytes=(\d+)'
    mapping = [(int(i,16),int(n)) for i,n in re.findall(pattern,(root/'cpu-v3-boot.map').read_text())][2:]
    while len(used)>len(mapping) and used[-1]['file'] in ('visible_set.bin','small_set.bin'):
        used.pop()
    assert len(used)==len(mapping)
    addr={}
    for (i,n),r in zip(mapping,used):
        assert n==((r['bytes']+127)//128)*128,(n,r)
        for off in range(0,n,128):
            addr[i+off]=Path(r['file']).stem
    frames=[]
    for row in (WORK/(root.name+'.tri')).read_text().splitlines():
        d={}
        f,*values=row.split()
        # Static and moving submissions within the same present.
        if int(f)==len(frames)-1:
            d=frames.pop()
        assert int(f)==len(frames)
        for item in values:
            i,n,count,hits=map(int,item.split(':'))
            d.setdefault(addr[i],[]).append((n,count,hits))
        frames.append(d)
    return frames

def window(name, step, view, i):
    # Reserve the tightest windows for the two densely populated camera arcs.
    if view==0 and name=='probe' and i in (144,272,640,768,896,1024,1152,1408):
        # Trade a wider union on the lighter cruise arcs for finer ranges at launch.
        return 128
    if view==0 and name=='scanner' and i in (80,640,832,1024,1216,1408):
        return 192
    if view==0 and i<80:
        if name in ('probe','scanner','table','face','case'):
            if name in ('probe','scanner') and 12<=i<28:
                return 2
            if i<32:
                return 4
            if i<48:
                return 8
            return 16 if i<64 else 32
        if name in ('jupiterhi','sunhi'):
            return 4 if i<32 else 8
        if name in secondary:
            return 16
    if view==0 and 528<=i<640 and name in ('jupiterhi','saturnhi'):
        return 16
    return step


def grouped(views,name,step,count):
    masks=[]
    for view, frames in enumerate(views):
        i=0
        while i<1600:
            stop=min(i+window(name,step,view,i),1600)
            if view==0:
                stop=min(stop,next(t for t in (80,528,640,1600) if t>i))
            active=[d[name] for d in frames[i:stop] if name in d]
            row=([functools.reduce(operator.or_,(v[2] for v in col)) for col in zip(*active)]
                 if active else [0]*count)
            assert len(row)==count
            masks.extend([row]*((stop-i)//16 if name in secondary else stop-i))
            i=stop
    return masks


def bake(first,second,output,steps):
    views=[read(s) for s in (first,second)]
    names=list(GROUPS)
    bits=[f'arm{i}' for i in range(1,9)]+['gear','wheel','moonarm','scanner','probe']
    bodies='sun mercury venus earth mars jupiter saturn uranus neptune moon'.split()
    def hit(d,k):
        return any(item[2] for item in d.get(k,()))
    data=dict(steps=steps)
    for frames in views:
        assert len(frames)==1600
    vis=[]
    for i in range(1600):
        for frames in views:
            d=frames[i]
            mech=sum(1<<j for j,k in enumerate(bits) if hit(d,k))
            planets=sum(1<<j for j,k in enumerate(bodies) if k=='saturn' or hit(d,k+'hi') or hit(d,k+'lo'))
            vis.append([mech,planets])
    data['objects']=vis
    # Keep the original table's deterministic key order.
    data.update(dict.fromkeys(names[:4]))
    base=Path(first)/'flight-assets'
    data['hashes']={}
    for filename in sorted(base.glob('*.bin')):
        if filename.stem in ('fire','air','limb','corona','hud_rows','hud_atlas','visible_set','small_set'): continue
        assert filename.read_bytes()==(Path(second)/'flight-assets'/filename.name).read_bytes()
        data['hashes'][filename.name]=hashlib.sha256(filename.read_bytes()).hexdigest()
    data['groups']=names
    data['masks']={}
    resources=json.loads((base/'assets.json').read_text())
    for name,step in zip(names,steps):
        n=sum(r['asset']==name.upper()+'_BYTES' for r in resources['sector_relocations'])
        assert n>0
        seq=grouped(views,name,step,n)
        unique={}
        data['masks'][name]=[unique.setdefault(tuple(row),len(unique)) for row in seq]
        data[name]=list(unique)
        print(name,n,len(unique))
    Path(output).write_bytes(zlib.compress(json.dumps(data,separators=(',',':')).encode(),9))

if __name__ == '__main__':
    if sys.argv[1:] == ['--instrument']:
        trace_source()
    else:
        chase,onboard,dest=map(Path,sys.argv[1:])
        for root in (chase,onboard):
            options = (root/'boot_resources.rs').read_text()
            expected = ['USE_VISIBILITY:u16=0;', 'LIVE:u16=0;', 'START_PHASE:u16=0;',
                        f'ONBOARD:u16={int(root == onboard)};']
            if not all(k in options for k in expected):
                raise ValueError('Expected full geometry, remove the staged visibility.z and rebuild both paths')
            subprocess.run([str(WORK/'collect.exe'),str(root/'cpu-v3-boot.bin'),str(WORK/(root.name+'.tri'))],check=True)
        bake(chase,onboard,dest,STEPS)
