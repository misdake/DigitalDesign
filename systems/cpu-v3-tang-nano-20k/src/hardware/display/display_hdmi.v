module FramebufferHdmi(
    input wire clk, input wire reset,
    input wire pixel_clock, input wire serial_clock, input wire video_locked,
    input wire boot_enable, input wire boot_failed,
    input wire memory_request_ready, input wire memory_data_valid,
    input wire [63:0] memory_read_data, input wire memory_last, input wire memory_error,
    input wire [2:0] device_index, input wire [3:0] device_channel,
    input wire device_read_enable, input wire device_write_enable,
    input wire [15:0] device_write_data,
    output wire memory_request_valid, output wire memory_urgent,
    output wire [21:0] memory_address, output wire underflow,
    output wire started_ack, output wire startup_error, output wire frame_event,
    output reg [15:0] device_read_data,
    output wire tmds_clk_p, output wire tmds_clk_n,
    output wire [2:0] tmds_data_p, output wire [2:0] tmds_data_n
);
localparam [21:0] FB_BASE=22'h200000;
localparam [2:0] DISPLAY_DEVICE=3'd3;
localparam [31:0] LAST_VALID_FB_BASE=32'h003e7000;
// Fixed 800x480 2x timing shared with the host model, testbench and board PLL.
__DISPLAY_CONFIG__
localparam integer PRECODE_BITS=__TMDS_PRECODE_BITS__;
// Two published groups, each containing two source rows. A group is released
// only after the final vertical repeat of its second row. Toggle metadata is
// stable until release and crosses through the publish synchronizer.
reg [1:0] published=0, released=0;
reg [1:0] release_meta=0, release_sync=0;
reg fill_slot=0;
// fill_y/local_y identify the even first row of a two-row group. Fetch both
// rows of one tile before advancing burst_index to the next tile column.
// One group cursor is the authority for frame and tile-local rows.
reg [6:0] fill_group=0;
wire [7:0] fill_y={fill_group,1'b0};
wire [3:0] local_y={fill_group[2:0],1'b0};
// Addresses are stored in one 32-byte SDRAM transaction unit.
reg [17:0] active_base_units=FB_BASE[21:4], tile_row_base_units=FB_BASE[21:4];
wire [21:0] active_base={active_base_units,4'b0};
wire [21:0] tile_row_base={tile_row_base_units,4'b0};

reg [17:0] shadow_base_units=FB_BASE[21:4];
reg shadow_high_bad=0,shadow_low_bad=0;
reg [17:0] pending_base_units=FB_BASE[21:4];
wire [21:0] pending_base={pending_base_units,4'b0};
reg shadow_linear=0, pending_linear=0, active_linear=0;
reg [1:0] group_linear=0;
// Before the first applied NEXT_SWAP, groups describe black output without
// reading uninitialized DRAM or writing line-buffer data. Metadata stays
// stable until the existing published/released handshake returns ownership.
reg front_valid=0;
reg [1:0] group_valid=0;
reg next_low_written=0, next_high_written=0;
reg next_pending=0, invalid_address=0;
reg frame_complete=0;
reg [15:0] frame_index=0;
reg frame_meta=0, frame_sync=0, frame_seen=0, frame_toggle=0;
assign frame_event=frame_sync!=frame_seen;
reg underflow_sticky=0, underflow_meta=0, underflow_sync=0;
reg [4:0] burst_index=0;
reg fill_second=0;
reg [1:0] beat_index=0;
reg burst_active=0, memory_error_sticky=0;
wire fill_slot_free = published[fill_slot] == release_sync[fill_slot];
assign memory_urgent = 1'b1;
wire fill_allowed = boot_enable && !boot_failed && fill_slot_free && !burst_active &&
                    !frame_complete && !memory_error_sticky;
// Display owns the 32-byte port; hold the selected source to last beat.
localparam integer VOICES=4;
reg slot_due=0;
reg [1:0] voice=0;
reg [7:0] block_no=0;
reg loaded=0,release_bank=0;
reg primed=0,aburst=0,enabled=0;
reg [1:0] arsync=0,apsync=0;
reg [9:0] sample_phase=0;
wire due=sample_phase>=221;
wire ready_pcm=apsync[1]!=release_bank;
wire refill=enabled && arsync[1]==loaded && boot_enable && !boot_failed && !memory_error_sticky;
wire video_req=front_valid && fill_allowed;
reg frozen=0,selected=0;
wire pick = frozen ? selected : refill;
wire new_burst=memory_request_valid&&memory_request_ready;
wire gain_we=device_write_enable && device_index==DISPLAY_DEVICE && device_channel==5;
wire base_we=device_write_enable && device_index==DISPLAY_DEVICE && device_channel==6;
reg [15:0] cmd=0;
reg push=0,ack=0;
reg[1:0] psync=0,async_ack=0;
(* syn_ramstyle="distributed_ram" *) reg[11:0] volume[0:15];

reg missed=0;reg [1:0] missed_sync=0;
// Display.6 queues {reserved[2:0], packed_loop, voice[1:0], physical_page[9:0]}.
// Only inactive entries are writable. Four independent queues share one LUT RAM.
(* syn_ramstyle="distributed_ram" *) reg [10:0] pages[0:15];
reg [3:0] active_page=0, queued=0;
wire [1:0] writer=device_write_data[11:10];
wire enqueue=base_we && enabled && !queued[writer];
wire [3:0] new_entries=enqueue ? (4'b0001 << writer) : 4'b0000;
`ifdef CPU_V3_PACKED_LOOP_AUDIO
wire [10:0] active_addr=pages[{1'b0,active_page[voice],voice}];
wire [9:0] pcm_page=active_addr[9:0];
// Loop pages are aligned to 8 pages. The consumer freezes both phase
// pointers before release_bank and until loaded crosses back.
reg [26:0] phase0=0,phase3=0;
reg [1:0] packed_mode=0;
wire rate_mode=active_addr[10] && (voice==0 || voice==3);
wire [10:0] read_window=voice[0]?phase3[26:16]:phase0[26:16];
wire [21:0] pcm_addr={pcm_page[9:3],rate_mode?read_window:{pcm_page[2:0],block_no},4'b0};
wire pcm_end=aburst&&memory_data_valid&&memory_last&&beat_index==3&&!memory_error;
always @(posedge clk) begin
 if(reset) packed_mode<=0;
 else if(pcm_end)begin
   if(voice==0)packed_mode[0]<=rate_mode;
   if(voice==3)packed_mode[1]<=rate_mode;
 end
end
`else
wire [9:0] pcm_page=pages[{1'b0,active_page[voice],voice}][9:0];
wire [21:0] pcm_addr={pcm_page,block_no,4'b0};
wire pcm_end=aburst&&memory_data_valid&&memory_last&&beat_index==3&&!memory_error;
`endif
// Publish queued entries only after the entire final quartet has returned.
// A simultaneous new write stays pending for the following wrap.
wire page_end=pcm_end && voice==3 && (&block_no);
always @(posedge clk) begin
  if(base_we && !queued[writer]) pages[{1'b0,enabled ^ active_page[writer],writer}]<={device_write_data[12],device_write_data[9:0]};
  if(reset) begin
    queued<=0;
    active_page<=0;

  end else begin
    queued<=(page_end ? 4'd0 : queued) | new_entries;
    if(page_end)begin
      active_page<=active_page ^ queued;

    end
  end
end
assign memory_request_valid = (video_req || refill) && !burst_active;
wire black_group = !front_valid && fill_allowed;
wire publish_group = black_group || (!aburst && burst_active && memory_data_valid &&
    !memory_error_sticky && !memory_error && memory_last && beat_index==3 &&
    fill_second && burst_index==LAST_BURST);
// Adjacent rows of each tile are fetched consecutively. The arbiter retains
// its fixed 32-byte display transactions: the pair is two requests, not a
// longer non-preemptible owner interval.
// Column, even-row pair and second-row bits are disjoint.
wire [17:0] request_units=tile_row_base_units +
    {5'b0,burst_index,4'b0,local_y[3:1],fill_second};
assign memory_address=pick?pcm_addr:{request_units,4'b0};
// Each shared address holds four RGB565 pixels across the two banks. One row
// uses 100 addresses, one group 200; 416..511 hold packed color/TMDS tables.
// SDRAM beats bypass staging and never touch those read-only addresses.
wire [8:0] fill_slot_base = fill_slot ? 9'd200 : 9'd0;
wire [8:0] line_write_address = fill_slot_base +
    (fill_second ? 9'd100 : 9'd0) + {2'b0,burst_index,2'b00} + {7'b0,beat_index};
wire line_write = burst_active && memory_data_valid && !memory_error &&
                  !memory_error_sticky && !boot_failed && !reset;
reg [8:0] line_read_address_a, line_read_address_b;
wire [31:0] line_read_data_a, line_read_data_b;
__LINE_BUFFER__ u_line_buffer(
    .write_clock(clk), .write_enable(line_write), .write_address(aburst ? ({5'b11001,voice[1:0],beat_index}) : line_write_address),
    .write_data(memory_read_data), .read_clock(pixel_clock),
    .read_address_a(line_read_address_a), .read_address_b(line_read_address_b),
    .read_data_a(line_read_data_a), .read_data_b(line_read_data_b)
);
always @(posedge clk) begin
    release_meta <= released;
    release_sync <= release_meta;
    frame_meta <= frame_toggle;
    frame_sync <= frame_meta;
    underflow_meta <= underflow_sticky;
    underflow_sync <= underflow_meta;
    if (reset) begin
        published<=0; fill_slot<=0; fill_group<=0; active_base_units<=FB_BASE[21:4];
        tile_row_base_units<=FB_BASE[21:4];
        shadow_base_units<=FB_BASE[21:4];shadow_high_bad<=0;shadow_low_bad<=0; pending_base_units<=FB_BASE[21:4];
        next_low_written<=0; next_high_written<=0;
        next_pending<=0; invalid_address<=0; frame_complete<=0;
        frame_index<=0; frame_meta<=0; frame_sync<=0; frame_seen<=0;
        underflow_meta<=0; underflow_sync<=0;
        burst_index<=0; beat_index<=0; burst_active<=0; memory_error_sticky<=0;
        fill_second<=0; shadow_linear<=0; pending_linear<=0; active_linear<=0; group_linear<=0;
        front_valid<=0; group_valid<=0;
    end else begin
        if (memory_error) begin memory_error_sticky<=1; burst_active<=0; end
        if (frame_sync != frame_seen) begin
            frame_seen<=frame_sync;
            frame_index<=frame_index+1'b1;
            if (frame_complete) begin
                fill_group<=0;

                frame_complete<=0;
                if (next_pending) begin
                    active_base_units<=pending_base_units; active_linear<=pending_linear;
                    tile_row_base_units<=pending_base_units;
                    front_valid<=1;
                    next_pending<=0;
                end else tile_row_base_units<=active_base_units;
            end
        end
        // Process device writes after the frame event so a NEXT_SWAP arriving
        // on the same clock edge remains pending for the following frame. The
        // active frame still receives the previously submitted address.
        if (device_write_enable && device_index==DISPLAY_DEVICE) begin
            if (device_channel==4'd1) begin
                shadow_base_units[11:0]<=device_write_data[15:4];shadow_low_bad<=|device_write_data[3:0];
                next_low_written<=1;
                invalid_address<=0;
            end else if (device_channel==4'd2) begin
                shadow_base_units[17:12]<=device_write_data[5:0];shadow_high_bad<=|device_write_data[15:6];
                next_high_written<=1;
                invalid_address<=0;
            end else if (device_channel==4'd4) begin
                shadow_linear<=device_write_data[0];
            end else if (device_channel==4'd3 && device_write_data==16'd1 &&
                         next_low_written && next_high_written) begin
                next_low_written<=0;
                next_high_written<=0;
                if (!shadow_high_bad && !shadow_low_bad &&
                    shadow_base_units<=LAST_VALID_FB_BASE[21:4]) begin
                    pending_base_units<=shadow_base_units; pending_linear<=shadow_linear;
                    next_pending<=1;
                    invalid_address<=0;
                end else begin
                    invalid_address<=1;
                end
            end
        end
        if (memory_request_valid && memory_request_ready) begin
            burst_active<=1; beat_index<=0;
        end
        // Each unstallable 64-bit beat writes both BSRAM banks directly.
        // A malformed/failed segment is never published; reset is recovery.
        if (burst_active && memory_data_valid && !memory_error_sticky) begin
            if (memory_error || (memory_last != (beat_index==3))) begin
                memory_error_sticky<=1; burst_active<=0;
            end else if (beat_index==3) begin
                burst_active<=0; beat_index<=0;
                if (!aburst) begin
                    fill_second<=!fill_second;
                    if (fill_second) begin
                        if (burst_index==LAST_BURST) burst_index<=0;
                        else burst_index<=burst_index+1'b1;
                    end
                end
            end else beat_index<=beat_index+1'b1;
        end
        if (publish_group) begin
            published[fill_slot]<=~published[fill_slot];
            group_linear[fill_slot]<=active_linear;
            group_valid[fill_slot]<=front_valid;
            fill_slot<=~fill_slot;
            if (fill_y==LAST_FILL_Y-1) frame_complete<=1;
            else begin
                fill_group<=fill_group+1'b1;
                if (local_y==4'd14)
                    tile_row_base_units<=tile_row_base_units+{9'b0,TILE_ROW_STRIDE[12:4]};
            end
        end
    end
end
reg [1:0] publish_meta=0, publish_sync=0;
reg started=0;
reg [1:0] enable_sync=0, failure_sync=0;
reg started_meta=0, started_sync=0;
always @(posedge clk) begin
    started_meta<=started;
    started_sync<=started_meta;
end
assign started_ack=started_sync;
assign startup_error=memory_error_sticky | underflow_sync;
always @(posedge pixel_clock) begin
    enable_sync<={enable_sync[0],boot_enable};
    failure_sync<={failure_sync[0],boot_failed | memory_error_sticky};
end
// Reset/PLL lock are asynchronous to pixel_clock. Delay their release here
// before scanout consumes the line-group publication toggles or queue state.
reg [2:0] pixel_reset_sync=0;
always @(posedge pixel_clock)
    pixel_reset_sync <= {pixel_reset_sync[1:0], ~(reset | ~video_locked)};
wire pixel_reset = ~pixel_reset_sync[2];
reg display_slot=0, display_second=0;
wire [8:0] display_slot_base = (display_slot ? 9'd200 : 9'd0) +
                                             (display_second ? 9'd100 : 9'd0);
reg vertical_repeat=0;
wire scan_enabled=started && !failure_sync[1];
reg [10:0] h_count=0;
reg [9:0] v_count=0;
wire hsync = h_count < H_SYNC_END;
wire vsync = v_count < V_SYNC_END;
wire active = h_count>=H_ACTIVE_START && h_count<H_ACTIVE_END &&
               v_count>=V_ACTIVE_START && v_count<V_ACTIVE_END;
wire framebuffer_x = active;
wire line_ready = publish_sync[display_slot] != released[display_slot];
reg scan_line_ready=0, scan_linear=0, scan_valid=0;
reg visible_pipe3=0, framebuffer_pipe3=0;
reg hsync_pipe3=0, vsync_pipe3=0;
function [PRECODE_BITS-1:0] encode_byte;
    input [7:0] data;
    integer bit_index, ones, count;
    reg xnor_mode;
    reg [8:0] q;
    begin
        ones=0;
        for(bit_index=0;bit_index<8;bit_index=bit_index+1) ones=ones+data[bit_index];
        xnor_mode=ones>4 || (ones==4 && !data[0]);
        q[0]=data[0]; q[8]=!xnor_mode;
        for(bit_index=1;bit_index<8;bit_index=bit_index+1)
            q[bit_index]=q[bit_index-1]^data[bit_index]^xnor_mode;
        count=0;
        for(bit_index=0;bit_index<8;bit_index=bit_index+1) count=count+q[bit_index];
        encode_byte=q;
        if(PRECODE_BITS==13) encode_byte=encode_byte | (count<<9);
    end
endfunction
localparam [3*PRECODE_BITS-1:0] BLACK_PRECODE={3{encode_byte(8'd0)}};
reg [3*PRECODE_BITS-1:0] precode_pipe=BLACK_PRECODE;
`ifdef __ICARUS__
// Test-only inverse feeds the independent RGB oracle and old encoder miter.
// The production datapath transports only precodes.
function [7:0] decode_byte;
    input [PRECODE_BITS-1:0] q;
    integer bit_index;
    begin
        decode_byte[0]=q[0];
        for(bit_index=1;bit_index<8;bit_index=bit_index+1)
            decode_byte[bit_index]=q[bit_index]^q[bit_index-1]^~q[8];
    end
endfunction
wire [23:0] rgb_pipe={decode_byte(precode_pipe[3*PRECODE_BITS-1:2*PRECODE_BITS]),
    decode_byte(precode_pipe[2*PRECODE_BITS-1:PRECODE_BITS]),
    decode_byte(precode_pipe[PRECODE_BITS-1:0])};
`endif
// Independent bank addresses use seven of eight read slots per pixel pair:
// source qword, then two R, two G, two B lookups. The next source read
// overlaps the previous pair's blue capture. Initiation interval is four.
// The consumer's fixed cadence owns the entire source/R/G/B calendar.
// There is no independently stalled stage within a ready output row.
reg [1:0] read_phase=0;
reg [7:0] fetch_pair=0;
reg pair_bank=0;
reg [31:0] raw_pair=0;
reg [PRECODE_BITS-1:0] r0=0,r1=0,g0=0,g1=0;

always @(posedge clk) begin
 arsync<={arsync[0],release_bank};
 async_ack<={async_ack[0],ack};missed_sync<={missed_sync[0],missed};
 if(reset) begin
  enabled<=0; loaded<=0;voice<=0;block_no<=0;frozen<=0;aburst<=0;push<=0;arsync<=0;async_ack<=0;
 end else begin
  if(gain_we && push==async_ack[1]) begin cmd<=device_write_data; push<=~push;end

  if(device_write_enable&&device_index==DISPLAY_DEVICE&&device_channel==7) enabled<=1;
  frozen<=memory_request_valid&&!memory_request_ready;
  selected<=pick;
  if(new_burst) aburst<=pick;
  if(pcm_end) begin
    aburst<=0;
    if(voice==VOICES-1)begin voice<=0;loaded<=~loaded;block_no<=block_no+1'b1;end
    else voice<=voice+1'b1;
  end
 end
end
// Pixel domain. Two stereo frames per due line, eight lines of PCM per bank.
// 704/925 pairs per 1056 pixels = 24 kHz. First 64 clocks are shared with H blank.
reg [2:0] pair_idx=0;
reg mixing=0;

// 4 voices x 6 bit planes, L0 R0 L1 R1 begin at H=20/52/84/116.
wire [3:0] lane={2'b0,h_count[1:0]};
`ifdef CPU_V3_PACKED_LOOP_AUDIO
// 16 overlapping pairs per burst, stride 8. An unsigned Q0.13
// step below 0.5 keeps the last index below 8 + 15/2.
// H4/12 and 44/76 issue four extra reads in the mixer gaps.
// Each contains the two signed 8-bit endpoints of one linear segment.
wire prep=h_count==4||h_count==12||h_count==44||h_count==76;
wire which=h_count==12||h_count==76;
wire [11:0] coeff=volume[prep?{3'b010,which}:lane];
wire [26:0] phase=phase0;
wire [26:0] advanced=phase0+coeff;
reg first0=0,first3=0;
wire [3:0] offset={phase[16]^(which?first3:first0),phase[15:13]};
wire [8:0] sound_read={5'b11001,prep?{{2{which}},offset[3:2]}:{lane[1:0],pair_idx[2:1]}};
wire reading=h_count<144;
reg [1:0] half;
reg special_read;
wire [31:0] samples=(special_read?half[1]:pair_bank)?line_read_data_b:line_read_data_a;
reg [11:0] vol;
reg [2:0] digit;
reg [1:0] part;
wire [15:0] endpoints=(special_read?half[0]:part[1])?samples[31:16]:samples[15:0];
reg [6:0] fraction;
reg [15:0] hold_pair;

reg [14:0] mix0=0,mix3=0,delayed;
wire signed [7:0] point=fraction[0]?hold_pair[15:8]:hold_pair[7:0];
wire signed [18:0] sum_next;
wire [14:0] interpolated=sum_next[15:1];
always @(posedge pixel_clock)begin
 special_read<=prep;
 if(prep)begin half<=offset[1:0];fraction<=phase[12:6];end
 else if(!special_read)fraction<=fraction>>1;
 if(special_read)hold_pair<=endpoints;
 if(h_count==12||h_count==52)delayed<=interpolated;
 if(h_count==20||h_count==84)mix0<=delayed;
 if(h_count==20||h_count==84)mix3<=interpolated;
 if(pixel_reset)begin phase0<=0;phase3<=0;first0<=0;first3<=0;end
 else if(mixing)begin
   if(prep)begin
     phase0<=phase3;
     phase3<=packed_mode[which]?advanced:0;
   end
   if(h_count==150 && pair_idx==7)begin first0<=phase0[16]; first3<=phase3[16];end
 end
end
wire [15:0] ordinary=endpoints;
wire use0=h_count[1:0]==1 && packed_mode[0];
wire use3=h_count[1:0]==0 && packed_mode[1];
wire [15:0] samp=({16{use0}} & {mix0,1'b0}) | ({16{use3}} & {mix3,1'b0})
               | ({16{!(use0||use3)}} & ordinary);
`else
wire [8:0] sound_read={5'b11001,lane[1:0],pair_idx[2:1]};
wire reading=h_count<144;
wire [31:0] samples=pair_bank?line_read_data_b:line_read_data_a;
reg [11:0] vol;
reg [2:0] digit;
reg [1:0] part;
wire [15:0] samp=part[1]?samples[31:16]:samples[15:0];
wire [11:0] coeff=volume[lane];
`endif
wire [5:0] gain=part[0]?vol[11:6]:vol[5:0];
wire signed [18:0] prod=gain[digit]?{{3{samp[15]}},samp}:19'd0;
reg signed [18:0] sum;
`ifdef CPU_V3_PACKED_LOOP_AUDIO
// The otherwise idle mixer adder interpolates one signed pair in seven steps.
wire interp_time=(h_count<=20 || (h_count[4:0]>=13 && h_count[4:0]<=20));
wire signed [18:0] input_a=(special_read||h_count[4:0]==21)?19'sd0:
   (interp_time||h_count[1:0]==1)?$signed({sum[18],sum[18:1]}):sum;
wire signed [18:0] input_b=special_read?{{3{endpoints[7]}},endpoints[7:0],8'd0}:
    interp_time?{{4{point[7]}},point,7'd0}:prod;
assign sum_next=input_a+input_b;
wire signed [18:0] next_sum=sum_next;
`else
wire signed [18:0] next_sum=(h_count[4:0]==21 ? 19'sd0 : h_count[1:0]==1 ? $signed({sum[18],sum[18:1]}) : sum)+prod;
`endif
wire overflow=!( (&next_sum[18:16]) || !(|next_sum[18:16]) );
reg [17:0] left_pcm,right_pcm;
wire [17:0] packet=h_count[4]?right_pcm:left_pcm;
wire limit=packet[17],negative=packet[16];
reg send_silence=0;

// Two PCM packets at H=96 and 128, followed by an InfoFrame or ACR at 160.
wire [4:0] p=h_count[4:0];
wire [4:0] tpl_addr=p;
wire [10:0] fixed_bits={line_read_data_b[30:26],line_read_data_a[31:26]};
reg [6:0] pair_ctr=0;
wire data_slot=h_count>=96&&h_count<160;
wire pkt_head=h_count[10:5]==5;
wire tag_start=pair_ctr==0&&h_count[5];
wire shift_sample=data_slot&&((p>=4&&p<12)||(p>=16&&p<24));
wire pcm_on=data_slot&&slot_due;
wire [1:0] word2=send_silence ? 2'b0 : limit ? {((p==11)||(p==23))^~negative,~negative} : packet[1:0];
wire cs_common=pair_ctr==12||pair_ctr==16;
wire c_left=!h_count[5]?cs_common:(pair_ctr==10);
wire c_right=!h_count[5]&&(cs_common||pair_ctr==10);
reg pl=0,pr=0;
wire [1:0] ld=shift_sample?word2:p==25?{pl^c_left,c_left}:p==27?{pr^c_right,c_right}:2'b0;
function [7:0] bch;
 input [7:0] c;input v;
 begin bch=(c>>1)^({8{c[0]^v}}&8'h83);end
endfunction
reg[7:0] crc=0;
wire[1:0] ad=p>=28?crc[1:0]:ld;
always @(posedge pixel_clock)begin
 if(pixel_reset)pair_ctr<=0;
 else if(h_count==159 && slot_due)pair_ctr<=pair_ctr==95?0:pair_ctr+1'b1;
 if(!data_slot||p==31)begin crc<=0;pl<=0;pr<=0;end
 else begin
   crc<=p<28?bch(bch(crc,ld[0]),ld[1]):(crc>>2);
   if(shift_sample)begin if(!p[4])pl<=pl^(^word2);else pr<=pr^(^word2);end
 end
end
wire avi=pkt_head&&v_count==0;
wire aif=pkt_head&&v_count==1;
wire acr=pkt_head&&v_count[3:0]==2;
// IEC channel status starts with the first stereo frame in each 192-frame block.
wire [31:0] normal_head=32'h65000102;
wire [31:0] first_head=32'hd6100102;
wire headbit=(pcm_on&&(tag_start?first_head[p]:normal_head[p]))||
   (avi&&fixed_bits[2])||(aif&&fixed_bits[3])||(acr&&fixed_bits[4]);
wire [1:0] subbits=({2{pcm_on}}&ad)|({2{avi}}&fixed_bits[6:5])|({2{aif}}&fixed_bits[8:7])|({2{acr}}&fixed_bits[10:9]);
wire di_pre=h_count>=86&&h_count<94;
wire video_y = v_count >= V_ACTIVE_START && v_count < V_ACTIVE_END;
wire vi_pre=video_y&&h_count>=207&&h_count<215;
wire vi_guard=video_y&&(h_count==215||h_count==216);
wire di_guard=(h_count>=94&&h_count<=95)||(h_count>=192&&h_count<=193);
wire di=pkt_head||data_slot;
wire [3:0] ch0={h_count!=96,di_guard||headbit,vsync_pipe3,hsync_pipe3};
function [9:0] terc;
 input [3:0] t;begin case(t)
 4'b0000:terc=10'b1010011100;
 4'b0001:terc=10'b1001100011;
 4'b0010:terc=10'b1011100100;
 4'b0011:terc=10'b1011100010;
 4'b0100:terc=10'b0101110001;
 4'b0101:terc=10'b0100011110;
 4'b0110:terc=10'b0110001110;
 4'b0111:terc=10'b0100111100;
 4'b1000:terc=10'b1011001100;
 4'b1001:terc=10'b0100111001;
 4'b1010:terc=10'b0110011100;
 4'b1011:terc=10'b1011000110;
 4'b1100:terc=10'b1010001110;
 4'b1101:terc=10'b1001110001;
 4'b1110:terc=10'b0101100011;
 4'b1111:terc=10'b1011000011;
 endcase end
endfunction
wire [9:0] db=vi_guard?10'b1011001100:terc(ch0);
wire [9:0] dg=di?(subbits[0]?(acr?10'h2c3:10'h263):10'h29c):10'h133;
wire [9:0] dr=di?(subbits[1]?(acr?10'h2c3:10'h263):10'h29c):vi_guard?10'h2cc:10'h133;
wire special=di||di_guard||vi_guard;

always @(posedge pixel_clock) begin
 apsync<={apsync[0],loaded};psync<={psync[0],push};
 if(pixel_reset)begin
    primed<=0;sample_phase<=0;mixing<=0;pair_idx<=0;release_bank<=0;missed<=0;ack<=0;send_silence<=1;
    apsync<=0;psync<=0;
 end else begin
    if(psync[1]!=ack && h_count>=160)begin volume[cmd[15:12]]<=cmd[11:0];ack<=psync[1];end

    if(h_count==0) begin
       if(ready_pcm)primed<=1;
       sample_phase<=due ? sample_phase-10'd221 : sample_phase+10'd704;
       mixing<=due&&ready_pcm;
       send_silence<=!ready_pcm;
       if(primed&&due&&!ready_pcm) missed<=1;
       slot_due<=due;
    end
    vol<=coeff;
    digit<=h_count[4:2]-3'd5;
    part<=h_count[6:5]-(!h_count[4]);
    sum<=next_sum;
    if(h_count[4:0]==12 && h_count>=44 && h_count<=140)begin
      if(h_count[5])left_pcm<={overflow,next_sum[18],next_sum[16:1]};
      else right_pcm<={overflow,next_sum[18],next_sum[16:1]};
    end else if(shift_sample)begin
      if(!p[4])left_pcm[15:0]<={2'b00,left_pcm[15:2]};
      else right_pcm[15:0]<={2'b00,right_pcm[15:2]};
    end
    if(h_count==150 && mixing) begin
      mixing<=0;
      pair_idx<=pair_idx+1'b1;
      if(pair_idx==7)release_bank<=~release_bank;
    end
 end
end

// Pixel source and palette lookup.
// Endpoint selection only overrides the shared bank mux during horizontal blanking.
wire [31:0] source_pair = samples;
wire [5:0] source_r0 = {source_pair[15:11],source_pair[15]};
wire [5:0] source_r1 = {source_pair[31:27],source_pair[31]};
wire [5:0] raw_g0 = raw_pair[10:5], raw_g1 = raw_pair[26:21];
wire [5:0] raw_b0 = {raw_pair[4:0],raw_pair[4]};
wire [5:0] raw_b1 = {raw_pair[20:16],raw_pair[20]};
// One completed pair is the only output holding state. Its first pixel
// is consumed directly at completion; subsequent repeats use this register.
reg [3*PRECODE_BITS-1:0] second_rgb=0;
wire conversion_active = scan_enabled && scan_line_ready && scan_valid &&
    v_count>=V_ACTIVE_START && v_count<V_ACTIVE_END &&
    h_count>=H_ACTIVE_START-11'd4 && h_count<H_ACTIVE_END;
wire issue_pair = conversion_active && read_phase==0 &&
    h_count<H_ACTIVE_END-11'd4;
wire emit_pair = conversion_active && h_count>=H_ACTIVE_START &&
    read_phase==0;
wire output_second = read_phase[1];
wire [6*PRECODE_BITS-1:0] converted_pair =
    {r1,g1,line_read_data_b[PRECODE_BITS-1:0],r0,g0,line_read_data_a[PRECODE_BITS-1:0]};
wire [3*PRECODE_BITS-1:0] current_precode =
    output_second ? second_rgb : converted_pair[3*PRECODE_BITS-1:0];
always @* begin
    line_read_address_a=display_slot_base+{2'b0,fetch_pair[7:1]};
    line_read_address_b=line_read_address_a;
    // Pre-fetch the packed auxiliary packet bits one pixel ahead.
    if (h_count >= 159 && h_count < 191) begin
        line_read_address_a = {4'b1111,tpl_addr};
        line_read_address_b = line_read_address_a;
    end
    if(reading && ready_pcm)begin line_read_address_a=sound_read;line_read_address_b=sound_read;end
    case (read_phase)
        1: begin
            if(scan_linear) begin line_read_address_a={3'b111,source_r0}; line_read_address_b={3'b111,source_r1}; end
            else begin line_read_address_a={4'b1101,source_pair[15:11]}; line_read_address_b={4'b1101,source_pair[31:27]}; end
        end
        2: begin line_read_address_a={3'b111,raw_g0}; line_read_address_b={3'b111,raw_g1}; end
        3: begin
            if(scan_linear) begin line_read_address_a={3'b111,raw_b0}; line_read_address_b={3'b111,raw_b1}; end
            else begin line_read_address_a={4'b1101,raw_pair[4:0]}; line_read_address_b={4'b1101,raw_pair[20:16]}; end
        end
        default: begin end
    endcase

end
always @(posedge pixel_clock) begin
    publish_meta<=published; publish_sync<=publish_meta;
    if (pixel_reset) begin
        h_count<=0; v_count<=0; released<=0; display_slot<=0; display_second<=0; frame_toggle<=0;
        vertical_repeat<=0; started<=0; underflow_sticky<=0;
        visible_pipe3<=0; framebuffer_pipe3<=0; hsync_pipe3<=0; vsync_pipe3<=0; precode_pipe<=BLACK_PRECODE;
        scan_line_ready<=0; scan_linear<=0; scan_valid<=0; read_phase<=0; fetch_pair<=0; pair_bank<=pair_idx[0];

    end else begin
        if (h_count==H_TOTAL-1) begin
            h_count<=0;
            if (scan_enabled && v_count==V_ACTIVE_END-1) frame_toggle<=~frame_toggle;
            if (v_count==V_TOTAL-1) begin
                v_count<=0;
                if (!started && enable_sync[1] && !failure_sync[1] &&
                    (publish_sync ^ released)==2'b11) started<=1;
                // Real content, like initial timing, starts only with two
                // complete groups at a frame origin. Until then keep black
                // and retain any real groups that have already arrived.
                if (!scan_valid && enable_sync[1] && !failure_sync[1] &&
                    group_valid==2'b11 && (publish_sync ^ released)==2'b11)
                    scan_valid<=1;
            end else v_count<=v_count+1'b1;
        end else h_count<=h_count+1'b1;
        visible_pipe3<=active;
        framebuffer_pipe3<=scan_enabled && scan_valid && framebuffer_x;
        hsync_pipe3<=hsync; vsync_pipe3<=vsync;
        if (!(scan_enabled && active && scan_line_ready && scan_valid)) precode_pipe<=BLACK_PRECODE;
        else if (!read_phase[0]) precode_pipe<=current_precode;
        if (h_count==0) begin
            // Readiness is sampled for the whole output row. A late publish
            // cannot reveal a partial row or consume data from a failed fill.
            scan_line_ready<=scan_enabled && line_ready; scan_linear<=group_linear[display_slot];
            read_phase<=0; fetch_pair<=0; pair_bank<=pair_idx[0];

        end else if (conversion_active) begin
            read_phase<=read_phase+1'b1;
            if (issue_pair) begin
                pair_bank<=fetch_pair[0]; fetch_pair<=fetch_pair+1'b1;
            end
            // At edge S the RAM produces source Q. At S+1 the old source Q
            // supplies R addresses and raw_pair; S+2/S+3 capture old R/G Q.
            // S+4 consumes old B Q directly and issues the next source read.
            if (h_count<H_ACTIVE_END-11'd4) begin
                case (read_phase)
                    1: raw_pair<=source_pair;
                    2: begin r0<=line_read_data_a[PRECODE_BITS-1:0]; r1<=line_read_data_b[PRECODE_BITS-1:0]; end
                    3: begin
                        if(scan_linear) begin g0<=line_read_data_a[PRECODE_BITS-1:0]; g1<=line_read_data_b[PRECODE_BITS-1:0]; end
                        else begin g0<=line_read_data_a[2*PRECODE_BITS-1:PRECODE_BITS]; g1<=line_read_data_b[2*PRECODE_BITS-1:PRECODE_BITS]; end
                    end
                    default: begin end
                endcase
            end
            if (emit_pair) second_rgb<=converted_pair[6*PRECODE_BITS-1:3*PRECODE_BITS];
        end
        if (scan_enabled && (scan_valid || !group_valid[display_slot]) &&
            h_count==H_ACTIVE_END-1 && v_count>=V_ACTIVE_START && v_count<V_ACTIVE_END) begin
            if (vertical_repeat) begin
                vertical_repeat<=0;
                if (scan_line_ready) begin
                    display_second<=~display_second;
                    if (display_second) begin
                        released[display_slot]<=~released[display_slot]; display_slot<=~display_slot;
                    end
                end else underflow_sticky<=1;
            end else vertical_repeat<=1;
        end
    end
end
always @* begin
    device_read_data=0;
    if (device_read_enable && device_index==DISPLAY_DEVICE) begin
        case (device_channel)
            0: device_read_data=frame_index;
            1: device_read_data=active_base[15:0];
            2: device_read_data={10'b0,active_base[21:16]};
            3: device_read_data={11'b0,memory_error_sticky,underflow_sync,
                invalid_address,(next_low_written ^ next_high_written),next_pending};
            4: device_read_data={15'b0,active_linear};
            7: device_read_data={block_no,2'd0,queued,missed_sync[1],push!=async_ack[1]};
            default: device_read_data=0;
        endcase
    end
end
assign underflow = underflow_sticky | memory_error_sticky;
wire [PRECODE_BITS-1:0] red=precode_pipe[3*PRECODE_BITS-1:2*PRECODE_BITS];
wire [PRECODE_BITS-1:0] green=precode_pipe[2*PRECODE_BITS-1:PRECODE_BITS];
wire [PRECODE_BITS-1:0] blue=precode_pipe[PRECODE_BITS-1:0];

wire [9:0] blue_symbol,green_symbol,red_symbol;
HdmiTmdsEncoder #(.PRECODE_BITS(PRECODE_BITS)) u_blue(.special(special),.aux(db),.clk(pixel_clock),.reset(pixel_reset),.de(visible_pipe3),
 .control({vsync_pipe3,hsync_pipe3}),.precode(blue),.symbol(blue_symbol));
HdmiTmdsEncoder #(.PRECODE_BITS(PRECODE_BITS)) u_green(.special(special),.aux(dg),.clk(pixel_clock),.reset(pixel_reset),.de(visible_pipe3),
 .control({1'b0,di_pre||vi_pre}),.precode(green),.symbol(green_symbol));
HdmiTmdsEncoder #(.PRECODE_BITS(PRECODE_BITS)) u_red(.special(special),.aux(dr),.clk(pixel_clock),.reset(pixel_reset),.de(visible_pipe3),
 .control({1'b0,di_pre}),.precode(red),.symbol(red_symbol));
wire [3:0] serialized;
`ifdef __ICARUS__
assign serialized={pixel_clock,red_symbol[0],green_symbol[0],blue_symbol[0]};
assign tmds_clk_p=serialized[3]; assign tmds_clk_n=~serialized[3];
assign tmds_data_p=serialized[2:0]; assign tmds_data_n=~serialized[2:0];
`else
HdmiSerializer10 sb(.pixel_clk(pixel_clock),.serial_clk(serial_clock),.data(blue_symbol),.serial(serialized[0]));
HdmiSerializer10 sg(.pixel_clk(pixel_clock),.serial_clk(serial_clock),.data(green_symbol),.serial(serialized[1]));
HdmiSerializer10 sr(.pixel_clk(pixel_clock),.serial_clk(serial_clock),.data(red_symbol),.serial(serialized[2]));
HdmiSerializer10 sc(.pixel_clk(pixel_clock),.serial_clk(serial_clock),.data(10'b0000011111),.serial(serialized[3]));
ELVDS_OBUF ob0(.I(serialized[3]),.O(tmds_clk_p),.OB(tmds_clk_n));
ELVDS_OBUF ob1(.I(serialized[0]),.O(tmds_data_p[0]),.OB(tmds_data_n[0]));
ELVDS_OBUF ob2(.I(serialized[1]),.O(tmds_data_p[1]),.OB(tmds_data_n[1]));
ELVDS_OBUF ob3(.I(serialized[2]),.O(tmds_data_p[2]),.OB(tmds_data_n[2]));
`endif
endmodule

module HdmiTmdsEncoder #(parameter PRECODE_BITS=9)(input wire clk,input wire reset,input wire de,
 input wire special,input wire [9:0] aux,input wire [1:0] control,input wire [PRECODE_BITS-1:0] precode,output reg [9:0] symbol);
wire [8:0] qm=precode[8:0];
wire [3:0] qm_ones;
generate if(PRECODE_BITS==13) begin
 assign qm_ones=precode[12:9];
end else begin
 assign qm_ones=qm[0]+qm[1]+qm[2]+qm[3]+qm[4]+qm[5]+qm[6]+qm[7];
end endgenerate
// Running disparity is always even. Store half and use the sign for inversion.
reg [3:0] balance=0;
`ifdef __ICARUS__
wire signed [5:0] disparity = {balance[3],balance,1'b0};
`endif
wire flip=(balance==0||qm_ones==4)?!qm[8]:(balance[3]^(qm_ones>4));
wire [3:0] increment=(qm_ones-4'd5)^{4{flip}};
always @(posedge clk)begin
 if(reset||special||!de)balance<=0;
 else balance<=balance+increment+qm[8];
 if(reset)symbol<=10'b1101010100;
 else if(special)symbol<=aux;
 else if(!de) symbol<=({!control[1],9'b101010100}^{10{control[0]}});
 else symbol<={flip,qm[8],qm[7:0]^{8{flip}}};
end endmodule
`ifndef __ICARUS__
module HdmiSerializer10(input wire pixel_clk,input wire serial_clk,input wire [9:0] data,output wire serial);
OSER10 o(.Q(serial),.D0(data[0]),.D1(data[1]),.D2(data[2]),.D3(data[3]),.D4(data[4]),
 .D5(data[5]),.D6(data[6]),.D7(data[7]),.D8(data[8]),.D9(data[9]),
 .PCLK(pixel_clk),.FCLK(serial_clk),.RESET(1'b0));
defparam o.GSREN="false"; defparam o.LSREN="true";
endmodule
`endif
