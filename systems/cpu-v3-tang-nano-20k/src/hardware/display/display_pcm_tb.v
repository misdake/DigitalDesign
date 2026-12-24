// Check actual device pins and all 4*256 SDRAM burst addresses per page.
// Bypass only HDMI PHY and the pixel consumer. Simulate release after each quartet.
module tb;
reg clk=0,reset=1,ready=0,valid=0,last=0,wr=0,err=0;
reg [3:0] ch=7;reg[15:0] data=0;
wire req;wire[21:0] addr;wire[15:0] status;
FramebufferHdmiPcm dut(.clk(clk),.reset(reset),.pixel_clock(1'b0),.serial_clock(1'b0),.video_locked(1'b0),
.boot_enable(1'b1),.boot_failed(1'b0),.memory_request_ready(ready),.memory_data_valid(valid),
.memory_read_data(64'd0),.memory_last(last),.memory_error(err),.device_index(3'd3),.device_channel(ch),
.device_read_enable(1'b1),.device_write_enable(wr),.device_write_data(data),
.memory_request_valid(req),.memory_address(addr),.device_read_data(status));
always #5 clk=!clk;
task step;begin @(negedge clk);end endtask
task send(input[3:0] c,input[15:0] d);begin ch=c;wr=1;data=d;step;ch=7;wr=0;#1;end endtask
integer b,v,i,j,pass,pg;
task init_pages(input integer region);
begin
 for(i=0;i<4;i=i+1)send(6,(i<<10)|(region<<3)|i);

 send(7,1);
end
endtask
reg[21:0] expect_addr;
initial begin
 repeat(3)step;reset=0;
 init_pages(63);
 for(pass=0;pass<6;pass=pass+1)begin
   case(pass)
   0,1:pg=504;2,3:pg=1023;4:pg=0;default:pg=40;
   endcase
   for(b=0;b<256;b=b+1)begin
     for(v=0;v<4;v=v+1)begin
       while(!req)step;
       expect_addr=(504+v)<<12;
       if(v==0)expect_addr=pg<<12;
       if(v==1 && pass>=1)expect_addr=(pass==1?101:80)<<12;
       if(v==2 && pass>=2)expect_addr=(pass==2?102:620)<<12;
       if(v==3 && pass>=2)expect_addr=(pass==2?103:0)<<12;
       expect_addr=expect_addr|(b<<4);
       if(b==13 && v==1 && pass==0)send(6,1024+101);
       if(b==13 && v==1 && pass==1)begin
         send(6,1024+80);send(6,2048+102);send(6,3072+103);
         if(status[5:2]!==15)$fatal(1,"missing lane");
         send(6,2048+77);
       end
       if(b==10 && v==1 && pass==2)begin
         send(6,2048+620);send(6,3072);
       end
       repeat((v+b)%4)begin step;if(!req||addr!==expect_addr)$fatal(1,"backpressure");end
       if(b==7 && v==0 && pass==1)begin
         send(6,1023); if(status[2]!==1)$fatal(1,"queue");
         send(6,51);
       end
       if(b==250 && v==3 && pass==4)send(6,40);
       if(addr!==expect_addr || !req)$fatal(1,"pass %0d b %0d v %0d expected %h got %h",pass,b,v,expect_addr,addr);
       ready=1;step;ready=0;
       for(j=0;j<4;j=j+1)begin
         if(j==2)step;
         valid=1;last=j==3;
         if(pass==2 && b==255 && v==3 && last)begin ch=6;wr=1;data=0;end
         step;valid=0;last=0;wr=0;ch=7;
       end
     end
     dut.release_bank=dut.loaded;
     #1;
     if(status[15:8]!==((b+1)&255))$fatal(1,"bad block");
   end
   if(status[2]!==(pass==2))$fatal(1,"boundary queue mismatch %d",pass);
 end
__PACKED_TEST__
`ifdef CHECK_PACKED_LOOP
 // The first block of an ordinary page cannot distinguish a packed table.
 // Check two different windows beyond page zero, with the consumer stalled.
 reset=1;step;reset=0;
 send(6,4096+24);send(6,1024+19);send(6,2048+20);send(6,4096+3072+88);
 dut.phase0=27'h3570000;dut.phase3=27'h6a10000;
 send(7,1);
 for(v=0;v<4;v=v+1)begin
   case(v)
     0: expect_addr=(24<<12)+(11'h357<<4);
     1: expect_addr=19<<12;
     2: expect_addr=20<<12;
     3: expect_addr=(88<<12)+(11'h6a1<<4);
   endcase
   while(!req)step;
   repeat(2)begin step;if(addr!==expect_addr)$fatal(1,"packed window %d: %h",v,addr);end
   ready=1;step;ready=0;
   for(j=0;j<4;j=j+1)begin valid=1;last=j==3;step;valid=0;last=0;end
 end
 if(dut.packed_mode!==2'b11)$fatal(1,"packed flags");
`endif
 send(6,55);
 reset=1;step;reset=0;init_pages(11);
 while(!req)step;
 if(addr!==(11<<15)||status[2])$fatal(1,"reset");
 // A bad terminal beat must not publish or advance.
 send(6,39);
 dut.block_no=255;dut.voice=3;
 ready=1;step;ready=0;
 repeat(3)begin valid=1;step;end
 err=1;last=1;step;
 if(!dut.memory_error_sticky || status[2]!==1 || status[15:8]!==255)$fatal(1,"fault swapped");
 $display("DIGITAL_DESIGN_PASS");
 $finish;
end
initial #2000000 $fatal(1,"timeout");
endmodule
