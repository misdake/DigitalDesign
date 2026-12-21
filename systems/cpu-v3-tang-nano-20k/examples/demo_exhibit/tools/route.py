"""Voyager 2 above the moving brass orrery. One clock and one tracking camera."""
from pathlib import Path
import csv
import numpy as np
from scipy.interpolate import CubicSpline, PPoly
from scipy.ndimage import gaussian_filter1d as smooth

HERE=Path(__file__).resolve().parent
import mission as m
PROBE=m.ROOT/'probe.npz'
N=1600
FPS=30
# The camera guide was keyed at 36 ticks per second. Evaluate it at the
# new sample times, with encounter epochs locked to integer indices.
S=FPS/36.0
GUIDE=np.arange(N)/S
RETURN_FRAME=round(1640*S)
AU_SCALE=.5
R=np.array([0.,.3871,.7233,1.,1.5237,5.203,9.537,19.19,30.07])*AU_SCALE
SIZE=np.array([.11,.015,.025,.033,.021,.39,.303,.208,.195,.009])
SC=.046
MOUNT=np.array([0.,-.36,3.24])*SC
from scipy.spatial.transform import Rotation
from functools import lru_cache
FOLLOW=320
ONBOARD=288
def read_knots(name):
    with (HERE/'ephemeris'/(name+'.csv')).open() as stream:
        return np.array([[m.seconds(r[0]),*map(float,r[1:])] for r in list(csv.reader(stream))[1:]])
def replace_interval(data, knots):
    keep=(data[:,0]<knots[0,0]) | (data[:,0]>knots[-1,0])
    data=np.concatenate([data[keep],knots])
    return data[np.argsort(data[:,0])]
def as_rows(source):
    times,spline=source
    return np.column_stack([times,spline(times),spline(times,1)])
def quintic(x,p,v,a):
    """Hermite segments with one shared position, velocity and acceleration per knot."""
    x=np.asarray(x,dtype=float)
    h=np.diff(x).reshape((-1,)+(1,)*(p.ndim-1))
    dp=np.diff(p,axis=0)-h*v[:-1]-.5*h*h*a[:-1]
    dv=h*(np.diff(v,axis=0)-h*a[:-1])
    da=h*h*np.diff(a,axis=0)
    return PPoly(np.stack([(6*dp-3*dv+.5*da)/h**5,
                           (-15*dp+7*dv-da)/h**4,
                           (10*dp-4*dv+.5*da)/h**3,
                           a[:-1]/2,v[:-1],p[:-1]]),x)

def spline(rows):
    # Keep Horizons positions and velocities, including changes of cadence.
    t,p,v=rows[:,0],rows[:,1:4],rows[:,4:]
    return quintic(t,p,v,CubicSpline(t,v)(t,1))
@lru_cache(None)
def vectors(j):
    name='planet'+str(j*100+99)
    if j not in EVENTS:
        return spline(replace_interval(read_knots(name),read_knots('out_'+str(j))))
    base=replace_interval(as_rows(m.load(name)),read_knots('body_'+m.BODIES[EVENTS.index(j)]))
    return spline(replace_interval(base,read_knots('out_'+str(j))))
@lru_cache(None)
def trajectory():
    rows=as_rows((m.orbit_time,m.orbit))
    for i,j in enumerate(EVENTS):
        name=m.BODIES[i]
        rows=replace_interval(rows,read_knots('v2_'+name))
        close=as_rows(m.load(name))
        host=vectors(j)
        close[:,1:4]+=host(close[:,0])
        close[:,4:]+=host(close[:,0],1)
        rows=replace_interval(rows,close)
    later=as_rows((m.distant_times,m.distant))
    rows=replace_interval(rows,later)
    # The overlapping planet-relative and heliocentric series disagree at
    # the splice. Bridge the mismatch over hours, not one short sample step.
    # Another position residual occurs at +100 h in the Neptune series.
    for i,epoch in enumerate(m.DATES[1:5],1):
        hours=(rows[:,0]-epoch)/3600.
        start=17 if i==1 else 12  # Keep Jupiter鈥檚 entire magnified arc in the 2-minute series.
        bridge=(np.abs(hours)>start)&(np.abs(hours)<36)
        if i==4:
            bridge|=(hours>48)&(hours<144)
        rows=rows[~bridge]
    return spline(rows)
def orbit(t):
    return trajectory()(t)
UP=np.array([0.,1.,0.])
F=np.arange(N)
MEETS=[0,358,579,834,1067]
EVENTS=[3,5,6,7,8]
DAY=86400.
EPOCHS=np.r_[m.DATES[:5],m.D('1994-12-31T00:00')]
# Sun-centred J2000 ecliptic X, north and Y map to right, up and depth.
def scene(v):
    return v[..., [0,2,1]]*(AU_SCALE/m.AU)

def ease(u):
    u=np.clip(u,0,1)
    return u**3*(10+u*(-15+6*u))

# Local seconds per film frame follow the measured encounter velocity.
# The exhibit uses transfer curves between the measured flybys to avoid
# reversing direction when a magnified local arc meets a heliocentric leg.
RADII=[.195,.644,.79,.421,.421]
HALF=np.array([15,34,24,12,15])
RATES=np.array([13.,780.,184.,324.,49.])/S

@lru_cache(None)
def clock():
    frames=[]; epochs=[]; speeds=[]
    for f,t0,w,rate in zip(MEETS,EPOCHS,HALF,RATES):
        for k in (-w,w) if f else (0,w):
            frames.append(f+k)
            epochs.append(t0+k*rate)
            speeds.append(rate)
    frames.append(N-1)
    epochs.append(EPOCHS[-1])
    speeds.append(1.6*DAY/S)
    return quintic(np.array(frames),np.array(epochs),np.array(speeds),np.zeros(len(frames)))

def encounter(i,frames,order=0):
    j=EVENTS[i]
    t=EPOCHS[i]+(np.asarray(frames)-MEETS[i])*RATES[i]
    host=vectors(j)
    r0=np.linalg.norm(scene(orbit(EPOCHS[i])-host(EPOCHS[i])))
    origin=host(t,order)
    return scene(origin+(trajectory()(t,order)-origin)*(RADII[i]/r0))*RATES[i]**order

@lru_cache(None)
def transfers():
    curves=[]
    for i in range(len(MEETS)):
        a=MEETS[i]+HALF[i]
        b=MEETS[i+1]-HALF[i+1] if i+1<len(MEETS) else N-1
        p=encounter(i,a)
        v=encounter(i,a,1)
        if i+1<len(MEETS):
            dest=encounter(i+1,b)
            end=encounter(i+1,b,1)
        else:
            dest=scene(orbit(EPOCHS[-1]))
            end=scene(trajectory()(EPOCHS[-1],1))*clock()(b,1)
        frames,points=[a,b],[p,dest]
        if i==0:
            frames,points=[a,169*S,b],[p,[.59,.18,.70],dest]
        base=CubicSpline(frames,points,bc_type=((1,v),(1,end)))
        # Match acceleration to the measured arcs locally without changing
        # the tangent or pushing their curvature out into the whole leg.
        inset=min(20*S,HALF[i])
        knots=np.sort(np.r_[frames,a+inset,b-18*S])
        accel=base(knots,2)
        accel[0]=encounter(i,a,2)
        if i+1<len(MEETS):
            accel[-1]=encounter(i+1,b,2)
        curves.append(quintic(knots,base(knots),base(knots,1),accel))
    return curves

def flight(frames):
    frames=np.asarray(frames)
    out=np.empty(frames.shape+(3,))
    for i,(f,width) in enumerate(zip(MEETS,HALF)):
        core=np.abs(frames-f)<=width
        out[core]=encounter(i,frames[core])
        leg=transfers()[i]
        a,b=leg.x[[0,-1]]
        active=(frames>a)&(frames<b if i+1<len(MEETS) else frames<=b)
        out[active]=leg(frames[active])
    return out

@lru_cache(None)
def body_data():
    with np.load(HERE/'ephemeris'/'frames.npz') as b:
        np.testing.assert_allclose(b['time'],clock()(F),rtol=0,atol=.001,
                                   err_msg='Refresh with fetch_frames.py')
        return b['poses'],scene(b['moon'])

def body_tables():
    _,world,_,_,_,_,_=path()
    rot=Rotation.from_matrix(body_data()[0].reshape(-1,3,3)).as_euler('xyz').reshape(N,30)
    xyz=world[:,:,1]
    # Telescoping rods reach actual ecliptic heights. Keep the base pivot
    # fixed and scale each upright around its own arm elevation.
    h=-.21-.42*np.arange(8)
    lift=1-xyz[:,1:9]/h
    rel=world[:,9]-world[:,3]
    u=m.unit(rel)
    z=m.unit(np.cross(u,UP))
    rod=Rotation.from_matrix(np.stack([u,np.cross(z,u),z],axis=2)).as_euler('xyz')
    vert=np.c_[xyz[:,1:],lift,np.linalg.norm(rel,axis=1)/.066,rod[:,0],rod[:,2]]
    return tuple(np.rint(x*1024).astype('<i2').tobytes() for x in (rot,vert))

def path():
    t=clock()(F)
    world=np.zeros((N,10,3))
    for j in range(1,9):
        world[:,j]=scene(vectors(j)(t))
    world[:,9]=world[:,3]+body_data()[1]*(.066/(384400*AU_SCALE/m.AU))
    angle=np.unwrap(np.arctan2(world[:,:,2],world[:,:,0]),axis=0)
    u=m.unit(world[:,9]-world[:,3])
    z=m.unit(np.cross(u,UP))
    angle[:,9]=-Rotation.from_matrix(np.stack([u,np.cross(z,u),z],axis=2)).as_euler('xyz')[:,1]
    ship=flight(F)
    theta=np.unwrap(np.arctan2(ship[:,2],ship[:,0]))
    pose=chase_track(world,ship)(F)
    return t,world,angle,ship,theta,pose[:,:3],m.unit(pose[:,3:])

def controls(values,stride=6):
    # Steering and framing are guides. Evaluate the motion from a continuous
    # spline on a coarser time grid, including both ends of the shot.
    knots=np.rint(np.linspace(0,N-1,round((N-1)/(stride*S))+1)).astype(int)
    return CubicSpline(knots,values[knots])

def chase_track(world,ship):
    k=[0,75,170,255,320,385,430,485,545,615,660,695,744,803,900,961,1001,1050,1105,1190,1230,1280,1340,1410,1510,1640,1760,(N-1)/S]
    def curve(v):
        return smooth(CubicSpline(k,v,bc_type='clamped')(GUIDE),18*S,mode='nearest')
    yaw=curve([108,119,139,158,169,184,201,219,244,275,293,306,317,318,300,304,317,330,336,338,337,333,324,329,390,460,466,468])
    pitch=curve([21,21,20,20,24,27,24,21,19,21,27,31,27,23,15,15,24,22,17,14,23,37,21,5,-2,-5,-8,-8])
    depth=curve([.61,.78,.92,1,1.16,1.23,1.13,1.25,1.42,1.52,1.52,1.52,1.74,1.55,1.06,.95,.98,1.13,1.14,1,.98,1.13,1.56,1.1,1.0,.95,1.25,1.9])
    yaw=np.radians(yaw)
    pitch=np.radians(pitch)
    look=np.stack([np.cos(yaw)*np.cos(pitch),-np.sin(pitch),np.sin(yaw)*np.cos(pitch)],axis=1)
    right,vertical=basis(look)
    # Frame the moving pair about their projected midpoint during a pass.
    pan=np.full(N,.245)
    top=.125-.24*ease((GUIDE-1530)/389)
    top-=.29*ease((GUIDE-35)/111)*(1-ease((GUIDE-214)/103))
    for f,j,duration in zip(MEETS,EVENTS,[96,130,99,68,80]):
        weight=np.exp(-.5*((F-f)/(duration*S))**4)
        offset=world[:,j]-ship
        delta=(offset*look).sum(axis=1)
        z=np.maximum(depth+.43*delta,.58)
        def target(axis):
            return .47*(axis*offset).sum(axis=1)/z
        pan=pan*(1-weight)+weight*np.clip(target(right),-.34,.34)
        top=top*(1-weight)-weight*np.clip(target(vertical),-.205,.205)
    top-=.042*np.exp(-.5*((GUIDE-410)/59)**2)
    top-=.048*np.exp(-.5*((GUIDE-1275)/55)**2)
    pan=smooth(pan,15*S,mode='nearest')
    top=smooth(top,15*S,mode='nearest')
    eye=ship+depth[:,None]*(pan[:,None]*right-top[:,None]*vertical-look)
    eye=smooth(eye,10*S,axis=0,mode='nearest')
    # Redistribute camera travel along its own arc, independently of the
    # simulation clock. Keep the original endpoints and the roll level.
    length=np.r_[0.,np.cumsum(np.linalg.norm(np.diff(eye,axis=0),axis=1))]
    dist=smooth(np.diff(length),58*S,mode='reflect')
    desired=np.r_[0.,np.cumsum(dist)]
    eye=CubicSpline(length,eye)(desired)
    return controls(np.c_[eye,look])

def roll_track():
    return controls(np.zeros(N))

def basis(look):
    bank=roll_track()(F)
    rb=m.unit(np.cross(UP,look))
    vb=np.cross(look,rb)
    return (rb*np.cos(bank[:,None])-vb*np.sin(bank[:,None]),vb*np.cos(bank[:,None])+rb*np.sin(bank[:,None]))

def chase_up():
    return np.rint(basis(path()[-1])[1]*1024).astype('<i2').tobytes()


# Point the scan platform independently of the spacecraft bus. The viewing
# axis and the actual camera barrels share exactly the same rigid transform.
def reference_track(world,ship):
    # The fixed dish boresight is local +Y. Keep the boom transverse,
    # transporting a reference axis smoothly even right after departure.
    toEarth=m.unit(world[:,3]-ship)
    side=m.unit(np.cross(UP,toEarth))
    phase=np.unwrap(np.arctan2(-side[:,0],side[:,2]))
    phase[:10]=phase[10]
    phase=smooth(phase,9*S,mode="nearest")
    return controls(phase,3)

def attitude(world,ship):
    phase=reference_track(world,ship)(F)
    toEarth=m.unit(world[:,3]-ship)
    ref=np.stack([-.18*np.sin(phase),F*0-1,.18*np.cos(phase)],axis=1)
    localX=m.unit(np.cross(toEarth,ref))
    localZ=m.unit(np.cross(localX,toEarth))
    return Rotation.from_matrix(np.stack([localX,toEarth,localZ],axis=2))
def optical_track(world,pivot):
    axis=m.unit(world[:,3]-pivot)
    for j,a,b in [(5,71,191),(6,475,559),(7,745,867),(8,1046,1166),(3,1390,1610)]:
        dest=m.unit(world[:,j]-pivot)
        weight=ease((GUIDE-a)/(b-a))[:,None]
        arc=np.arccos(np.clip((axis*dest).sum(axis=1),-.999999,.999999))[:,None]
        axis=m.unit(np.sin(arc*(1-weight))*axis+np.sin(arc*weight)*dest)
    # Parallel transport avoids a 180-degree pan when looking straight down.
    up=np.empty_like(axis)
    up[0]=m.unit(UP-axis[0]*axis[0,1])
    for i in range(1,N):
        v=np.cross(axis[i-1],axis[i])
        u=up[i-1]
        up[i]=m.unit(u+np.cross(v,u)+np.cross(v,np.cross(v,u))/(1+axis[i-1]@axis[i]))
    side=m.unit(np.cross(up,axis))
    # At close range keep a limb in view without widening the lens. The
    # boresight still intersects the observed planet throughout each encounter.
    tilt=np.zeros(N)
    for j,start,stop in [(5,191,475),(6,559,745),(7,867,1046),(8,1166,1390)]:
        radius=np.arcsin(np.minimum(1.,SIZE[j]/np.linalg.norm(world[:,j]-pivot,axis=1)))
        taper=ease((GUIDE-start)/30)*ease((stop-GUIDE)/32)
        tilt+=np.maximum(radius-.355,0.)*taper
    tilt=smooth(tilt,6*S,mode='nearest')[:,None]
    axis,side=(np.cos(tilt)*axis+np.sin(tilt)*side, np.cos(tilt)*side-np.sin(tilt)*axis)
    # Choose the upright scan-platform roll without a discontinuity at +/-pi.
    roll=np.unwrap(np.arctan2(side[:,1],up[:,1]))
    roll=smooth(roll,12*S,mode='nearest')[:,None]
    up=up*np.cos(roll)+side*np.sin(roll)
    return controls(np.c_[axis,up],3)

def optics(world,ship,theta):
    pivot=ship+attitude(world,ship).apply(MOUNT)
    view=optical_track(world,pivot)(F)
    axis=m.unit(view[:,:3])
    side=m.unit(np.cross(view[:,3:],axis))
    up=np.cross(axis,side)
    rot=Rotation.from_matrix(np.stack([side,up,axis],axis=2))
    return pivot,axis,up,rot.as_euler("xyz")

def tables():
    t,world,angle,ship,theta,eye,look=path()
    pivot,axis,upCam,euler=optics(world,ship,theta)
    bus=attitude(world,ship).as_euler('xyz')
    out=[]; extra=[]
    right,vertical=basis(look)
    ratio=np.linalg.norm(world-eye[:,None,:],axis=2)/SIZE
    lod=np.zeros(10,dtype=bool)
    for i in F:
        d=world[i]-eye[i]
        depth=d@look[i]
        r=right[i]
        up=vertical[i]
        size=SIZE.copy()
        size[6]*=2.4
        visible=(depth>-size)&(np.abs(d@r)*FOLLOW<205*np.maximum(0,depth)+size*400)&(np.abs(d@up)*FOLLOW<125*np.maximum(0,depth)+size*400)
        lod=ratio[i]<np.where(lod,16.2,12.4)
        onboard=world[i]-pivot[i]
        onDepth=onboard@axis[i]
        onX=np.cross(upCam[i],axis[i])
        onVis=(onDepth>-size)&(np.abs(onboard@onX)*ONBOARD<205*np.maximum(0,onDepth)+size*400)&(np.abs(onboard@upCam[i])*ONBOARD<125*np.maximum(0,onDepth)+size*400)
        onHi=np.linalg.norm(onboard,axis=1)/SIZE<15
        stretch=np.linalg.norm(world[i,1:9,::2],axis=1)/R[1:]
        ex=np.r_[pivot[i],euler[i],pivot[i]+3*axis[i],upCam[i],stretch,bus[i,0],bus[i,2]]
        row=np.rint(ex*1024)
        assert len(row)==22 and abs(row).max()<32767
        extra.append(np.r_[row,(onHi&onVis)@(1<<np.arange(10)),onVis@(1<<np.arange(10))])
        v=[*eye[i],*(eye[i]+look[i]*3),*ship[i]]
        for j in range(1,10):
            v.extend([world[i,j,0],world[i,j,2],(-angle[i,j]+np.pi)%(2*np.pi)-np.pi])
        v.extend([bus[i,1],GUIDE[i]/109])
        q=np.rint(np.array(v)*1024)
        assert len(q)==38 and abs(q).max()<32767,(i,q)
        out.append(np.r_[q,(visible&lod)@(1<<np.arange(10)),visible@(1<<np.arange(10))])
    # Each asset is addressed in 16-bit words by the target.
    a=np.asarray(out,dtype='<i2')
    b=np.asarray(extra,dtype='<i2')
    return a[:,:32].tobytes(),np.concatenate((b,a[:,32:]),axis=1).astype('<i2').tobytes()

def track():
    return tables()[0]

if __name__=='__main__':
    t,world,angle,ship,theta,eye,look=path()
    print(len(track()),'bytes')
    print('minimum ship distance to body surface',np.round((np.linalg.norm(world-ship[:,None,:],axis=2)-SIZE).min(axis=0),2))
    print('peak camera degrees per frame',np.degrees(np.arccos(np.clip(np.sum(look[1:]*look[:-1],axis=1),-1,1))).max())
