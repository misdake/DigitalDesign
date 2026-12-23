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
reg clk=0,reset=1,ce=1,start=0,clear=0,world=0,bb=0,vertical=0;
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
.world_transform(world),.billboard_vertical(vertical),.vertex_billboard(bb),.uniform_base(6'd20),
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
 count=n;entry=e;world=flags[0];bb=flags[1];vertical=flags[2];
 clear=1;tick;clear=0;start=1;tick;start=0;ticks=0;edges=0;stores=0;light=0;
 // Stress the opposite page's DMA write port during indexed reads.
 dma_we=flags[3];paired_writes=0;
 while(!done && ticks<5000)begin
  ticks=ticks+1;ce=ticks%7!=2;ready=ticks%5!=3;#1;
  if(dut.step)begin
   edges=edges+1;
   if(dut.sp.re && dut.sp.work_we)paired_writes=paired_writes+1;
   if(emit)$display("E %0d %h",id,value);
   if(dut.matrix_write)stores=stores+1;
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

    for pc in (128, 191, 192, 255, 448, 511):
        reject(resident_program.vertex, pc, resident_program.INDEXED)
        if pc < 192:  # The triangle overlay is independent.
            assert control64.pack(pc, flag | 15) == flag | 15
        else:
            assert control64.pack(pc, flag) == flag
            reject(control64.pack, pc, flag | 3)
            reject(control64.pack, pc, flag | 12)
    for pc in (0, 127, 256, 447):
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

    one = 65536
    identity = [one if i in (0,5,10,12,16,20,21) else 0 for i in range(32)]
    load(320, identity)
    load(256, [0,0,-257*one,3])
    load(0, [0,0,1,0])
    run(1,0,0,27,[])  # Legacy Z range check accidentally reads X.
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
    for entry,flags,cycles in [(0,1,71),(51,1,60),(0,3,36),(0,7,36)]:
        values = [80,0,one,0,1]
        if short_unlit and entry == 51:
            run(1, entry, flags, cycles+57, values, 13)
        else:
            run(1,entry,flags,cycles+(64 if flags&2 else 97),values,
                19 if flags&2 else 24,0 if flags&2 else 2)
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
    # Patch only the test program. Load 1 and a Q16.16 address, then
    # double ACC on the same edge that samples its previous index.
    v, idx = resident_program.vertex, resident_program.INDEXED
    program = [
        v(0, 'u0', 'u1'), v(1, unpack=3), v(2, write='U0'), v(3, mac=0),
        v(4, mac=0, acc=1), v(5, idx, idx, acc=2), v(6, unpack=3),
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
