// Device1 bus adapter. The shifter and CPU register interface share a clock.
module SdSpiDevice(
    input wire clk,rstn,
    input wire[2:0] device_index,
    input wire[3:0] device_channel,
    input wire device_read_enable,device_write_enable,
    input wire[15:0] device_write_data,
    output wire[15:0] device_read_data,
    output wire sd_clk,sd_mosi,sd_cs_n,input wire sd_miso
);
    wire selected=(device_index==3'd1);
    wire[15:0] data;
    assign device_read_data=(selected && device_read_enable)?data:16'b0;
    SdSpiShifter u_spi(.clk(clk),.rstn(rstn),.selected(selected),
        .send(device_write_enable),.channel(device_channel),
        .send_data(device_write_data),.recv_data(data),.sd_clk(sd_clk),.sd_mosi(sd_mosi),
        .sd_cs_n(sd_cs_n),.sd_miso(sd_miso));
endmodule

// Load-time only. CPU owns SD initialization, commands, framing and timeouts.
// SEND0 starts 8/16 serial clocks. RECV0 is a pure, repeatable result read.
// SEND1: CS asserted[0], fast[1], byte mode[2]. RECV1: busy[0], done[1].
// SEND2 bit0 aborts and releases CS. No FIFO, DMA, SRAM or SD protocol FSM.
module SdSpiShifter(
    input wire clk,rstn,selected,send,
    input wire [3:0] channel,input wire [15:0] send_data,
    output reg [15:0] recv_data,
    output reg sd_clk,sd_mosi,output wire sd_cs_n,input wire sd_miso
);
    reg [2:0] control;
    reg [15:0] shift;
    // Independent half-period phase: the forwarded clock must have
    // no internal consumers in the timing graph.
    reg next_rising;
    reg [6:0] timer;
    reg [3:0] bits_left;
    reg busy,done;
    wire abort=selected && send && channel==2 && send_data[0];
    assign sd_cs_n=~control[0];
    always @* begin
        recv_data=0;
        case(channel)
            0: if(done) recv_data={shift[7:0],shift[15:8]};
            1: recv_data={14'b0,done,busy};
            2: recv_data={13'b0,control};
        endcase
    end
    always @(posedge clk) begin
        if(!rstn || abort) begin
            control<=0;shift<=0;timer<=0;next_rising<=1;bits_left<=0;
            busy<=0;done<=0;sd_clk<=0;sd_mosi<=1;
        end else begin
            if(selected && send && channel==1 && !busy) control<=send_data[2:0];
            if(selected && send && channel==0 && !busy) begin
                busy<=1;done<=0;sd_clk<=0;next_rising<=1;
                shift<=send_data;
                sd_mosi<=control[2] ? send_data[7] : send_data[15];
                bits_left<=control[2] ? 4'd7 : 4'd15;
                timer<=0;
            end else if(busy) begin
                timer<=timer+1'b1;
                if(control[1] ? timer[0] : &timer) begin
                    next_rising<=~next_rising;
                    if(next_rising) begin
                        sd_clk<=1;
                        // Byte mode splits the shifter: TX drains the low byte
                        // to zero, RX fills the high byte. Both widths then
                        // return the same byte swap, even after reconfiguration.
                        shift<={shift[14:8],control[2] ? sd_miso : shift[7],
                                shift[6:0],!control[2] && sd_miso};
                    end else begin
                        sd_clk<=0;
                        if(bits_left==0) begin busy<=0;done<=1;end
                        else begin bits_left<=bits_left-1'b1;sd_mosi<=control[2] ? shift[7] : shift[15];end
                    end
                end
            end
        end
    end
endmodule
