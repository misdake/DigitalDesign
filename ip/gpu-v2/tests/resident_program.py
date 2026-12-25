"""Drive a generated system GPU through the real synchronous vertex front end."""
import argparse
import os
from pathlib import Path
import struct
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src/frontend/vliw/vertex"))
import resident_program
import control64

TB = r"""
`timescale 1ns/1ps
module test;
reg clk=0,reset=1,ce=1,start=0,clear=0,world=0;
reg program_we=0,dma_we=0,ready=1;
reg[6:0] count=1;
reg[6:0] entry=0;
reg[8:0] cfg_base=128;
reg[9:0] addr;
reg[63:0] data;
wire busy,done,emit;
wire[35:0] value;
wire[6:0] published;
wire[2:0] error;
reg[63:0] rom[0:511];
integer i,j,ticks,edges,light,stores,paired_writes;
GSR GSR(.GSRI(1'b1));
shared_frontend #(.SP_COMPACT(1),.RESULT_COMPACT(1),.BOUNDS_CULL(1),.WORLD_PREPARE(1)) dut(
.clk(clk),.reset(reset),.ce(ce),.mesh_color(32'hffffffff),.start_v(start),.start_t(1'b0),
.meshlet_reset(clear),.vertex_count(count),.vertex_base(10'd0),.config_base(cfg_base),
.world_transform(world),.uniform_base(6'd20),
.triangle_descriptor(32'd0),.cull_negative(1'b0),.program_we(program_we),.draw_entry(entry),
.dma_addr(addr),.dma_data(data),.dma_we(dma_we),.output_ready(ready),.packet_ready(1'b1),
.word_ready(1'b1),.busy(busy),.done_v(done),.error(error),.published_vertices(published),
.emit_valid(emit),.emit_data(value),.source_re(1'b0),.source_addr(10'd0));
always #5 clk=~clk;
task tick;begin @(posedge clk);#1;end endtask
task write(input integer a,input[63:0] d);begin
 addr=a;data=d;dma_we=1;tick;dma_we=0;
end endtask
task run(input integer id,input integer n,input integer e,input integer flags);begin
 count=n;entry=e;world=flags[0];
 clear=1;tick;clear=0;start=1;tick;start=0;ticks=0;edges=0;stores=0;light=0;
 // Stress the opposite page's DMA write port during indexed reads.
 dma_we=flags[3];paired_writes=0;
 while(!done && ticks<5000)begin
  ticks=ticks+1;ce=ticks%7!=2;ready=ticks%5!=3;
  if(flags[4])dma_we=edges==6&&ticks<12;
  #1;
  if(dut.step)begin
   edges=edges+1;
   if(dut.sp.re && dut.sp.work_we)paired_writes=paired_writes+1;
   if(emit)$display("E %0d %h",id,value);
   if(dut.store_write)stores=stores+1;
   if(dut.prepared_light_we)light=light+1;
  end
  tick;
 end
 if(flags[3] && paired_writes!=1)$fatal(1,"missing paired right read/work write");
 if(done!==1||error!==0)$fatal(1,"vertex timeout/error");
 $display("D %0d %0d %0d %0d %0d",id,edges,published,stores,light);
 dma_we=0;ce=1;ready=1;tick;
end endtask
initial begin
 tick;tick;reset=0;
 $readmemh("program.hex",rom);
 @CASES@
 $finish;
end
endmodule
"""


def check_indexed_encoding():
    flag = control64.INDEXED_READ

    def reject(fn, *args):
        try:
            fn(*args)
        except ValueError:
            return
        raise AssertionError(f'accepted conflicting instruction: {args}')

    for conflict in (dict(write='I1',literal=1,address=2),dict(write='I1',literal=-1,unpack=1),
                     dict(compare=0,store='L'),dict(compare=1,unpack=1),dict(compare=3)):
        reject(lambda: resident_program.vertex(192,**conflict))
    for value in (-1025, 1024):
        reject(control64.immediate, value)
    for value in range(-1024, 1024):
        for pc in (0, 128):
            w = control64.pack(pc, control64.immediate(value, triangle=pc == 128))
            raw = ((w >> 43 & 15) | (w >> 55 & 15) << 4 |
                   (w >> 15 & 3) << 8 | (w >> 51 & 1) << 10)
            assert (raw ^ 1024) - 1024 == value
    for pc in (128, 191):
        reject(resident_program.vertex, pc, resident_program.INDEXED)
        assert control64.pack(pc, flag | 15) == flag | 15
    for pc in (0, 127, 192, 255, 256, 447, 448, 511):
        reject(control64.pack, pc, flag)
        reject(control64.pack, pc, flag | 12 | control64.WORK_READ)
        for op in (3 | control64.WORK_READ, 3 | control64.WORK_WRITE,
                   12 | control64.WORK_WRITE, 15 | control64.WORK_WRITE):
            assert control64.pack(pc, flag | op) == flag | op


def cases(reuse, short_unlit=False):
    lines, results = [], []

    def load(at, values):
        for j in range(0, len(values), 2):
            v = (values[j] & 0xffffffff) | ((values[j+1] & 0xffffffff) << 32)
            lines.append(f"write({at+j//2},64'h{v:016x});")

    def run(n, entry, flags, cycles, values, writes=0, lights=0):
        lines.append(f"run({len(results)},{n},{entry},{flags});")
        results.append((cycles, len(values)//5, writes, lights, values))

    def upload(program):
        lines.append("program_we=1;")
        for pc,word in program:
            lines.append(f"addr={pc};data=64'h{control64.pack(pc,word):016x};tick;")
        lines.append("program_we=0;addr=128;")

    one = 65536
    identity = [one if i in (0,5,10,12,16,20,21) else 0 for i in range(32)]
    load(320, identity)
    load(256, [0,0,-257*one,3])
    load(0, [0,0,1,0])
    # Z is outside signed25. Neither image may reject the meshlet.
    run(1,0,0,71,[0,0,-257*one,0,1])
    lines.append("for(i=0;i<512;i=i+1)begin program_we=1;addr=i;data=rom[i];tick;end program_we=0;")
    run(1,0,0,71,[0,0,-257*one,0,1])
    for n in [1,2,3,63,64]:
        pos, words = [], []
        for j in range(n):
            words += [j | (j+1)<<10 | (j+2)<<20,1 | 2<<10 | 3<<20,0x20001+j]
            pos += [-100+8*j,8*(j+1),one+8*(j+2),0,0x20001+j]
        load(0, words+[0]*(4-n%2))
        load(256, [-100,0,one,3])
        lit = pos.copy()
        lit[3::5] = [2 | 4<<12 | 6<<24]*n
        run(n,0,0,50+21*n,lit)
        run(n,51,0,48+12*n,pos)
    for x,z,edges in [(0,-one,16),(-4*one,one,27),(4*one,one,38)]:
        load(256,[x,0,z,3])
        run(1,51,0,edges,[])

    world = [one if i in (0,5,10,12,16,20,24) else 0 for i in range(32)]
    world[3] = -250
    view = identity.copy()
    view[3] = 330
    view[22] = view[31] = one
    load(320, world)
    load(368, view)
    load(256,[0,0,one,3])
    load(0,[0,0,1,0,0,0])
    for entry,flags,cycles in [(0,1,71),(51,1,60),(52,1,35)]:
        values = [80,0,one,0,1]
        if short_unlit and entry == 51:
            run(1, entry, flags, cycles+57, values, 13)
        else:
            run(1,entry,flags,cycles+97,values,24,2)
        if reuse:
            run(1,entry|64,flags,cycles+1,values)

    if short_unlit:
        # Cross terms catch accidental use of the *next* XYZ during lookahead.
        world[1], world[6], world[8] = -one, one, one
        load(320, world)
        for n in (1, 2, 5, 40, 60):
            inputs, values = [], []
            for j in range(n):
                x, y, z, attr = -100-j*37, 43*j, one+j, 0xf0120000+j
                inputs += [x, y, z, attr]
                values += [x-y+80, y+z, z+x, 0, attr]
            load(0, inputs+[31, 32, 33, 34])
            run(n, 53, 1, 57+12+12*n, values, 13)
            if reuse:
                run(n, 53|64, 1, 1+12+12*n, values)

    world[1] = world[6] = world[8] = 0
    load(320, world)
    view[22], view[23], view[30] = 2*one, -one, 3*one
    load(368,view)
    load(256,[0,0,one,3])
    load(0,[0,3 << 20,7,0,2 | (1023 << 10),8])
    run(2,52,1,97+63,[80+768,-384,one+1152,0,7,336,-128,one,0,8],24,2)

    for kind in ('trail', 'smoke', 'ray'):
        smoke = kind == 'smoke'
        if kind == 'ray':
            scale,left,top,dx,dy,du,dv = one,one,-2*one,-2*one,2*one,3840,3840<<16
        elif smoke:
            scale,left,top,dx,dy,du,dv = 4096,-4096,4096,8192,-8192,3840,3840<<16
        else:
            scale,left,top,dx,dy,du,dv = one,-61375,59329,122752,-120704,60415,-402718720
        params = [-scale,left,top,dx,dy,-dx,-top,-dy,du,dv]
        load(320,[0,one]+[x for a in params for x in (a,a)]+[0xffffffff,0,-du,-du]+[0]*6)
        for n in ((12,) if kind == "ray" else (1,2,5,16)):
            inputs, values = [], []
            for j in range(n):
                k = (16*one-1303 if smoke else one)
                w,h,x,y,c,s,z = 312+j,256,-1200+j*40,230,60000,-26357,one+j
                uv = 0x00800080+j*4096 if smoke else 0x0e000a00
                size = one if kind == 'ray' else 8*k
                inputs += [size,k,w,x,h,y,c,s,uv,z]
                w,h,x,y = w*size>>16,h*size>>16,x*k>>16,y*k>>16
                cw,sw,ch,sh = w*c>>16,w*s>>16,h*c>>16,h*s>>16
                for a,b,t in [(left,top,uv),(left+dx,top,uv+du),
                              (left+dx,top+dy,uv+du+dv),(left,top+dy,uv+dv)]:
                    values += [(-x*scale+cw*a+sh*b)>>16,(-y*scale-ch*b+sw*a)>>16,z,0,t]
            load(0,inputs+[0]*10)
            run(n,54,0,20+24*n,values)
    # The issued read uses the old address while ADDR.lo replaces it.
    v, idx = resident_program.vertex, resident_program.INDEXED
    program = [
        v(0, 'u0', 'u1'), v(1, unpack=3), v(2, write='U0', swap=1, unpack=3),
        v(3, write='U3'), v(4, address=3, high=True), v(5, idx, idx, address=3), v(6, unpack=3),
        v(7, swap=1, unpack=3, write='U1'), v(8, write='U2'),
        v(9, pack=1), v(10, pack=2, emit=1), v(11, pack=0, emit=1),
        (12, (1 << 38) | (2 << 35)),  # Emit Z and pack a zero normal.
        v(13, pack=1, emit=2), v(14, emit=1, flow=4),
    ]
    # The independent work write must not steal the indexed right operand.
    pc, word = program[5]
    program[5] = (pc, word | control64.WORK_WRITE)
    lines.append("program_we=1;")
    for pc, word in program:
        lines.append(f"addr={pc};data=64'h{control64.pack(pc, word):016x};tick;")
    lines.append("program_we=0;")
    for slot in (0, 1):
        lines.append(f"cfg_base={129+2*slot};")
        # Exercise both mesh pages and the entire private-data boundary.
        # Row 384 used to select work RAM on R. Neither bank may alias it.
        for row in (0, 127, 128, 135, 255, 264, 319, 383, 384, 447, 448, 463):
            physical = slot*128 + (row & 127) if row < 256 else row
            lo = 0x12340000 + physical
            hi = lo ^ 0xffffffff
            load(320, [1, (row << 16) | 0x1234])
            load(physical, [lo, hi])
            lines.append(f"addr={(1-slot)*128+(row & 127)};data=64'hbad;")
            run(1, 32, 8, len(program), [lo, hi, 1, 0, lo])
    # Store two distinct results to opposite banks. Force DMA to win the
    # first store, then check the complete row via the normal read ports.
    lines.append("cfg_base=129;")
    load(320, [one, 384-15, 0x1535, -13])
    program = [
        v(0, 'u0', 'u1'), v(1, unpack=3), v(2, write="U0", swap=1, unpack=3),
        v(3, "u2", "u3", write="U1"), v(4, address=1, offset=15, mac=0, swap=1),
        v(5, mac=0, acc=1), v(6, store="L", acc=1), v(7, store="R"),
        v(8, idx, idx), v(9, unpack=3), v(10, swap=1, unpack=3, write="U1"),
        v(11, write="U2"), *[v(12+j, pack=r, emit=e) for j,(r,e) in enumerate(
            [(1,0),(2,1),(0,1)])], (15, (1<<38)|(2<<35)),
        v(16,pack=1,emit=2), v(17,emit=1,flow=4)]
    upload(program)
    run(1,32,16,len(program),[0x1535,-13,one,0x400,0x1535],2)
    # Three full-range literals, including a negative operand, on a former M page.
    # Issue the first uniform read in parallel. RF4 supplies zero for the normal.
    for values in [(-1024,-399,512), (1023,-239,0)]:
        program = [v(192,'u0',write='I1',literal=values[0]),
                   v(193,write='I2',literal=values[1]),
                   v(194,write='I3',literal=values[2],pack=1),
                   v(195,write='I4',literal=0,pack=2,emit=1),
                   v(196,pack=3,emit=1), (197,(1<<38)|(2<<35)|(4<<25)),
                   v(198,pack=1,emit=2), v(199,emit=1,flow=4)]
        upload(program)
        run(1,44,0,len(program),[*values,0,values[0] & 0xffffffff])
    # Compare the old ACC. Select either branch direction independently of the entry page.
    for sign in (-1, 0, 1):
        program = [v(192,'u0',write='I1',literal=sign),
                   v(193,mac=1,swap=1),v(194,acc=1),
                   v(195),v(196,compare=0,target=198),
                   v(197),v(198,flow=4)]
        upload(program)
        run(1,44,0,len(program)-int(sign<=0),[])
    # Exact side-plane thresholds and both sides of the boundary.
    # The product of the adjacent integers (65535,65537) is 2**32 - 1.
    for sign,selector in [(-1,1),(1,2)]:
        for a,b in [(one-1,one+1),(one,one),(one,one+1)]:
            load(320,[sign*a,b])
            program = [v(192,'u0','u1'),v(193,unpack=3),v(194,write='U1'),
                       v(195,mac=1),v(196,acc=1),v(197,compare=selector,target=199),
                       v(198),v(199,flow=4)]
            upload(program)
            run(1,44,0,len(program)-int(a*b>one*one),[])
    return "\n".join(lines),results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("gpu", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--reuse", action="store_true")
    parser.add_argument("--tail", action="store_true")
    parser.add_argument("--shared", action="store_true")
    args = parser.parse_args()
    check_indexed_encoding()
    out = args.output
    out.mkdir(parents=True, exist_ok=True)
    lines, expected = cases(args.reuse, args.shared and args.tail)
    (out/"test.v").write_text(TB.replace("@CASES@",lines))
    data = resident_program.image(shared=args.shared, tail=args.tail)
    signature = 0
    for half in struct.unpack("<2048H",data):
        signature = (signature * 0x100000001b3 ^ half) & 0xffffffffffffffff
    assert f"0x{signature:016x}" in (Path(__file__).resolve().parents[1]/"src/system/functional.rs").read_text()
    (out/"program.hex").write_text("".join(f"{w:016x}\n" for w in struct.unpack("<512Q",data)))
    model = Path(os.environ["GOWIN_HOME"])/"IDE/simlib/gw2a/prim_sim.v"
    subprocess.run([os.environ["IVERILOG_EXE"],"-g2012","-s","test","-o","run",args.gpu.resolve(),model,"test.v"],
                   cwd=out,check=True,timeout=90)
    log = subprocess.run([os.environ["VVP_EXE"],"run"],cwd=out,check=True,timeout=60,
                         stdout=subprocess.PIPE,text=True).stdout
    (out/"result.log").write_text(log)
    values = []
    seen = 0
    for line in log.splitlines():
        if line.startswith("E "):
            values.append(int(line.split()[2],16))
        if line.startswith("D "):
            idx,cycles,n,stores,lights = map(int,line.split()[1:])
            ref = expected[idx]
            assert (cycles,n,stores,lights) == ref[:4], (line,ref[:4])
            for k,(got,want) in enumerate(zip(values,ref[4],strict=True)):
                assert got == want & (0xfffffffff if k%5 == 3 else 0xffffffff), (idx,k,hex(got),hex(want & 0xffffffff))
            values.clear()
            seen += 1
    assert seen == len(expected)
    print(f"PASS {seen} native GP runs including stalls and both input parities")


if __name__ == "__main__":
    main()
