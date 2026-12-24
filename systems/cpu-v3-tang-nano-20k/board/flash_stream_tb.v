`timescale 1ns/1ps
module tb;
    wire slow, fast;
    stream_case #(2) normal(slow);
    stream_case #(1) candidate(fast);
    initial begin
        wait(slow && fast);
        $display("DIGITAL_DESIGN_PASS");
        $finish;
    end
    initial #100000 $fatal(1,"SPI stream timeout");
endmodule

module stream_case #(parameter HALF=2)(output reg passed);
    reg clk=0, start=0, stop=0, ready=0, miso=0;
    reg [23:0] length=0;
    wire valid, error, sck, cs_n, mosi;
    wire [7:0] data;
    BootFlashStream #(.HALF_PERIOD_CYCLES(HALF)) dut(
        .clk(clk),.start(start),.stop(stop),.length(length),
        .data_ready(ready),.flash_miso(miso),.data_valid(valid),
        .data(data),.error(error),.flash_clk(sck),.flash_cs_n(cs_n),.flash_mosi(mosi)
    );
    always #9.26 clk=~clk;

    integer edges=0, selects=0, consumed=0;
    reg [31:0] command=0;
    always @(negedge cs_n) selects=selects+1;
    always @(posedge sck) begin
        if(cs_n || !ready || valid) $fatal(1,"unexpected clock");
        if(edges<32) command={command[30:0],mosi};
        edges=edges+1;
        if(edges==32 && command!==32'h03100000) $fatal(1,"bad READ");
    end
    always @(negedge sck)
        if(edges>=32) miso<=#6.5 ((8'h53 ^ ((edges-32)/8)) >> (7-edges%8)) & 1;

    task reserve;
        input [23:0] bytes;
        input reject;
        begin
            length=bytes;start=1;
            #1 if(error!==reject) $fatal(1,"bad capacity check");
            @(negedge clk);start=0;
        end
    endtask
    task record;
        input integer bytes;
        integer n;
        begin
            reserve(bytes,0);
            for(n=0;n<bytes;n=n+1) begin
                ready=1;
                while(!valid) @(negedge clk);
                ready=0;
                repeat(3) @(negedge clk);
                if(sck || !valid || data!==(8'h53 ^ consumed)) $fatal(1,"lost byte");
                ready=1;@(negedge clk);ready=0;
                consumed=consumed+1;
                repeat(4) @(negedge clk);
                if(valid || cs_n || sck || edges!=32+8*consumed) $fatal(1,"overread");
            end
        end
    endtask
    initial begin
        passed=0;
        @(negedge clk);
        reserve(24'h700002,1);
        reserve(24'h800000,1);
        reserve(3,1);
        if(!cs_n) $fatal(1,"invalid record selected Flash");
        record(4);record(8);record(20);record(8);
        if(selects!=1) $fatal(1,"restarted command");
        // Only the reservation arithmetic is exercised for the large tail.
        reserve(24'h700000-40,0);
        reserve(2,1);
        stop=1;@(negedge clk);
        if(!cs_n || sck) $fatal(1,"Flash not released");
        passed=1;
    end
endmodule
