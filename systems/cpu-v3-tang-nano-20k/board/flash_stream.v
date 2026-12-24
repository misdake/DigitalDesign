// CB06 is a linear sequence of even-length records starting at 1 MiB.
// Reserve a whole record before its first byte, including headers. ZERO
// has no payload on the wire. A paused loader leaves SCK low with CS held.
module BootFlashStream #(parameter HALF_PERIOD_CYCLES=2) (
    input wire clk,start,stop,
    input wire [23:0] length,
    input wire data_ready,flash_miso,
    output reg data_valid=0,
    output reg [7:0] data=0,
    output wire error,
    output reg flash_clk=0,flash_cs_n=1,flash_mosi=0
);
    reg [21:0] free_words=22'h380000; // (8 MiB - 1 MiB) / 2
    wire [22:0] after_record={1'b0,free_words}-{1'b0,length[22:1]};
    assign error=start && (length[23] || length[0] || after_record[22]);

    // The first MOSI bit is zero. The falling edge following bit i
    // installs bit i+1 of READ (03h) and its 24-bit start address.
    localparam [31:0] NEXT_BITS={8'h03,24'h100000} << 1;
    reg [6:0] ticks=0;
    reg sending=1;
    always @(posedge clk) begin
        if (stop)
            flash_cs_n<=1;
        else if (start && !error) begin
            flash_cs_n<=0;
            free_words<=after_record[21:0];
        end
        if (data_valid && data_ready)
            data_valid<=0;
        if (!flash_cs_n && data_ready && !data_valid) begin
            ticks<=ticks+(HALF_PERIOD_CYCLES==1 ? 7'd2 : 7'd1);
            if (HALF_PERIOD_CYCLES==1 || ticks[0]) begin
                flash_clk<=!ticks[1];
                if (!ticks[1])
                    data<={data[6:0],flash_miso};
                else begin
                    flash_mosi<=sending && NEXT_BITS[31-ticks[6:2]];
                    if (&ticks[6:2])
                        sending<=0;
                    if (!sending && &ticks[4:2])
                        data_valid<=1;
                end
            end
        end
    end
endmodule
