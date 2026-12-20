module tb;
reg clk = 0;
reg reset = 1;
reg flush = 0;
reg core_request_valid = 0;
reg [31:0] core_address = 0;
reg core_response_ready = 1;
reg memory_request_ready = 1;
reg memory_response_valid = 0;
reg [15:0] memory_read_data = 0;
reg memory_error = 0;
reg manual_memory = 0;
wire core_request_ready;
wire core_response_valid;
wire [15:0] core_read_data;
wire core_error;
wire memory_request_valid;
wire [31:0] memory_address;
wire memory_response_ready;

CpuV3InstructionFetchQueue dut(.*);
always #5 clk = ~clk;

integer cycles = 0;
integer accepts = 0;
integer previous_accept_cycle = -1;
integer consecutive_accepts = 0;

function [15:0] word_pattern;
    input [31:0] address;
    word_pattern = 16'h6000 ^ address[15:0] ^ {address[23:16], address[31:24]};
endfunction

reg [15:0] source_words [0:3];
reg [1:0] source_head=0, source_tail=0;
reg [2:0] source_count=0;
wire source_space = !memory_response_valid || memory_response_ready;
wire source_push = memory_request_valid && memory_request_ready;
wire source_pop = source_count != 0 && source_space;
wire source_buffer_push = source_push && !(source_count == 0 && source_space);
always @(posedge clk) begin
    cycles <= cycles + 1;
    if (cycles > 1000) $fatal(1, "fetch test exceeded cycle limit");
    if (!manual_memory) begin
        if (reset) begin
            source_head<=0; source_tail<=0; source_count<=0; memory_response_valid<=0;
        end else begin
            if (source_space) begin
                memory_response_valid <= source_count != 0 || source_push;
                if (source_count != 0) memory_read_data <= source_words[source_head];
                else if (source_push) memory_read_data <= word_pattern(memory_address);
            end
            if (source_buffer_push) begin source_words[source_tail]<=word_pattern(memory_address); source_tail<=source_tail+1'b1; end
            if (source_pop) source_head<=source_head+1'b1;
            case ({source_buffer_push,source_pop})
                2'b10:source_count<=source_count+1'b1;
                2'b01:source_count<=source_count-1'b1;
                default:begin end
            endcase
        end
    end
    if (memory_request_valid && memory_request_ready) begin
        accepts<=accepts+1;
        if (previous_accept_cycle>=0 && cycles==previous_accept_cycle+1) consecutive_accepts<=consecutive_accepts+1;
        previous_accept_cycle<=cycles;
    end
end
always @(negedge clk) begin
    if (!reset && (dut.queue_count > 3 || dut.metadata_count > 2 || dut.queue_count + dut.metadata_count > 5)) $fatal(1,"frontend ownership overflow");
end

task consume;
    input [31:0] address;
    begin
        core_address <= address;
        core_request_valid <= 1;
        while (!core_request_ready) @(negedge clk);
        if (!core_response_valid || core_error || core_read_data != word_pattern(address))
            $fatal(1, "fetch queue returned stale/wrong word at %h: %h", address,
                   core_read_data);
        @(posedge clk);
        #1;
        core_request_valid <= 0;
    end
endtask

task consume_redirect_fast;
    input [31:0] address;
    integer redirect_cycle;
    begin
        core_address <= address;
        core_request_valid <= 1;
        #1;
        if (!memory_request_valid || memory_address != address)
            $fatal(1, "redirect did not issue its target lookup immediately");
        redirect_cycle = cycles;
        while (!core_request_ready) @(negedge clk);
        if (cycles - redirect_cycle > 2)
            $fatal(1, "redirect response bypass took %0d cycles", cycles - redirect_cycle);
        if (!core_response_valid || core_error || core_read_data != word_pattern(address))
            $fatal(1, "fast redirect returned stale/wrong word at %h: %h", address,
                   core_read_data);
        @(posedge clk);
        #1;
        core_request_valid <= 0;
    end
endtask

initial begin
    repeat (2) @(posedge clk);
    reset <= 0;

    consume(32'h0001_1000);
    consume(32'h0001_1001);
    consume(32'h0001_1002);
    if (consecutive_accepts < 2)
        $fatal(1, "fetch queue did not issue consecutive memory lookups");

    // Redirect while old sequential words can still be queued or outstanding.
    consume_redirect_fast(32'h0002_2000);
    consume(32'h0002_2001);

    // Invalidation clears request ownership; old responses must be drained, not used.
    core_address <= 32'h0003_3000;
    core_request_valid <= 1;
    flush <= 1;
    @(posedge clk);
    flush <= 0;
    while (!core_request_ready) @(negedge clk);
    if (core_read_data != word_pattern(32'h0003_3000))
        $fatal(1, "post-flush fetch used a stale response");
    @(posedge clk);
    #1;
    core_request_valid <= 0;

    // Hold the core response path closed until all five reservations contain
    // fetched words. No sixth downstream lookup may escape while full.
    flush <= 1;
    @(posedge clk);
    #1;
    flush <= 0;
    while (dut.metadata_count != 0) @(negedge clk);
    core_address <= 32'h0004_4000;
    core_request_valid <= 1;
    core_response_ready <= 0;
    repeat (12) @(negedge clk);
    if (dut.queue_count != 3 || dut.metadata_count != 2)
        $fatal(1, "fetch queue did not fill all five reservations");
    repeat (3) begin
        if (memory_request_valid)
            $fatal(1, "fetch queue issued a lookup with all reservations full");
        @(negedge clk);
    end
    core_response_ready <= 1;
    while (!core_request_ready) @(negedge clk);
    if (core_read_data != word_pattern(32'h0004_4000))
        $fatal(1, "backpressured queue returned the wrong head word");
    @(posedge clk);
    #1;
    core_request_valid <= 0;

    consume(32'h0005_500a);

    // Segment is stream-owned, not replicated in queue/metadata slots. Check
    // low-offset aliasing and wrapping with independently segment-sensitive data.
    consume_redirect_fast(32'h0006_500a);
    consume(32'h0006_ffff);
    consume(32'h0006_0000);

    // Delay an old response across two segment redirects to the SAME offset.
    // Its payload must not bypass or enter the current queue, including when
    // that response drains on the edge accepting the new stream's request.
    @(negedge clk);
    manual_memory = 1;
    reset = 1;
    memory_response_valid = 0;
    core_request_valid = 0;
    repeat (2) @(negedge clk);
    reset = 0;
    core_request_valid = 1;
    core_response_ready = 0;
    memory_request_ready = 1;
    core_address = 32'h0007_1abc;
    #1;
    if (!memory_request_valid || memory_address != core_address)
        $fatal(1, "old alias request missing");
    @(negedge clk);
    memory_request_ready = 0;
    core_address = 32'h0008_1abc;
    @(negedge clk);
    core_address = 32'h0009_1abc;
    @(negedge clk);
    memory_request_ready = 1;
    memory_response_valid = 1;
    memory_read_data = word_pattern(32'h0007_1abc);
    #1;
    if (core_response_valid || !memory_response_ready ||
        !memory_request_valid || memory_address != 32'h0009_1abc)
        $fatal(1, "obsolete same-offset segment response escaped ownership");
    @(negedge clk);
    memory_request_ready = 0;
    memory_read_data = word_pattern(32'h0009_1abc);
    core_response_ready = 1;
    #1;
    if (!core_response_valid || core_read_data != word_pattern(32'h0009_1abc))
        $fatal(1, "current segment alias response was lost");
    @(negedge clk);
    memory_response_valid = 0;
    core_request_valid = 0;

    $display("DIGITAL_DESIGN_PASS");
    $finish;
end
endmodule
