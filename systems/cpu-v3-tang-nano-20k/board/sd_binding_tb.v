`timescale 1ns/1ps
// Board composition test: real query mux, watch masking, cold gate and SD pins.
// CPU device outputs are driven by the fixture; this is not a CPU execution test.
module tb;
GSR GSR(.GSRI(1'b1));
reg clk=0,pixel_clock=0,serial_clock=0;
always #9.259 clk=!clk;
always #15.015 pixel_clock=!pixel_clock;
always #3.003 serial_clock=!serial_clock;
reg[1:0] buttons=0;
wire flash_miso=1,ds2_dat=1,video_locked=1,sdram_clock_ready=1;
reg sdram_init_done=0;
wire[63:0] sdram_read_data=0;
wire sdram_read_valid=0,sdram_request_ready=0,sdram_stream_active=0;
wire sdram_write_done=0,sdram_write_data_ready=0;
wire[1:0] leds;wire uart_tx,flash_clk,flash_cs_n,flash_mosi,ds2_clk,ds2_cmd,ds2_att;
wire sdram_request_valid,sdram_request_continuation,sdram_next_valid,sdram_write;
wire[20:0] sdram_next_address,sdram_address;wire[3:0] sdram_write_mask;
wire[63:0] sdram_write_data;wire sdram_write_data_valid;wire[5:0] sdram_words;
wire tmds_clk_p,tmds_clk_n;wire[2:0] tmds_data_p,tmds_data_n;
wire sd_clk,sd_mosi,sd_cs_n,sd_miso;
assign #20 sd_miso=sd_mosi;
CpuV3System dut(.*);
reg[2:0] index=1,watch_index=1;
reg[3:0] channel=0,watch_channel=0;
reg rd=0,wr=0,watch=0;reg[15:0] data=0;
integer cycle=0,edges=0,mark=0,start_cycle=0;
always @(posedge clk)begin cycle=cycle+1;if(cycle>10000)$fatal(1,"SD binding cycle bound");end
always @(posedge sd_clk)edges=edges+1;
task send(input[3:0] ch,input[15:0] value);
 begin @(negedge clk);channel=ch;data=value;wr=1;@(negedge clk);wr=0;end
endtask
task check_result(input[15:0] expected);
 integer polls;
 begin
  channel=1;rd=1;#1;polls=0;
  while(dut.device_read_data[0] && polls<5000)begin @(negedge clk);#1;polls=polls+1;end
  if(dut.device_read_data!==2)$fatal(1,"SD board completion status");
  channel=0;#1;
  repeat(8)begin
   if(dut.device_read_data!==expected)$fatal(1,"SD board RECV %h expected %h",dut.device_read_data,expected);
   @(negedge clk);#1;
  end
  rd=0;
 end
endtask
initial begin
 force dut.device_index=index;force dut.device_channel=channel;
 force dut.device_read_enable=rd;force dut.device_write_enable=wr;
 force dut.device_write_data=data;
 force dut.watch_read_enable=watch;force dut.watch_device_index=watch_index;
 force dut.watch_device_channel=watch_channel;
 repeat(5)@(negedge clk);
 if(!sd_cs_n || sd_clk)$fatal(1,"cold SD pins");
 sdram_init_done=1;repeat(8)@(negedge clk);
 send(1,3);mark=edges;send(0,16'h1234);check_result(16'h3412);
 if(edges-mark!=16)$fatal(1,"word SCK edges");
 channel=0;rd=1;index=2;#1;if(dut.device_read_data!==0)$fatal(1,"unselected SD bus");
 watch=1;#1;if(dut.device_read_data!==16'h3412)$fatal(1,"watch query mux");
 mark=edges;send(0,16'hffff);repeat(100)@(negedge clk);
 if(edges!=mark || dut.device_read_data!==16'h3412)$fatal(1,"watch write masking or destructive read");
 watch=0;index=1;rd=0;send(1,7);send(0,16'h96);check_result(16'h96);
 send(1,5);mark=edges;start_cycle=cycle;send(0,16'h5a);check_result(16'h5a);
 if(edges-mark!=8 || cycle-start_cycle<2048)$fatal(1,"slow board divider");
 send(0,16'hff);repeat(5)@(negedge clk);send(2,1);channel=1;rd=1;#1;
 if(dut.device_read_data!==0 || !sd_cs_n || sd_clk)$fatal(1,"board SD abort");
 $display("Board Device1 cold gate, query/watch mux, write masking, delayed pins, 8/16-bit, slow/fast and abort: %0d cycles",cycle);
 $display("DIGITAL_DESIGN_PASS");$finish;
end
endmodule
