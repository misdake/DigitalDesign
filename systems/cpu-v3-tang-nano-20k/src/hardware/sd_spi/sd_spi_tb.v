`timescale 1ns/1ps
module tb;
    reg clk=0,rstn=0,selected=1,send=0,recv=0;
    reg read_enabled=1;
    reg [3:0] channel=0;
    reg [15:0] send_data=0;
    wire [15:0] recv_data;
    wire sd_clk,sd_mosi,sd_cs_n;
    wire sd_miso;
    assign #20 sd_miso=sd_mosi;
    realtime last_mosi_change=0,last_sample=0;
    always @(sd_mosi)begin
        if(rstn && !dut.u_spi.abort && last_sample>0 && $realtime-last_sample<5)
            $fatal(1,"MOSI hold below 5 ns");
        last_mosi_change=$realtime;
    end
    always @(posedge sd_clk)begin
        if(rstn && $realtime-last_mosi_change<5)$fatal(1,"MOSI setup below 5 ns");
        last_sample=$realtime;
    end
    integer cycles=0,edges=0;
    SdSpiDevice dut(.clk(clk),.rstn(rstn),.device_index(selected?3'd1:3'd7),
        .device_channel(channel),.device_read_enable(read_enabled),.device_write_enable(send),
        .device_write_data(send_data),.device_read_data(recv_data),
        .sd_clk(sd_clk),.sd_mosi(sd_mosi),.sd_cs_n(sd_cs_n),.sd_miso(sd_miso));
    always #9.259 clk=~clk;
    always @(posedge sd_clk) edges=edges+1;
    always @(posedge clk) begin cycles=cycles+1;if(cycles>100000)$fatal(1,"cycle bound");end
    task wr(input [3:0] ch,input [15:0] value);
        begin @(negedge clk);channel=ch;send_data=value;send=1;
              @(negedge clk);send=0;end
    endtask
    task result(input [15:0] expected);
        integer n;
        begin
            channel=1;#1;n=0;
            while(!recv_data[1] && n<10000)begin @(negedge clk);#1;n=n+1;end
            if(!recv_data[1] || recv_data[0])$fatal(1,"completion bound");
            channel=0;recv=1;#1;
            if(recv_data!==expected)$fatal(1,"result %h expected %h",recv_data,expected);
            repeat(8)@(negedge clk);#1;
            if(recv_data!==expected)$fatal(1,"result read was not repeatable");
            recv=0;
        end
    endtask
    integer i,mark,started;
    reg[15:0] pattern;
    initial begin
        repeat(3)@(negedge clk);rstn=1;
        wr(1,1);mark=edges;started=cycles;
        wr(0,16'h1234);result(16'h3412);
        if(edges-mark!=16 || cycles-started<4096)$fatal(1,"slow clocks");
        wr(1,3);
        for(i=0;i<100;i=i+1)begin
            pattern=(i*73)^16'hc3a5;mark=edges;
            wr(0,pattern);result({pattern[7:0],pattern[15:8]});
            if(edges-mark!=16)$fatal(1,"word clocks");
        end
        wr(1,7);mark=edges;wr(0,16'h5a96);result(16'h96);
        if(edges-mark!=8)$fatal(1,"byte clocks");
        // Changing the next transfer mode must not reinterpret the last result.
        wr(1,3);channel=0;#1;if(recv_data!==16'h96)$fatal(1,"result mode ownership");
        read_enabled=0;#1;if(recv_data!==0)$fatal(1,"read gate");read_enabled=1;
        selected=0;channel=0;#1;if(recv_data!==0)$fatal(1,"device gate");wr(0,16'habcd);repeat(100)@(negedge clk);
        if(dut.u_spi.busy)$fatal(1,"selection");
        selected=1;wr(1,1);wr(0,16'hffff);repeat(20)@(negedge clk);wr(2,1);
        repeat(4)@(negedge clk);channel=1;#1;
        if(recv_data!==0 || sd_clk || !sd_cs_n)$fatal(1,"abort");
        // Abort with SCK high. The first edge after restart must sample
        // the MSB again, even if the interrupted transfer was mid-bit.
        wr(1,7);wr(0,16'h80);repeat(2)@(negedge clk);
        if(!sd_clk)$fatal(1,"expected high SCK before abort");
        wr(2,1);
        if(sd_clk || !sd_cs_n)$fatal(1,"high-phase abort");
        wr(1,7);mark=edges;wr(0,16'ha1);result(16'ha1);
        if(edges-mark!=8)$fatal(1,"restart edge count");
        $display("PASS minimal shared shifter: 8/16-bit, endian, stable RECV, mode ownership, divider, selection and abort; %0d bounded cycles",cycles);
        $display("DIGITAL_DESIGN_PASS");
        $finish;
    end
endmodule
