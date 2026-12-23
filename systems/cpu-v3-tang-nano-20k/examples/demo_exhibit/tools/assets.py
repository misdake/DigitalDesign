"""Native RGB565 / RGBA4444 materials, sphere grids and flyby cues.

Planetary maps by Solar System Scope (CC BY 4.0). See README.md.
"""
from pathlib import Path
from math import ceil, atan2, cos, sin, asin, hypot, sqrt, pi, tau
import argparse

import struct
import subprocess

import numpy as np
from native_asset_source import Vertex
from visibility import ExhibitSources, record_table
from mesh_source import PositionEncoding, encode_mesh

ROOT = Path(__file__).resolve().parents[5]
MAPS = ROOT / 'target' / 'solmaps'
import route
import music
import pcm_score
from route import R,SIZE
MUSEUM=True


def sample(name, side, height=None):
    height=height or side
    suffix = '.png' if name.endswith('alpha') else '.jpg'
    path = MAPS / ('2k_' + name + suffix)
    data = subprocess.check_output(['ffmpeg','-v','error','-i',str(path),
        '-vf',f'scale={side}:{height}:flags=lanczos','-pix_fmt','rgba','-f','rawvideo','-'])
    return np.frombuffer(data,dtype=np.uint8).reshape(height,side,4).astype(np.float32)


def surface(assets, name, texels, alpha=False, mips=True):
    # V2 has a fixed 16x16 column-major texture layout. Small levels repeat.
    size=len(texels)
    pixels=np.clip(texels,0,255).astype(np.float32)
    payload=[]
    while True:
        n=len(pixels)
        maximum=np.array([15,15,15,15] if alpha else [31,63,31])
        shifts=np.array([12,8,4,0] if alpha else [11,5,0])
        q=np.rint(pixels[:,:,:len(shifts)]*maximum/255).astype('i4')
        packed=(q<<shifts).sum(axis=2).astype('<u2')
        if n<16:
            packed=np.tile(packed,(16//n,16//n))
        k=max(1,n//16)
        payload.append(packed.reshape(k,16,k,16).transpose(2,0,1,3).tobytes())
        if not mips or n==1:
            break
        pixels=pixels.reshape(n//2,2,n//2,2,-1).mean(axis=(1,3))
    assets.texture(name,b''.join(reversed(payload)),size,
        'Rgba4444' if alpha else 'Rgb565',mipmaps=mips)


# Stack two 2:1 maps on each square page. Both sphere meshes bind the same
# texture, with native trilinear sampling and atlas-cell clamping at every mip.
PAGES = [
    ('TERRAINS',1024,'EARTH','MERCURY'),
    ('CLOUDS',512,'SUN','JUPITER'),
    ('ROCK',256,'MARS','MOON'),
    ('AIRMAPS',256,'VENUS','NEPTUNE'),
    ('GIANTS',256,'SATURN','URANUS'),
]

def sphere(a,name,n,m,radius=1,cell=None):
    verts,faces=[],[]
    for j in range(m+1):
        y=-cos(pi*j/m)
        r=sin(pi*j/m)
        for i in range(n+1):
            theta=tau*(i/n-.5)
            p=(sin(theta)*r,y,cos(theta)*r)
            u,v=1-i/n,1-j/m
            if cell is not None:
                side,row=cell
                # Keep boundaries a half texel inside the atlas cell. The
                # parameterization must be identical at shared mesh vertices.
                u=(.5+u*(side-1))/side
                v=(.5+v*(side/2-1)+row*side/2)/side
            elif name=='DOME' and not MUSEUM:
                v=.25+.5*v
            verts.append(Vertex(tuple(q*radius for q in p),p,(u,v)))
            if i and j:
                b=len(verts)-n-3
                if j>1: faces.append((b,b+1,b+n+1))
                if j<m: faces.append((b+n+1,b+1,b+n+2))
    if name=='DOME': faces=[(i,k,j) for i,j,k in faces]
    a.geometry(name,verts,faces)


def annulus(a,name,lo,hi,plane=False,n=64):
    verts,faces=[],[]
    for i in range(n+1):
        t=tau*i/n
        for j,r in enumerate((lo,hi)):
            x,y=r*cos(t),r*sin(t)
            pos=(x,0,y) if plane else (x,y,0)
            verts.append(Vertex(pos,(0,1,0) if plane else (0,0,1),(.004+.992*j,.004+.992*i/n)))
        if i:
            b=2*i-2
            faces.extend([(b,b+1,b+2),(b+2,b+1,b+3)])
    if plane:
        faces+=list((u,w,v) for u,v,w in faces)
    a.geometry(name,verts,faces)


def cast_shadow(planet,rings):
    # Sun to planet/ring visibility is stationary in Saturn's coordinates.
    source=np.array([.81,.44,.42])
    source/=np.linalg.norm(source)
    h,w=planet.shape[:2]
    v,u=(np.mgrid[:h,:w]+.5)/np.array([h,w])[:,None,None]
    lon=(.5-u)*tau
    y=np.cos(pi*v)
    r=np.sin(pi*v)
    k=-y/source[1]
    radius=np.hypot(r*np.sin(lon)+k*source[0],r*np.cos(lon)+k*source[2])
    opacity=np.interp(radius,np.linspace(1.12,2.32,rings.shape[1]),rings[:,:,3].mean(axis=0)/255,left=0,right=0)
    planet*=1-(.76*opacity*(k>0))[:,:,None]
    n=len(rings)
    v,u=(np.mgrid[:n,:n]+.5)/n
    theta=(v-.004)/.992*tau
    d=1.12+(u-.004)/.992*1.2
    toward=-d*(np.cos(theta)*source[0]+np.sin(theta)*source[2])
    transmission=np.clip((np.sqrt(np.maximum(d*d-toward*toward,0))-.975)/.05,.11,1.)
    rings[:,:,:3]*=np.where(toward>0,transmission,1.)[:,:,None]


def maps(a):
    # Saturn's source is a narrow strip, not an equirectangular map.
    # Integrate across the strip, then generate an angular shadow for each radius.
    profile=sample('saturn_ring_alpha',2048,125).mean(axis=0).reshape(256,8,4).mean(axis=1)
    rings=np.repeat(profile[None,:,:],256,axis=0)
    for label,side,top,bottom in PAGES:
        tiles=[]
        for symbol in (top,bottom):
            h,w=side//2,side
            if symbol=='EARTH':
                land=sample('earth_daymap',w,h)[:,:,:3]
                cloud=sample('earth_clouds',w,h)[:,:,:1]/255
                pixels=(land*[1.06,1.11,1.31]+[2,5,13])*(1-cloud)+cloud*[238,245,255]
            else:
                src='venus_atmosphere' if symbol=='VENUS' else symbol.lower()
                pixels=sample(src,w,h)[:,:,:3]
                pixels*={'SUN':1.18,'MERCURY':1.05,'VENUS':1.16,
                         'MOON':1.15,'MARS':1.15,'JUPITER':1.07,'SATURN':1.15,'URANUS':1.18,
                         'NEPTUNE':1.07}[symbol]
                if symbol=='JUPITER':
                    # Preserve the map's real cloud structure in the RGB565
                    # albedo. Boost the chroma of warm vortices and belts.
                    ochre=np.clip((pixels[:,:,0]-pixels[:,:,2]-18)/62,0,1)
                    pixels+=ochre[:,:,None]*np.array([17.,-23.,-14.])
                if symbol=='SUN':
                    pixels*=np.array([1.14,1.08,.71])
                if symbol=='SATURN' and not MUSEUM:
                    cast_shadow(pixels,rings)
            tiles.append(pixels)
        surface(a,label,np.concatenate(tiles,axis=0))
    rings[:,:,:3]*=np.array([1.7,1.64,1.53])
    rings[:,:,3]=np.clip(rings[:,:,3]*1.1,0,255)
    surface(a,'ICE',rings,True)
    sky=sample('stars_milky_way',512,256)[:,:,:3]
    rng=np.random.default_rng(104)
    sky=sky*[.77,.89,1.18]+[1,2,6]
    for _ in range(1210):
        j,i=rng.integers(1,[255,511])
        sky[j,i]+=rng.uniform(30,230)*np.array([.83,.92,1.])
    surface(a,'SKY',gallery().reshape(256,2,256,2,3).mean(axis=(1,3)) if MUSEUM else np.pad(sky,((128,128),(0,0),(0,0)),mode='edge'),mips=False)
    y,x=np.mgrid[:128,:128]/127
    strand=1+.24*np.cos(y*31*tau)+.14*np.cos(y*77*tau)
    surface(a,'FIRE',np.stack([255+0*x,104+103*np.exp(-x*12),19+71*np.exp(-x*13),
             240*np.exp(-x*5.8)*strand],axis=2),True,False)
    surface(a,'AIR',np.stack([32+77*np.exp(-x*14),120+82*np.exp(-x*14),x*0+255,
            213*np.exp(-x*4.6)],axis=2),True,False)


GOLD = (214, 126, 43)
LIGHT = (255, 218, 138)
DARK = (121, 65, 23)
WOOD = (97, 38, 19)
INK = (23, 47, 66)


def rotate(v, pitch, roll):
    x, y, z = v
    y, z = y*cos(pitch)-z*sin(pitch), y*sin(pitch)+z*cos(pitch)
    return (x*cos(roll)-y*sin(roll), x*sin(roll)+y*cos(roll), z)


class Geometry:
    def __init__(self):
        self.v, self.t = [], []

    def lathe(self, profile, count, pitch=0, roll=0, origin=(0,0,0)):
        last = None
        for j, (r,y,nr,ny,color) in enumerate(profile):
            row = []
            for i in range(count + int(color is None)):
                u = i/count
                a = tau*(u-.5)
                p = rotate((r*sin(a), y, r*cos(a)), pitch, roll)
                n = rotate((nr*sin(a), ny, nr*cos(a)), pitch, roll)
                pos = tuple(p[k]+origin[k] for k in range(3))
                row.append(len(self.v))
                self.v.append(Vertex(pos, n, (u, 1-j/(len(profile)-1)), color))
            if last:
                for i in range(count):
                    k = (i+1) % len(row)
                    if profile[j-1][0] > 0:
                        self.t.append((last[i],last[k],row[i]))
                    if r > 0:
                        self.t.append((row[i],last[k],row[k]))
            last = row

    def sphere(self, x, radius, n, m, color=None):
        self.lathe([(radius*sin(pi*j/m) if j not in (0,m) else 0,
                     -radius*cos(pi*j/m),sin(pi*j/m),-cos(pi*j/m),color)
                    for j in range(m+1)], n, origin=(x,0,0))

    def ring(self, radius, thick, height, segments, pitch, roll):
        self.lathe([(radius+thick,0,1,0,GOLD),(radius,height,0,1,LIGHT),
                    (radius-thick,0,-1,0,DARK),(radius,-height,0,-1,GOLD),
                    (radius+thick,0,1,0,GOLD)],segments,pitch,roll)

    def export(self, dest, name):
        dest.geometry(name,self.v,self.t)
        print(name,len(self.v),'vertices',len(self.t),'triangles')


def zodiac(n=512):
    # Gilt minute ticks, a Roman numeral scale and a guilloche on blue enamel.
    # Four quarter turns stacked vertically, with padding at radial edges.
    row,col=np.mgrid[:n,:n]
    t=((row//(n//4))+((col-1.5)/(n-4)))/4+.5
    r=.265+.735*np.clip((row%(n//4)-2.5)/(n//4-6),0,1)
    im=np.zeros((n,n,3))
    im[:]=(22,54,61)
    im*=np.clip(.72+.27*np.cos(32*r),.4,1.1)[:,:,None]
    def paint(mask, color):
        im[mask]=color
    for edge,width in [(.728,.008),(.758,.004),(.906,.004),(.972,.004),(.989,.01)]:
        paint(abs(r-edge)<width,LIGHT)
    for k,a,w in [(120,.938,.14),(24,.914,.07),(12,.901,.047)]:
        paint((abs(t*k-np.round(t*k))<w)&(r>a)&(r<.97),GOLD if k==120 else LIGHT)
    for s in (-1,1):
        paint(abs(r-.742+s*.012*np.cos(60*t*tau))<.003,LIGHT)
    for i,roman in enumerate(['XII','I','II','III','IV','V','VI','VII','VIII','IX','X','XI']):
        dx=((t-i/12+.5)%1-.5)*tau*.835
        dy=r-.834
        widths=[.027 if c=='I' else .065 for c in roman]
        left=-sum(widths)*.5
        for c,w in zip(roman,widths):
            a=dx-left-w*.5
            stem=abs(a)<.006 if c=='I' else (abs(abs(a)-(.025-.53*dy if c=='V' else abs(dy)*.66))<.006)
            paint((stem&(abs(dy)<.045))|((abs(abs(dy)-.045)<.005)&(abs(a)<w*.5)),(255,221,144))
            left+=w
        paint((abs(abs(dx)-.214)+abs(dy)*.64)<.019,GOLD)
    paper = (r<.726)
    im[paper]=(216,183,124)
    im*=np.clip((r[:,:,None]-.052)*2,.21,1)
    for radius in [.38,.46,.52,.57,.67,.69,.702,.72]:
        paint(abs(r-radius)<.0035,(85,43,23))
    paint((r<.70)&(r>.585)&(abs(t*12-np.round(t*12))<.008),(84,46,25))
    paint((r<.682)&(r>.632)&(abs(t*180-np.round(t*180))<.22),(96,54,32))
    paint((r<.62)&(r>.41)&(abs(t*24-np.round(t*24))<.021),(120,76,34))
    for s in [-1,1]:
        paint(abs(r-.511+s*.048*np.cos(tau*12*t))<.005,(130,75,32))
    grain=np.random.default_rng(85).normal(size=(n,n,1))*3
    return np.clip(im+grain,0,255)


def gear(assets,name,teeth,r):
    g=Geometry()
    # Four profile points per tooth, with a continuous chamfer and dark root.
    n=4*teeth
    for j,(s,z,nr,nz,c) in enumerate([
        (-.046,-.038,1,0,DARK),(-.046,.03,1,0,GOLD),(-.075,.058,.45,.9,LIGHT),
        (-.179,.058,0,1,GOLD),(-.197,.025,-.9,.3,DARK)]):
        for i in range(n):
            a=tau*(i-.5)/n
            x,y=cos(a),sin(a)
            radius=r+s+(.088 if j<3 and i%4<2 else 0)
            g.v.append(Vertex((x*radius,y*radius,z),(nr*x,nr*y,nz),color=c))
            if j:
                b=(j-1)*n+i
                k=(j-1)*n+(i+1)%n
                g.t.extend([(b,k,b+n),(k,k+n,b+n)])
    for i in range(6):
        a=tau*i/6
        off=len(g.v)
        for s,w in [(.10,-.053),(r-.14,-.033),(r-.14,.033),(.10,.053)]:
            g.v.append(Vertex((s*cos(a)-w*sin(a),s*sin(a)+w*cos(a),.025),(0,0,1),color=GOLD if s<.2 else LIGHT))
        g.t.extend([(off,off+1,off+2),(off,off+2,off+3)])
    g.lathe([(.155,-.03,1,0,DARK),(.145,.064,1,.7,GOLD),
             (.107,.091,.4,1,LIGHT),(.073,.09,0,1,DARK),(.07,.116,.5,.85,INK),(0,.14,0,1,GOLD)],12,pitch=pi/2)
    g.export(assets,name)



def gallery():
    # Painted panoramic gallery: diffused daylight, oak bookcases and green baize.
    from scipy.ndimage import gaussian_filter
    n=512
    y,x=(np.mgrid[:n,:n]+.5)/n
    rng=np.random.default_rng(29)
    a=(x*16)%1
    b=(y-.5)*13
    shade=.50+.5*np.cos(tau*x*3)
    im=np.zeros((n,n,3))
    im[:]=(48,30,22)
    h=rng.random((96,220,1))
    books=h[(y*96).astype(int),(x*220).astype(int)]
    im+=(books*np.array([38,33,23]))*(b%1<.87)[:,:,None]
    im[(a<.10)|(b%1>.87)]=(31,18,13)
    im[(a<.017)|(b%1>.985)]=(146,88,41)
    window=((x*16).astype(int)%4<2)&(abs(a-.5)<.38)&(b<.90)&(b>-1.42-np.sqrt(np.clip(1-((a-.5)/.38)**2,0,1))*.73)
    im[window]=(218,198,152)
    im[window&((a%(.25)<.026)|(b%.49<.044))]=(74,60,46)
    im[b>1]=(21,32,29)
    im[b>1.12]=(22,29,24)
    im[b<-2.4]=(52,36,27)
    im*=((.49+.51*shade)[:,:,None])
    im=gaussian_filter(im,(3.8,2.2,0),mode="wrap")
    im+=gaussian_filter(np.where(window,70.,0.),(14,6),mode="wrap")[:,:,None]
    return im*.72

def polar_mesh(assets,name,r,h,inner,bands,copies,n,steps):
    # Angular U and radial V. Duplicate both ends of each arc to avoid
    # interpolation across the atlas seam. The hub hides the singularity.
    g=Geometry()
    for part in range(bands*copies):
        strip=part%bands
        for i in range(steps+1):
            u=i/steps
            angle=tau*(part+u)/(bands*copies)
            for j in range(5):
                s=j/4
                rho=r*(inner+(1-inner)*s)
                tex=((2+(n-4)*u)/n,(strip*n/bands+3+(n/bands-6)*s)/n)
                g.v.append(Vertex((rho*sin(angle),h,rho*cos(angle)),(0,1,0),tex))
                if j and i:
                    k=len(g.v)-1
                    g.t.extend([(k-6,k-5,k-1),(k-1,k-5,k)])
    g.export(assets,name)

def arm_sections(profiles, sides, origin, roll=0):
    """Pack one meshlet per section, with identical grid phase and step at joins."""
    sections=[]
    for profile in profiles:
        g=Geometry()
        g.lathe(profile,sides,origin=origin,roll=roll)
        points=np.rint(np.array([v.position for v in g.v])*65536)
        sections.append((g,points))
    # Q16.16 position -> unsigned 10-bit offsets. Snap around zero so
    # diametrically opposite vertices remain symmetric about the rod axis.
    for shift in range(32):
        grids=[np.rint(points/(1<<shift)) for _,points in sections]
        if all(np.ptp(grid,axis=0).max()<=1023 for grid in grids):
            break
    for (g,_),grid in zip(sections,grids):
        encoding=PositionEncoding(tuple(grid.min(axis=0)*(1<<shift)/65536),shift)
        data,count,offsets=encode_mesh(g.v,g.t,encoding)
        assert count==1
        yield bytes(data[offsets[0][1]:])


def make_case(a):
    case=Geometry()
    # Mahogany plinth, stepped brass edging and stacked coaxial sleeves.
    case.lathe([(8.85,-6.02,1,0,WOOD),(9.01,-5.84,.72,.7,(153,69,27)),
                (8.96,-5.72,1,.3,DARK),(8.88,-5.65,.3,1,LIGHT),
                (8.7,-5.54,1,.1,WOOD),(8.68,-4.56,1,0,(79,26,10)),
                (8.82,-4.49,.9,.4,GOLD),(8.85,-4.37,.8,.6,LIGHT),
                (8.77,-4.28,.15,1,WOOD),(8.51,-4.17,.45,1,GOLD),
                (8.35,-4.12,0,1,LIGHT)],48)
    case.lathe([(2.42,-4.20,1,0,DARK),(2.4,-3.96,.5,1,LIGHT),(2.32,-3.91,0,1,GOLD),
                (1.08,-3.87,.1,1,DARK),(.68,-3.76,1,0,GOLD),(.55,-3.4,1,0,LIGHT),
                (.06,-3.28,1,0,DARK),(.029,-.075,1,0,GOLD)],20)
    case.lathe([(.018,.107,1,0,DARK),(.014,.123,1,0,LIGHT),(0,.139,0,1,LIGHT)],12)
    # A structural pedestal under the plinth, visible looking back from
    # south of the ecliptic after Neptune.
    case.lathe([(5.2,-10.26,1,0,WOOD),(5.15,-9.96,1,0,GOLD),
                (4.75,-9.84,1,0,WOOD),(4.25,-9.5,1,0,WOOD),
                (4.25,-6.55,1,0,WOOD),(4.7,-6.38,1,0,LIGHT),
                (5.25,-6.24,1,0,WOOD),(5.6,-5.95,1,0,WOOD),
                (8.86,-5.98,0,-1,DARK)],48)
    case.export(a,'CASE')
    polar_mesh(a,'FACE',8.4,-4.13,.265,4,1,512,24)
    polar_mesh(a,'TABLE',28,-10.2,.12,1,12,128,8)
    surface(a,'CALENDAR',zodiac())
    v,u=np.mgrid[:128,:128]
    radius=.333+.667*np.clip((v-2.5)/122,0,1)
    arc=(u-1.5)/124
    table=np.clip(.90-.64*radius**2-.44*np.exp(-((radius-.345)/.07)**2),.12,1)
    felt=table[:,:,None]*[25,71,62]+np.random.default_rng(19).normal(size=(128,128,1))*1.6
    felt[abs(radius-.82)<.0035]=[169,115,62]
    felt[abs(radius-.842)<.0035]=[115,82,48]
    felt[(abs(arc*6-np.round(arc*6))<.055)&(radius>.82)&(radius<.84)]=[143,103,58]
    surface(a,'FELT',felt)
    gear(a,'GEAR',14,1.04)
    gear(a,'WHEEL',10,.743)
    for i,r in enumerate(R[1:]):
        # The planet is the local origin. A long radial link must not set
        # the quantization step of its narrow upright or its central collar.
        s=[.09,.105,.118,.145,.45,.36,.28,.28][i]
        h=-.21-i*.42
        # Keep the horizontal step at most 1/256 and the post at most
        # 1/512. Leave room for the end fittings inside the 10-bit extent.
        cuts=ceil(r/3.95)
        shaft=[((.084-.008*t)*s,(r-.12*s)*t,1,0,
                tuple(round(a+(b-a)*t) for a,b in zip(DARK,GOLD)))
               for t in np.linspace(0,1,cuts+1)]
        links=[shaft[j:j+2] for j in range(cuts)]
        links[-1].append((.097*s,r,1,0,LIGHT))
        sections=list(arm_sections(links,8,(-r,h,0),-pi/2))
        k=-SIZE[i+1]*.77
        post=[(.09*s,h-.13*s,1,0,DARK),(.142*s,h-.04*s,1,0,LIGHT),
              (.138*s,h+.10*s,.7,.6,GOLD),(.052*s,h+.22*s,1,0,DARK),
              (.051*s,k-.15*s,1,0,LIGHT),(.108*s,k-.09*s,1,0,GOLD),(.09*s,k,1,0,LIGHT)]
        if k-h>1.95:
            middle=(.0515*s,(h+k)/2,1,0,tuple((a+b)//2 for a,b in zip(DARK,LIGHT)))
            posts=[post[:4]+[middle],[middle]+post[4:]]
        else:
            posts=[post]
        sections.extend(arm_sections(posts,8,(0,0,0)))
        collar=[(.038,h-.047,1,0,DARK),(.054,h-.029,.7,.7,LIGHT),
                (.054,h+.033,1,0,GOLD),(.039,h+.045,.32,1,DARK)]
        sections.extend(arm_sections([collar],12,(-r,0,0)))
        payload,count,pointers=record_table(sections)
        a.mesh('ARM'+str(i+1),payload,0,count,pointers)
    g=Geometry()
    g.lathe([(.002,0,1,0,GOLD),(.002,.066,1,0,LIGHT)],8,roll=-pi/2)
    g.export(a,'MOONARM')

def paths(a):
    g=Geometry()
    for r in R[1:]:
        off=len(g.v)
        for i in range(64):
            t=tau*i/64
            for d in (-.092,.092):
                g.v.append(Vertex(((r+d)*cos(t),0,(r+d)*sin(t)),color=(62,85,107)))
            j=off+2*i
            k=off+2*((i+1)%64)
            g.t.extend([(j,k,j+1),(k,k+1,j+1)])
    g.export(a,'TRACKS')

def build(output):
    a=ExhibitSources(output)
    maps(a)
    import hud
    hud.build(a)
    for label,side,top,bottom in PAGES:
        for row,name in enumerate((top,bottom)):
            radius=SIZE['SUN MERCURY VENUS EARTH MARS JUPITER SATURN URANUS NEPTUNE MOON'.split().index(name)]
            sphere(a,name+'HI',32,20,radius,(side,row))
            # Match mean projected area across the two inscribed meshes.
            # sqrt(surface_area(32,20)/surface_area(16,10)) for a unit sphere.
            sphere(a,name+'LO',16,10,radius*1.009532345,(side,row))
    sphere(a,'DOME',24,14,42)
    annulus(a,'RINGS',1.12*SIZE[6],2.32*SIZE[6],True,72)
    annulus(a,'CORONA',.975,1.66,n=48)
    annulus(a,'LIMB',.983,1.076,n=48)
    cues,optics=route.tables()
    axes,heights=route.body_tables()
    a.bytes('AXES',axes)
    a.bytes('HEIGHTS',heights)
    a.bytes('CUES',cues)
    a.bytes('OPTICS',optics)
    a.bytes('CHASEUP',route.chase_up())
    model=np.load(route.PROBE)
    p=model["p"]*[1,1,1]-[0,.72,0]
    # Local +Y is the dish axis. The scan platform has a separate transform.
    rot=np.diag([-1.,1.,-1.])
    vertices=[Vertex(tuple(v),tuple(n),color=tuple(map(int,c))) for v,n,c in zip(p@rot*route.SC,model["n"]@rot,model["c"])]
    faces=[tuple(map(int,t)) for t in model["t"] if np.min(model["p"][t,2])> -3.05]
    # Separate rear shell normals along the common rim. The Earth-facing
    # attitude exposes the underside of the dish to the follow camera.
    remap={}
    for i,face in enumerate(faces):
        a0,b0,c0=p[list(face)]
        x,y,z=(a0+b0+c0)/3
        normal=np.cross(b0-a0,c0-a0)
        if normal[1]>=-.55*np.linalg.norm(normal):continue
        if not (-.105<y-.19*(x*x+z*z)<.038 and x*x+z*z>.25):continue
        idx=[]
        for k in face:
            if k not in remap:
                vx,vy,vz=p[k]
                nn=route.m.unit([.38*vx,-1.,.38*vz])
                remap[k]=len(vertices)
                vertices.append(Vertex(tuple(p[k]@rot*route.SC),tuple(nn@rot),color=(188,186,178)))
            idx.append(remap[k])
        faces[i]=tuple(idx)
    # Give the thin framework a continuous core at 400 x 240.
    def spar(a,b,r,col):
        a,b=np.array(a),np.array(b)
        axis=route.m.unit(b-a)
        left=route.m.unit(np.cross(axis,[1.,0,0]))
        right=np.cross(axis,left)
        start=len(vertices)
        for j in range(6):
            normal=left*cos(j*pi/3)+right*sin(j*pi/3)
            for endpoint in (a,b):
                x=(endpoint+normal*r-[0,.72,0])@rot*route.SC
                vertices.append(Vertex(tuple(x),tuple(normal@rot),color=col))
            u=start+2*j
            v=start+(2*j+2)%12
            faces.extend([(u,v,u+1),(u+1,v,v+1)])
    spar([0,.33,.97],[0,8.91,12.52],.065,(172,157,126))
    spar([0,.16,.78],[0,-.12,3.90],.062,(216,180,113))
    spar([0,.22,-.76],[0,.36,-3.24],.057,(201,185,147))
    a.geometry("PROBE",vertices,faces)
    # Articulated imaging platform. The longer barrel is the +Z boresight.
    g=Geometry()
    s=route.SC
    g.sphere(0,.395*s,10,6,(98,88,70))
    for offset,r,length in [(0,.266,1.18),(.463,.161,.85)]:
        g.lathe([(s*r,-.29*s,1,0,DARK),(s*r,.33*s,1,0,GOLD),
                 (s*r*.91,.4*s,1,0,INK),(s*r*.91,s*(length-.13),1,0,INK),
                 (s*r,s*(length-.12),1,0,LIGHT),(s*r,s*length,1,0,GOLD),
                 (s*r*.76,s*length,0,1,DARK),(s*r*.68,s*(length-.05),0,1,(24,72,92)),
                 (0,s*(length-.02),0,1,(65,147,169))],12,pitch=pi/2,origin=(offset*s,0,0))
    g.export(a,'SCANNER')
    make_case(a)
    a.finish()
    a.write_manifest('flight_assets.rs',sources=[__file__,music.__file__,pcm_score.__file__,route.__file__,route.HERE/'ephemeris'/'frames.npz',route.PROBE,*(route.HERE/"ephemeris").glob("*.csv"),route.m.__file__,*route.m.DATA.glob("*.csv"),*MAPS.glob('2k_*.*')],
                     extra=music.bake(a)+f'pub const EXHIBIT:u16={int(MUSEUM)};\\n'.replace('\\n',chr(10)))


if __name__=='__main__':
    parser=argparse.ArgumentParser()
    parser.add_argument('--output',type=Path,required=True)
    build(parser.parse_args().output)
