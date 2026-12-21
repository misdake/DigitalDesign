"""Measure every frame against expanded spheres and the high edge of Saturn's rings."""
from route import *
t,world,angle,ship,theta,eye,look=path()
mesh=(np.load(PROBE)['p']-[0,.72,0])@np.diag([-1.,1.,-1.])*SC
pivot,axis,up,euler=optics(world,ship,theta)
cues,data=tables()
q=np.frombuffer(data,dtype='<i2').reshape(N,32)/1024
main=np.frombuffer(cues,dtype='<i2').reshape(N,32)/1024
bus=Rotation.from_euler('xyz',np.stack([q[:,20],q[:,28],q[:,21]],axis=1))
dish=bus.apply([0,1,0])
toEarth=m.unit(world[:,3]-ship)
errors=np.degrees(np.arccos(np.clip((dish*toEarth).sum(axis=1),-1,1)))
print("Encoded dish vs exhibit Earth (degrees)",errors.max())
assert errors.max()<.12
for i,j in enumerate(EVENTS):
    tt=m.DATES[i]
    delta=orbit(tt)-vectors(j)(tt)
    assert np.linalg.norm(delta-m.load(m.BODIES[i])[1](tt))<.01
barrel=Rotation.from_euler('xyz',q[:,3:6]).apply([0.,0.,1.])
pointing=m.unit(q[:,6:9]-q[:,:3])
angles=np.degrees(np.arccos(np.clip((pointing*barrel).sum(axis=1),-1,1)))
print('Worst camera-to-barrel error (degrees)',angles.max())
assert angles.max()<.12
for f,j in zip(MEETS,EVENTS):
    error=np.degrees(np.arccos(np.clip(pointing[f]@m.unit(world[f,j]-q[f,:3]),-1,1)))
    print(f,j,'aim offset (degrees)',round(error,4),'AU',round(np.linalg.norm(world[f,j])/AU_SCALE,3))
    radius=np.degrees(np.arcsin(SIZE[j]/np.linalg.norm(world[f,j]-q[f,:3])))
    assert error<radius
    print('angular radius',round(radius,2))
clearance=np.full((N,10),100.)
ring=100.
near=100.
for i in F:
    pos=bus[i].apply(mesh)+ship[i]
    pos=np.vstack([pos,pivot[i]+axis[i]*1.18*SC,pivot[i]])
    for j in np.where(np.linalg.norm(world[i]-ship[i],axis=1)<5)[0]:
        d=pos-world[i,j]
        clearance[i,j]=np.linalg.norm(d,axis=1).min()-SIZE[j]
    d=pos-world[i,6]
    axis6=body_data()[0][i,6,:,1]
    y=d@axis6
    r=np.sqrt(np.maximum(0,(d*d).sum(1)-y*y))
    delta=np.maximum(np.abs(y),r-SIZE[6]*2.32)
    ring=min(ring,delta.min())
    near=min(near,np.linalg.norm(pos-eye[i],axis=1).min())
depth=np.sum((ship-eye)*look,axis=1)
slew=np.degrees(np.arccos(np.clip(np.sum(look[1:]*look[:-1],axis=1),-1,1)))
camera=np.linalg.norm(world-eye[:,None,:],axis=2)-SIZE
print("Min vertex to planet",np.round(clearance[:,EVENTS].min(axis=0),3))
print("Ring envelope margin",round(ring,3),"probe to camera", round(near,3))
print("Camera to planets",round(camera.min(),3),"min tracking depth",round(depth.min(),3))
print("Peak angular step",round(slew.max(),3),"deg")

assert min(ring,near,camera.min(),clearance.min(),depth.min())>0
assert len(track())==N*64 and N*32<65536

# Bound the full turn (including roll) and changes in angular velocity
# on the continuous path, before fixed-point rounding.
r,v=basis(look)
pose=Rotation.from_matrix(np.stack([r,v,look],axis=2))
step=np.degrees((pose[:-1].inv()*pose[1:]).as_rotvec())
turn=np.linalg.norm(step,axis=1).max()
change=np.linalg.norm(np.diff(step,axis=0),axis=1).max()
print('Peak full turn and change per frame',round(turn,4),round(change,4))
assert slew.max()*S<.80 and turn*S<.82 and change*S**2<.015


for j in range(1,9):
    np.testing.assert_allclose(world[:,j],scene(vectors(j)(t)))
for f,j,rad in zip(MEETS,EVENTS,RADII):
    delta=scene(orbit(t)-vectors(j)(t))
    d0=np.linalg.norm(delta[f])
    active=np.abs(F-f)<=HALF[EVENTS.index(j)]
    np.testing.assert_allclose((ship-world[:,j])[active],delta[active]*(rad/d0),atol=1e-9,rtol=0)
    # Compare the reconstructed curve directly with the separately tabulated
    # planet-centred vectors, including the outer portions of the local arc.
    times,reference=m.load(m.BODIES[EVENTS.index(j)])
    assert t[active].min()>=times[0] and t[active].max()<=times[-1]
    raw=reference(t[active])[:,[0,2,1]]
    inverse=(ship-world[:,j])[active]*(d0/rad*m.AU/AU_SCALE)
    residual=np.linalg.norm(raw-inverse,axis=1).max()
    assert residual<.01
    table=np.c_[main,q[:,24:]]
    heights=np.frombuffer(body_tables()[1],dtype='<i2').reshape(N,20)/1024
    centre=np.c_[table[:,6+3*j],heights[:,j-1],table[:,7+3*j]]
    actual=m.unit((main[:,6:9]-centre)[active])
    error=np.degrees(np.arccos(np.clip((actual*m.unit(raw)).sum(axis=1),-1,1))).max()
    assert error<.4
    print("Body",j,"samples",active.sum(),"residual m",round(residual*1000,4),"encoded angle deg",round(error,4))
axes=Rotation.from_euler('xyz',np.frombuffer(body_tables()[0],dtype='<i2').reshape(-1,3)/1024)
np.testing.assert_allclose(axes.as_matrix(),body_data()[0].reshape(-1,3,3),atol=.002,rtol=0)
ds=np.linalg.norm(np.diff(eye,axis=0),axis=1)
for f in MEETS[1:]:
    span=ds[f-round(40*S):f+round(40*S)]
    print("Camera travel per frame",f,span.min().round(5),span.max().round(5))
    assert span.min()*S>.014 and span.max()/span.min()<1.3
assert np.min((m.unit(world[:,3]-pivot)*axis).sum(1)[RETURN_FRAME:])>np.cos(np.radians(.01))

# Test the encoded chase camera in the native 400 x 240 viewport.
eye=main[:,:3]
look=m.unit(main[:,3:6]-eye)
vertical=np.frombuffer(chase_up(),dtype='<i2').reshape(N,3)/1024
right=m.unit(np.cross(vertical,look))
vertical=np.cross(look,right)
def project(points):
    d=points-eye
    z=(d*look).sum(axis=1)
    return np.c_[200+FOLLOW*(d*right).sum(axis=1)/z,120-FOLLOW*(d*vertical).sum(axis=1)/z]
for f,j in zip(MEETS[1:],EVENTS[1:]):
    x,y=project(ship)[f]
    u,v=project(world[:,j])[f]
    print("Screen",f,np.round([x,y,u,v],1))
    assert 0<x<400 and 0<y<240 and 0<u<400 and 0<v<240

# At an interior knot evaluating the spline twice selects the right polynomial
# twice. Evaluate the left segment explicitly at its full span instead.
def verify_c2(curve):
    for order in range(3):
        co=curve.derivative(order).c
        step=np.diff(curve.x)[:-1].reshape((-1,)+(1,)*(co.ndim-2))
        before=co[0,:-1]
        for row in co[1:]:
            before=before*step+row[:-1]
        after=co[-1,1:]
        np.testing.assert_allclose(before,after,rtol=4e-13,atol=3e-8 if curve is timing else 2e-10,
                                   err_msg=f'one-sided derivative {order}')
    return len(curve.x)-2

timing=clock()
assert timing(0,1)>0 and not timing.derivative().roots(extrapolate=False).size
np.testing.assert_allclose(timing(MEETS),m.DATES[:5],rtol=0,atol=1e-6)
curves=[timing,trajectory(),*transfers(),*(vectors(j) for j in range(1,9)),
        chase_track(world,ship),roll_track(),reference_track(world,ship),
        optical_track(world,pivot)]
for i,curve in enumerate(transfers()):
    for order in range(3):
        for j,end in [(i,0),(i+1,-1)]:
            if j==len(MEETS): continue
            x=curve.x[end]
            np.testing.assert_allclose(curve(x,order),encounter(j,x,order),atol=1e-10)
sub=flight(np.arange(0,N-1,1/16))
velocity=np.diff(sub,axis=0)*16
print('flight speed',np.linalg.norm(velocity,axis=1).min(),np.linalg.norm(velocity,axis=1).max())
assert np.linalg.norm(velocity,axis=1).min()*S>.003
assert np.linalg.norm(np.diff(velocity,axis=0)*16,axis=1).max()*S**2<.001
print('C2 joins checked',sum(map(verify_c2,curves)))
