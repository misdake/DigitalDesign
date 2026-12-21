"""Generate a packed native UI row per animation sample; no text rasterization at runtime."""
from datetime import datetime, timezone
from pathlib import Path
import numpy as np
import route

def format_rate(rate):
    if rate >= 999500:
        return f'{rate/1e6:.2f}M'
    if rate >= 100000:
        return f'{rate/1000:.0f}k'
    return f'{rate:,.0f}'

def readings():
    t=route.clock()(route.F)
    rates=route.clock()(route.F,1)*route.FPS
    positions=route.orbit(t)
    names=['EARTH','JUPITER','SATURN','URANUS','NEPTUNE']
    distance=[np.linalg.norm(positions-route.vectors(j)(t),axis=1) for j in route.EVENTS]
    for i,stamp in enumerate(t):
        date=datetime.fromtimestamp(stamp,timezone.utc).strftime('%Y-%m-%d')
        rate='x'+format_rate(rates[i])
        for j,(frame,width) in enumerate(zip(route.MEETS,route.HALF)):
            if i<frame-width:
                info=f'TO {names[j]}'
                break
            if i<=frame+width:
                info=f'{names[j]}  {distance[j][i]:7,.0f} km'
                break
        else:
            info=f'OUTBOUND  {np.linalg.norm(positions[i])/route.m.AU:.2f} AU'
        yield date,rate,info

# Native UI pixels are RGB555 with a one-bit coverage mask. Bake the
# bezel into the same cells as the type, including blanks and PAUSED.
LEFT, RIGHT, DIVIDER, SPACER = 16, 17, 18, 19
ICONS = ['EARTH', 'JUPITER', 'SATURN', 'URANUS', 'NEPTUNE', 'OUTBOUND']

def plate(x, y):
    if y in (0, 15):
        return 0x071115
    if y == 1:
        return 0xb59058
    if y == 14:
        return 0x70583a
    if y == 2:
        return 0x294450
    return 0x152d38 if y < 8 else 0x10232d

def cap(x, y):
    inset = max(0, 4 - min(y, 15-y))
    edge = x - 3 - inset
    if edge < 0:
        return None
    if edge == 0:
        return 0x071115
    if edge == 1:
        return 0xdcb171 if y < 8 else 0x987044
    return plate(x,y)

def icon(name, x, y):
    dx, dy = x-7.5, y-7.5
    radius = 4.4 if name == 'SATURN' else 5.6
    d = (dx*dx + dy*dy)**.5
    if name == 'SATURN':
        ring = (dx/7.6)**2 + ((dy+.32*dx)/2.3)**2
        if .52 <= ring <= 1.33 and (dy+.32*dx>0 or d>radius):
            return 0xffdd9b
    if d > radius:
        return plate(x,y)
    if name == 'EARTH':
        color = 0x639feb
        if (x,y) in ((6,3),(7,3),(4,4),(5,4),(6,4),(7,4),(8,4),(4,5),(5,5),
                     (6,5),(5,6),(6,6),(7,7),(8,7),(8,8),(9,8),(10,8),(8,9),(9,9),(8,10),(8,11)):
            color = 0x7dd595
    elif name == 'JUPITER':
        color = 0xe39c68 if y in (4,6,7,10,12) else 0xffdbac
        if y==9 and x in (9,10,11):
            color=0xa84d2f
    elif name == 'SATURN':
        color = 0xffdb96
    elif name == 'URANUS':
        color = 0x8ce2e0
    elif name == 'NEPTUNE':
        color = 0x6996ff
    else:
        color = 0xffbe53 if d>4 else 0xffdf7a
    light = min(1.25,1.03-.04*dx-.04*dy)
    return sum(min(255,round(((color>>k)&255)*light))<<k for k in (16,8,0))

def instrument_font(base):
    font=bytearray(224*256)
    def tile(code, pixel):
        for y in range(16):
            for x in range(8):
                c=pixel(x,y)
                if c is None:
                    continue
                word=((c>>8)&0xf800)|((c>>5)&0x07c0)|((c>>2)&0x003e)|1
                offset=code*256+(y*8+(x^((y&1)*2)))*2
                font[offset:offset+2]=word.to_bytes(2,'little')
    for code,bitmap in base.items():
        for shift,ink in [(0,0xfff6da),(96,0xffc663)]:
            tile(code+shift, lambda x,y:ink if bitmap[y]&(128>>x) else plate(x,y))
    tile(LEFT,cap)
    tile(RIGHT,lambda x,y:cap(7-x,y))
    tile(DIVIDER,lambda x,y:0xb89862 if 3<=y<=12 and x==7-(y-3)//3 else plate(x,y))
    tile(SPACER,lambda x,y:0x496267 if 4<=y<=11 and x==3 else plate(x,y))
    for i,name in enumerate(ICONS):
        for side in (0,1):
            tile(2*i+side,lambda x,y:icon(name,x+8*side,y))
    return font

def build(assets):
    import ui_font
    base=ui_font.load_rows()
    assets.atlas('HUD_ATLAS',instrument_font(base))
    assets.sources.update(ui_font.SOURCES)
    assets.sources.add(Path(__file__).resolve())
    payload=bytearray()
    for date,rate,info in readings():
        symbol=2*next(i for i,name in enumerate(ICONS) if name in info)
        target=49-len(info)
        assert target>=30 and len(rate)<=8
        line=bytearray([255]*50)
        line[:22]=bytes([LEFT])+date.encode('ascii')+bytes([DIVIDER,32])+bytes(
            ord(ch)+96 for ch in rate.ljust(8))+bytes([RIGHT])
        line[target-4:]=bytes([LEFT,symbol,symbol+1,SPACER])+info.encode('ascii')+bytes([RIGHT])
        assert len(line)==50
        payload.extend(line)
    assert len(payload)==route.N*50 and len(payload)//2<65536
    assets.bytes('HUD_ROWS',payload)
