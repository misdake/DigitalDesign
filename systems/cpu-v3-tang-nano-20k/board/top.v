// CPU V3 cold-start system. A fixed hardware loader copies the single
// application from SPI Flash and clears the static arena before CPU release; the
// application reports through the device-0 system control UART. The 400x240
// RGB565 framebuffer scanout is written to SDRAM by the CPU and scanned out
// through the SharedSdramPort adapter and the fitted HDMI datapath (the
// compiled-in mode from `ACTIVE_DISPLAY_CONFIG`). Reporting is
// entirely the software's job; the harness only wires devices, caches,
// memories, and the display together.
module CpuV3System (
    input wire clk,
    input wire [1:0] buttons,
    input wire flash_miso,
    input wire [63:0] sdram_read_data,
    input wire sdram_read_valid,
    input wire sdram_init_done,
    input wire sdram_request_ready,
    input wire sdram_stream_active,
    input wire sdram_clock_ready,
    input wire sdram_write_done,
    input wire sdram_write_data_ready,
    input wire pixel_clock,
    input wire serial_clock,
    input wire video_locked,
    input wire ds2_dat,
    output wire ds2_clk, ds2_cmd, ds2_att,
{% if sd_spi %}    input wire sd_miso,
    output wire sd_clk, sd_mosi, sd_cs_n,
{% endif %}    output wire [1:0] leds,
    output wire uart_tx,
    output wire flash_clk,
    output wire flash_cs_n,
    output wire flash_mosi,
    output wire sdram_request_valid,
    output wire sdram_request_continuation,
    output wire sdram_next_valid,
    output wire [20:0] sdram_next_address,
    output wire sdram_write,
    output wire [20:0] sdram_address,
    output wire [3:0] sdram_write_mask,
    output wire [63:0] sdram_write_data,
    output wire sdram_write_data_valid,
    output wire [5:0] sdram_words,
    output wire tmds_clk_p,
    output wire tmds_clk_n,
    output wire [2:0] tmds_data_p,
    output wire [2:0] tmds_data_n
);

// No global runtime reset tree. Module declaration initial values are the
// FPGA configuration state. This monotonic gate only releases cold-start work.
wire reset=1'b0;
reg [1:0] cold_ready_sync=0;
reg cold_ready=0;
always @(posedge clk) if(!cold_ready) begin
    cold_ready_sync<={cold_ready_sync[0],sdram_clock_ready && sdram_init_done};
    if(cold_ready_sync[1])cold_ready<=1;
end
// The existing video-domain startup guard sees a monotonic ready flag;
// established lock loss cannot become a hidden runtime pipeline reset.
reg [2:0] video_cold_ready_sync=0;
always @(posedge pixel_clock) if(!video_cold_ready_sync[2])
    video_cold_ready_sync<={video_cold_ready_sync[1:0],video_locked};
wire boot_done,boot_error,boot_load_done;
wire display_started_ack,display_startup_error,display_frame_event;
wire [3:0] boot_error_code;

wire core_instruction_request_valid;
wire [31:0] core_instruction_address;
wire core_instruction_response_ready;
wire core_instruction_request_ready;
wire core_instruction_response_valid;
wire [15:0] core_instruction_data;
wire core_instruction_error;

wire instruction_request_valid;
wire [31:0] instruction_address;
wire instruction_response_ready;
wire instruction_response_valid;
wire [15:0] instruction_data;
wire instruction_error;
wire instruction_request_ready;
wire sysctl_icache_invalidate;
wire sysctl_dcache_invalidate;
wire sysctl_dcache_clean;
wire sysctl_cpu_hold;
wire dcache_maintenance_ready;
wire dcache_maintenance_busy;
wire dcache_maintenance_done;
wire dcache_maintenance_error;
wire dcache_valid_sweep;
wire halted;
wire faulted;
wire [15:0] data_segment;


// There is no instruction overlay or source-selection FIFO.
wire icache_cpu_request_ready;
assign instruction_request_ready=icache_cpu_request_ready;

wire icache_cpu_response_valid;
wire [15:0] icache_cpu_read_data;
wire icache_cpu_error;
wire icache_memory_request_valid;
wire icache_memory_request_ready;
wire [21:0] icache_memory_address;
wire icache_memory_response_valid;
wire [63:0] icache_memory_read_data;
wire icache_memory_error;
wire icache_memory_response_ready;


assign instruction_response_valid=icache_cpu_response_valid;
assign instruction_data=icache_cpu_read_data;
assign instruction_error=icache_cpu_error;

wire core_data_request_valid;
wire core_data_write;
wire [31:0] core_data_address;
wire [15:0] core_data_write_data;
wire core_data_response_ready;
wire core_data_request_ready;
wire core_data_response_valid;
wire [15:0] core_data_read_data;
wire core_data_error;
wire core_data_line_copy_valid;
wire [21:0] core_data_line_copy_source;
wire core_data_line_clean_valid;
wire [21:0] core_data_line_clean_address;
wire dcache_line_copy_ready;

wire [2:0] device_index;
wire [3:0] device_channel;
wire device_read_enable;
wire device_write_enable;
wire [15:0] device_write_data;
wire [15:0] device_read_data;
wire [15:0] sysctl_read_data;
wire [15:0] display_read_data;
wire [15:0] gpu_read_data;
wire [5:0] software_leds;
wire [2:0] watch_device_index;
wire [3:0] watch_device_channel;
wire watch_read_enable;
wire [2:0] device_query_index = watch_read_enable ? watch_device_index : device_index;
wire [3:0] device_query_channel = watch_read_enable ? watch_device_channel : device_channel;
wire device_query_read_enable = device_read_enable || watch_read_enable;
wire device_query_write_enable = device_write_enable && !watch_read_enable;

// Board-only Device0 channel8: synchronized raw buttons (pin88 is bit0).
// Runtime buttons never reset any subsystem; software owns debounce/actions.
reg [1:0] button_meta = 0, button_sync = 0;
always @(posedge clk) begin
    button_meta <= buttons;
    button_sync <= button_meta;
end
wire [15:0] button_read_data = device_query_read_enable &&
    device_query_index == 0 && device_query_channel == 8 ? {14'd0, button_sync} : 16'd0;
wire [15:0] ds2_read_data;
{% if sd_spi %}wire [15:0] sd_read_data;
{% endif %}// Unselected devices read back zero, so the core sees the OR of all buses.
assign device_read_data =
    sysctl_read_data | display_read_data | button_read_data |
    gpu_read_data | ds2_read_data{% if sd_spi %} | sd_read_data{% endif %};
{% if sd_spi %}
// Device1 is a CPU-owned raw SD SPI shifter. The monotonic cold-ready gate
// initializes it before CPU release, without adding a runtime reset tree.
__SD_SPI__ u_sd_spi (
    .clk(clk),.rstn(cold_ready),
    .device_index(device_query_index),.device_channel(device_query_channel),
    .device_read_enable(device_query_read_enable),
    .device_write_enable(device_query_write_enable),
    .device_write_data(device_write_data),.device_read_data(sd_read_data),
    .sd_clk(sd_clk),.sd_mosi(sd_mosi),.sd_cs_n(sd_cs_n),.sd_miso(sd_miso)
);
{% endif %}

// Device 0: cache invalidate pulses, LEDs, and the reporting UART.

wire flash_start;
wire [23:0] flash_length;
wire flash_data_ready;
wire flash_data_valid;
wire [7:0] flash_data;
wire flash_error;

wire dma_memory_request_valid;
wire dma_memory_request_ready;
wire dma_memory_write;
wire [21:0] dma_memory_address;
wire [15:0] dma_memory_write_data;
wire dma_memory_response_ready;
wire dma_memory_response_valid;
wire dma_memory_error;

// Fixed boot owner; every write waits for the real arbiter response.
assign dma_memory_write=1'b1;


wire dcache_cpu_request_ready;
wire dcache_cpu_response_valid;
wire [15:0] dcache_cpu_read_data;
wire dcache_cpu_error;
wire dcache_memory_request_valid;
wire dcache_memory_write;
wire [21:0] dcache_memory_address;
wire [63:0] dcache_memory_write_data;
wire dcache_memory_line;
wire dcache_memory_request_ready;
wire dcache_memory_write_data_ready;
wire dcache_memory_response_valid;
wire [63:0] dcache_memory_read_data;
wire dcache_memory_error;
wire dcache_memory_response_ready;


assign core_data_request_ready = dcache_cpu_request_ready;
assign core_data_response_valid = dcache_cpu_response_valid;
assign core_data_read_data = dcache_cpu_read_data;
assign core_data_error = dcache_cpu_error;

wire [15:0] halt_signal;
wire [7:0] fault_code;
wire [15:0] fault_pc;
wire [15:0] pc;
wire [15:0] code_segment;
wire [31:0] retired_words;




// Boot status is observable without firmware. Software owns LEDs after release.
assign leds=boot_error ? 2'b11 : !boot_done ? 2'b01 : software_leds[1:0];

wire memory_request_valid;
wire memory_write;
wire memory_line;
wire [21:0] memory_address;
wire [1:0] memory_line_count_minus_1;
(* syn_keep = 1 *) wire [63:0] memory_write_data;
wire memory_request_ready;
wire memory_write_data_ready;
wire memory_response_valid;
wire [63:0] memory_read_data;
wire memory_response_last;
wire memory_error;
wire memory_response_ready;

// GPU: device 4 with a command/tile-list read master plus independent
// framebuffer read and write masters.
wire gpu_ro_memory_request_valid;
wire gpu_ro_memory_write;
wire [21:0] gpu_ro_memory_address;
wire [1:0] gpu_ro_memory_line_count_minus_1;
wire [63:0] gpu_ro_memory_write_data;
wire gpu_ro_memory_request_ready;
wire gpu_ro_memory_write_data_ready;
wire gpu_ro_memory_response_valid;
wire [63:0] gpu_ro_memory_read_data;
wire gpu_ro_memory_response_last;
wire gpu_ro_memory_error;
wire gpu_fb_r_memory_request_valid;
wire gpu_fb_r_memory_write;
wire [21:0] gpu_fb_r_memory_address;
wire [1:0] gpu_fb_r_memory_line_count_minus_1;
wire [63:0] gpu_fb_r_memory_write_data;
wire gpu_fb_r_memory_request_ready;
wire gpu_fb_r_memory_write_data_ready;
wire gpu_fb_r_memory_response_valid;
wire [63:0] gpu_fb_r_memory_read_data;
wire gpu_fb_r_memory_response_last;
wire gpu_fb_r_memory_error;
wire gpu_fb_w_memory_request_valid;
wire gpu_fb_w_memory_write;
wire [21:0] gpu_fb_w_memory_address;
wire [1:0] gpu_fb_w_memory_line_count_minus_1;
wire [63:0] gpu_fb_w_memory_write_data;
wire gpu_fb_w_memory_request_ready;
wire gpu_fb_w_memory_write_data_ready;
wire gpu_fb_w_memory_response_valid;
wire [63:0] gpu_fb_w_memory_read_data;
wire gpu_fb_w_memory_response_last;
wire gpu_fb_w_memory_error;

// Display scanout client of the shared SDRAM port. The arbiter gives it strict
// priority; the scanout captures each 64-bit line beat and drains it locally.
// Declared here because the arbiter below already references it.
wire display_memory_request_valid;
wire display_memory_urgent;
wire [21:0] display_memory_address;
wire display_memory_request_ready;
wire display_memory_data_valid;
wire [63:0] display_memory_read_data;
wire display_memory_last;
wire display_memory_error;


wire sdram_lookahead_window;

// Register descriptors at the system boundary. Payload and responses stay
// on their original ordered paths; no payload buffer or RAM is introduced.
wire [2:0] gpu_slot_valid,gpu_slot_write,gpu_slot_ready;
wire [21:0] gpu_slot_address[0:2];wire [1:0] gpu_slot_count[0:2];
CpuV3GpuMemoryRequestSlot gpu_ro_request_slot (
    .clk(clk),.reset(!cold_ready || !boot_done),
    .in_valid(gpu_ro_memory_request_valid),.in_ready(gpu_ro_memory_request_ready),
    .in_write(gpu_ro_memory_write),.in_address(gpu_ro_memory_address),
    .in_count(gpu_ro_memory_line_count_minus_1),
    .out_valid(gpu_slot_valid[0]),.out_ready(gpu_slot_ready[0]),
    .out_write(gpu_slot_write[0]),.out_address(gpu_slot_address[0]),.out_count(gpu_slot_count[0])
);
CpuV3GpuMemoryRequestSlot gpu_fb_r_request_slot (
    .clk(clk),.reset(!cold_ready || !boot_done),
    .in_valid(gpu_fb_r_memory_request_valid),.in_ready(gpu_fb_r_memory_request_ready),
    .in_write(gpu_fb_r_memory_write),.in_address(gpu_fb_r_memory_address),
    .in_count(gpu_fb_r_memory_line_count_minus_1),
    .out_valid(gpu_slot_valid[1]),.out_ready(gpu_slot_ready[1]),
    .out_write(gpu_slot_write[1]),.out_address(gpu_slot_address[1]),.out_count(gpu_slot_count[1])
);
CpuV3GpuMemoryRequestSlot gpu_fb_w_request_slot (
    .clk(clk),.reset(!cold_ready || !boot_done),
    .in_valid(gpu_fb_w_memory_request_valid),.in_ready(gpu_fb_w_memory_request_ready),
    .in_write(gpu_fb_w_memory_write),.in_address(gpu_fb_w_memory_address),
    .in_count(gpu_fb_w_memory_line_count_minus_1),
    .out_valid(gpu_slot_valid[2]),.out_ready(gpu_slot_ready[2]),
    .out_write(gpu_slot_write[2]),.out_address(gpu_slot_address[2]),.out_count(gpu_slot_count[2])
);


// Class is sampled with the arbiter's accepted descriptor; held payload and
// response ownership remain with the active owner until its true terminal.
wire [1:0] memory_chain_class = gpu_slot_valid[0] && gpu_slot_ready[0] ? 2'd1 :
    gpu_slot_valid[2] && gpu_slot_ready[2] ? 2'd2 :
    gpu_slot_valid[1] && gpu_slot_ready[1] ? 2'd3 :
    dcache_memory_request_valid && dcache_memory_request_ready && dcache_memory_write ? 2'd3 : 2'd0;

// Device 3: framebuffer scanout and HDMI TMDS output.



__SHARED_SDRAM_PORT__ u_shared_sdram_port (
    .clk(clk),
    .reset(reset),
    .cpu_request_valid(memory_request_valid),
    .cpu_write(memory_write),
    .cpu_line(memory_line),
    .cpu_address(memory_address),
    .cpu_line_count_minus_1(memory_line_count_minus_1),
    .cpu_chain_class(memory_chain_class),
    .cpu_write_data(memory_write_data),
    .cpu_response_ready(memory_response_ready),
    .controller_read_data(sdram_read_data),
    .controller_read_valid(sdram_read_valid),
    .controller_init_done(sdram_init_done),
    .controller_request_ready(sdram_request_ready),
    .controller_stream_active(sdram_stream_active),
    .controller_write_done(sdram_write_done),
    .controller_request_continuation(sdram_request_continuation),
    .controller_write_data_ready(sdram_write_data_ready),
    .cpu_request_ready(memory_request_ready),
    .cpu_lookahead_window(sdram_lookahead_window),
    .cpu_write_data_ready(memory_write_data_ready),
    .cpu_response_valid(memory_response_valid),
    .cpu_read_data(memory_read_data),
    .cpu_response_last(memory_response_last),
    .cpu_error(memory_error),
    .controller_request_valid(sdram_request_valid),
    .controller_next_valid(sdram_next_valid),
    .controller_next_address(sdram_next_address),
    .controller_write(sdram_write),
    .controller_address(sdram_address),
    .controller_write_mask(sdram_write_mask),
    .controller_write_data(sdram_write_data),
    .controller_write_data_valid(sdram_write_data_valid),
    .controller_words(sdram_words)
);
__SINGLE_BOOT_LOADER__ u_boot_loader (
    .clk(clk),.ready_to_start(cold_ready),
    .flash_ready(1'b1),.flash_data_valid(flash_data_valid),.flash_data(flash_data),
    // Each accepted byte is final on the wire. The loader counts the bytes
    // in its current record and never needs a separate completion cycle.
    .flash_done(flash_data_valid && flash_data_ready),.flash_error(flash_error),
    .memory_request_ready(dma_memory_request_ready),
    .memory_response_valid(dma_memory_response_valid),.memory_error(dma_memory_error),
    .display_started(display_started_ack),.display_error(display_startup_error),
    .cache_ready(!dcache_valid_sweep),.load_done(boot_load_done),
    .flash_start(flash_start),.flash_address(),.flash_length(flash_length),
    .flash_data_ready(flash_data_ready),.memory_request_valid(dma_memory_request_valid),
    .memory_address(dma_memory_address),.memory_write_data(dma_memory_write_data),
    .memory_response_ready(dma_memory_response_ready),
    .done(boot_done),.error(boot_error),.error_code(boot_error_code)
);
__ARBITER__ u_memory_arbiter (
    .lookahead_enable(sdram_lookahead_window),
    .clk(clk),
    .reset(reset),
    .instruction_request_valid(icache_memory_request_valid),
    .instruction_address(icache_memory_address),
    .instruction_response_ready(icache_memory_response_ready),
    .data_request_valid(dcache_memory_request_valid),
    .data_write(dcache_memory_write),
    .data_line(dcache_memory_line),
    .data_address(dcache_memory_address),
    .data_write_data(dcache_memory_write_data),
    .data_response_ready(dcache_memory_response_ready),
    .dma_request_valid(dma_memory_request_valid),
    .dma_write(dma_memory_write),
    .dma_address(dma_memory_address),
    .dma_write_data(dma_memory_write_data),
    .dma_response_ready(dma_memory_response_ready),
    .display_request_valid(display_memory_request_valid),
    .display_address(display_memory_address),
    .display_response_ready(1'b1),
    .gpu_ro_request_valid(gpu_slot_valid[0]),
    .gpu_ro_write(gpu_slot_write[0]),
    .gpu_ro_address(gpu_slot_address[0]),
    .gpu_ro_line_count_minus_1(gpu_slot_count[0]),
    .gpu_ro_write_data(gpu_ro_memory_write_data),
    .gpu_fb_r_request_valid(gpu_slot_valid[1]),
    .gpu_fb_r_write(gpu_slot_write[1]),
    .gpu_fb_r_address(gpu_slot_address[1]),
    .gpu_fb_r_line_count_minus_1(gpu_slot_count[1]),
    .gpu_fb_r_write_data(gpu_fb_r_memory_write_data),
    .gpu_fb_w_request_valid(gpu_slot_valid[2]),
    .gpu_fb_w_write(gpu_slot_write[2]),
    .gpu_fb_w_address(gpu_slot_address[2]),
    .gpu_fb_w_line_count_minus_1(gpu_slot_count[2]),
    .gpu_fb_w_write_data(gpu_fb_w_memory_write_data),
    .memory_request_ready(memory_request_ready),
    .memory_write_data_ready(memory_write_data_ready),
    .memory_response_valid(memory_response_valid),
    .memory_read_data(memory_read_data),
    .memory_response_last(memory_response_last),
    .memory_error(memory_error),
    .instruction_request_ready(icache_memory_request_ready),
    .instruction_response_valid(icache_memory_response_valid),
    .instruction_read_data(icache_memory_read_data),
    .instruction_error(icache_memory_error),
    .data_request_ready(dcache_memory_request_ready),
    .data_write_data_ready(dcache_memory_write_data_ready),
    .data_response_valid(dcache_memory_response_valid),
    .data_read_data(dcache_memory_read_data),
    .data_error(dcache_memory_error),
    .dma_request_ready(dma_memory_request_ready),
    .dma_response_valid(dma_memory_response_valid),
    .dma_read_data(),
    .dma_error(dma_memory_error),
    .display_request_ready(display_memory_request_ready),
    .display_response_valid(display_memory_data_valid),
    .display_read_data(display_memory_read_data),
    .display_response_last(display_memory_last),
    .display_error(display_memory_error),
    .gpu_ro_request_ready(gpu_slot_ready[0]),
    .gpu_ro_write_data_ready(gpu_ro_memory_write_data_ready),
    .gpu_ro_response_valid(gpu_ro_memory_response_valid),
    .gpu_ro_read_data(gpu_ro_memory_read_data),
    .gpu_ro_response_last(gpu_ro_memory_response_last),
    .gpu_ro_error(gpu_ro_memory_error),
    .gpu_fb_r_request_ready(gpu_slot_ready[1]),
    .gpu_fb_r_write_data_ready(gpu_fb_r_memory_write_data_ready),
    .gpu_fb_r_response_valid(gpu_fb_r_memory_response_valid),
    .gpu_fb_r_read_data(gpu_fb_r_memory_read_data),
    .gpu_fb_r_response_last(gpu_fb_r_memory_response_last),
    .gpu_fb_r_error(gpu_fb_r_memory_error),
    .gpu_fb_w_request_ready(gpu_slot_ready[2]),
    .gpu_fb_w_write_data_ready(gpu_fb_w_memory_write_data_ready),
    .gpu_fb_w_response_valid(gpu_fb_w_memory_response_valid),
    .gpu_fb_w_read_data(gpu_fb_w_memory_read_data),
    .gpu_fb_w_response_last(gpu_fb_w_memory_response_last),
    .gpu_fb_w_error(gpu_fb_w_memory_error),
    .memory_request_valid(memory_request_valid),
    .memory_write(memory_write),
    .memory_line(memory_line),
    .memory_address(memory_address),
    .memory_line_count_minus_1(memory_line_count_minus_1),
    .memory_write_data(memory_write_data),
    .memory_response_ready(memory_response_ready)
);
__FLASH_READER__ #(.HALF_PERIOD_CYCLES(__SPI_HALF_PERIOD__)) u_flash (
    .clk(clk),
    .start(flash_start),
    .stop(boot_load_done || boot_error),
    .length(flash_length),
    .data_ready(flash_data_ready),
    .flash_miso(flash_miso),
    .data_valid(flash_data_valid),
    .data(flash_data),
    .error(flash_error),
    .flash_clk(flash_clk),
    .flash_cs_n(flash_cs_n),
    .flash_mosi(flash_mosi)
);
__FRAMEBUFFER_HDMI__ u_display (
    .clk(clk),
    .reset(reset),
    .pixel_clock(pixel_clock),
    .serial_clock(serial_clock),
    .video_locked(video_cold_ready_sync[2]),
    .boot_enable(boot_load_done),.boot_failed(boot_error),
    .started_ack(display_started_ack),.startup_error(display_startup_error),
    .frame_event(display_frame_event),
    .memory_request_ready(display_memory_request_ready),
    .memory_data_valid(display_memory_data_valid),
    .memory_read_data(display_memory_read_data),
    .memory_last(display_memory_last),
    .memory_error(display_memory_error),
    .device_index(device_query_index),
    .device_channel(device_query_channel),
    .device_read_enable(device_query_read_enable),
    .device_write_enable(device_query_write_enable),
    .device_write_data(device_write_data),
    .memory_request_valid(display_memory_request_valid),
    .memory_urgent(display_memory_urgent),
    .memory_address(display_memory_address),
    .underflow(),
    .device_read_data(display_read_data),
    .tmds_clk_p(tmds_clk_p),
    .tmds_clk_n(tmds_clk_n),
    .tmds_data_p(tmds_data_p),
    .tmds_data_n(tmds_data_n)
);
__SYSTEM_CONTROL__ u_sysctl (
    .clk(clk),
    .reset(reset),
    .device_index(device_query_index),
    .device_channel(device_query_channel),
    .device_read_enable(device_query_read_enable),
    .device_write_enable(device_query_write_enable),
    .device_write_data(device_write_data),
    .dcache_maintenance_ready(dcache_maintenance_ready),
    .dcache_maintenance_done(dcache_maintenance_done),
    .dcache_maintenance_error(dcache_maintenance_error),
    .watch_read_data(device_read_data),
    .device_read_data(sysctl_read_data),
    .icache_invalidate(sysctl_icache_invalidate),
    .dcache_invalidate(sysctl_dcache_invalidate),
    .dcache_clean(sysctl_dcache_clean),
    .cpu_hold(sysctl_cpu_hold),
    .watch_device_index(watch_device_index),
    .watch_device_channel(watch_device_channel),
    .watch_read_enable(watch_read_enable),
    .leds(software_leds),
    .uart_tx(uart_tx)
);
__DATA_CACHE__ u_data_cache (
    .clk(clk),
    .reset(reset),
    .clean_all(sysctl_dcache_clean),
    .invalidate_all(sysctl_dcache_invalidate),
    .line_copy_start(core_data_line_copy_valid),
    .line_copy_source(core_data_line_copy_source),

    .line_clean_start(core_data_line_clean_valid),
    .line_clean_address(core_data_line_clean_address),
    .line_copy_ready(dcache_line_copy_ready),
    .cpu_request_valid(core_data_request_valid),
    .cpu_write(core_data_write),
    .cpu_address(core_data_address),
    .cpu_write_data(core_data_write_data),
    .cpu_response_ready(core_data_response_ready),
    .memory_request_ready(dcache_memory_request_ready),
    .memory_write_data_ready(dcache_memory_write_data_ready),
    .memory_response_valid(dcache_memory_response_valid),
    .memory_read_data(dcache_memory_read_data),
    .memory_error(dcache_memory_error),
    .cpu_request_ready(dcache_cpu_request_ready),
    .cpu_response_valid(dcache_cpu_response_valid),
    .cpu_read_data(dcache_cpu_read_data),
    .cpu_error(dcache_cpu_error),
    .memory_request_valid(dcache_memory_request_valid),
    .memory_write(dcache_memory_write),
    .memory_line(dcache_memory_line),
    .memory_address(dcache_memory_address),
    .memory_write_data(dcache_memory_write_data),
    .memory_response_ready(dcache_memory_response_ready),
    .maintenance_ready(dcache_maintenance_ready),
    .maintenance_busy(dcache_maintenance_busy),
    .maintenance_done(dcache_maintenance_done),
    .maintenance_error(dcache_maintenance_error),
    .valid_sweep(dcache_valid_sweep)
);
__DS2__ u_ds2(.clk(clk),.reset(reset),.frame_event(display_frame_event),
 .device_index(device_query_index),.device_channel(device_query_channel),
 .device_read_enable(device_query_read_enable),.device_write_enable(device_query_write_enable),
 .device_write_data(device_write_data),.device_read_data(ds2_read_data),
 .dat(ds2_dat),.ds2_clk(ds2_clk),.cmd(ds2_cmd),.att(ds2_att));
__CACHE__ u_instruction_cache (
    .clk(clk),
    .reset(reset),
    .invalidate_all(sysctl_icache_invalidate),
    .cpu_request_valid(instruction_request_valid),
    .cpu_address(instruction_address),
    .cpu_response_ready(instruction_response_ready),
    .memory_request_ready(icache_memory_request_ready),
    .memory_response_valid(icache_memory_response_valid),
    .memory_read_data(icache_memory_read_data),
    .memory_error(icache_memory_error),
    .cpu_request_ready(icache_cpu_request_ready),
    .cpu_response_valid(icache_cpu_response_valid),
    .cpu_read_data(icache_cpu_read_data),
    .cpu_error(icache_cpu_error),
    .memory_request_valid(icache_memory_request_valid),
    .memory_address(icache_memory_address),
    .memory_response_ready(icache_memory_response_ready)
);
__CPU_V3_CORE__ #(.INITIAL_CODE_SEGMENT(16'd7)) u_core (
    .clk(clk),
    .reset(reset),
    // Maintenance blocks architectural CPU progress only. The D-cache,
    // arbiter, DMA, display, and SDRAM adapter keep using clk normally. The
    // core is also held while the RAM16 valid arrays sweep-clear, because the
    // D-cache cannot accept requests until every stale line is invalid.
    .hold(!boot_done || sysctl_cpu_hold || dcache_valid_sweep),
    .instruction_request_ready(core_instruction_request_ready),
    .instruction_response_valid(core_instruction_response_valid),
    .instruction_data(core_instruction_data),
    .instruction_error(core_instruction_error),
    .data_request_ready(core_data_request_ready),
    .data_response_valid(core_data_response_valid),
    .data_read_data(core_data_read_data),
    .data_error(core_data_error),
    .data_line_copy_ready(dcache_line_copy_ready),
    .data_cache_command_error(dcache_maintenance_error),
    .device_read_data(device_read_data),
    .instruction_request_valid(core_instruction_request_valid),
    .instruction_address(core_instruction_address),
    .instruction_response_ready(core_instruction_response_ready),
    .data_request_valid(core_data_request_valid),
    .data_write(core_data_write),
    .data_address(core_data_address),
    .data_write_data(core_data_write_data),
    .data_response_ready(core_data_response_ready),
    .data_line_copy_valid(core_data_line_copy_valid),
    .data_line_copy_source(core_data_line_copy_source),

    .data_line_clean_valid(core_data_line_clean_valid),
    .data_line_clean_address(core_data_line_clean_address),
    .device_index(device_index),
    .device_channel(device_channel),
    .device_read_enable(device_read_enable),
    .device_write_enable(device_write_enable),
    .device_write_data(device_write_data),
    .halted(halted),
    .halt_signal(halt_signal),
    .fault(faulted),
    .fault_code(fault_code),
    .fault_pc(fault_pc),
    .pc(pc),
    .code_segment(code_segment),
    .data_segment(data_segment),
    .retired_words(retired_words)
);
__FETCH_QUEUE__ u_instruction_fetch_queue (
    .clk(clk),
    .reset(reset),
    .flush(sysctl_icache_invalidate || halted || faulted),
    .core_request_valid(core_instruction_request_valid),
    .core_address(core_instruction_address),
    .core_response_ready(core_instruction_response_ready),
    .memory_request_ready(instruction_request_ready),
    .memory_response_valid(instruction_response_valid),
    .memory_read_data(instruction_data),
    .memory_error(instruction_error),
    .core_request_ready(core_instruction_request_ready),
    .core_response_valid(core_instruction_response_valid),
    .core_read_data(core_instruction_data),
    .core_error(core_instruction_error),
    .memory_request_valid(instruction_request_valid),
    .memory_address(instruction_address),
    .memory_response_ready(instruction_response_ready)
);
__GPU__ u_gpu (
    .clk(clk),
    // GPU state uses synchronous initialization, unlike declaration-initialized CPU state.
    // Reuse the monotonic cold gate; buttons/lock loss never reassert this reset.
    .reset(!cold_ready),
    .device_index(device_query_index),
    .device_channel(device_query_channel),
    .device_read_enable(device_query_read_enable),
    .device_write_enable(device_query_write_enable),
    .device_write_data(device_write_data),
    .gpu_ro_request_ready(gpu_ro_memory_request_ready),
    .gpu_ro_write_data_ready(gpu_ro_memory_write_data_ready),
    .gpu_ro_response_valid(gpu_ro_memory_response_valid),
    .gpu_ro_read_data(gpu_ro_memory_read_data),
    .gpu_ro_response_last(gpu_ro_memory_response_last),
    .gpu_ro_error(gpu_ro_memory_error),
    .gpu_fb_w_request_ready(gpu_fb_w_memory_request_ready),
    .gpu_fb_w_write_data_ready(gpu_fb_w_memory_write_data_ready),
    .gpu_fb_w_response_valid(gpu_fb_w_memory_response_valid),
    .gpu_fb_w_response_last(gpu_fb_w_memory_response_last),
    .gpu_fb_w_error(gpu_fb_w_memory_error),
    .gpu_fb_r_request_ready(gpu_fb_r_memory_request_ready),
    .gpu_fb_r_write_data_ready(gpu_fb_r_memory_write_data_ready),
    .gpu_fb_r_response_valid(gpu_fb_r_memory_response_valid),
    .gpu_fb_r_read_data(gpu_fb_r_memory_read_data),
    .gpu_fb_r_response_last(gpu_fb_r_memory_response_last),
    .gpu_fb_r_error(gpu_fb_r_memory_error),
    .device_read_data(gpu_read_data),
    .gpu_ro_request_valid(gpu_ro_memory_request_valid),
    .gpu_ro_write(gpu_ro_memory_write),
    .gpu_ro_address(gpu_ro_memory_address),
    .gpu_ro_line_count_minus_1(gpu_ro_memory_line_count_minus_1),
    .gpu_ro_write_data(gpu_ro_memory_write_data),
    .gpu_fb_w_request_valid(gpu_fb_w_memory_request_valid),
    .gpu_fb_w_write(gpu_fb_w_memory_write),
    .gpu_fb_w_address(gpu_fb_w_memory_address),
    .gpu_fb_w_line_count_minus_1(gpu_fb_w_memory_line_count_minus_1),
    .gpu_fb_w_write_data(gpu_fb_w_memory_write_data),
    .gpu_fb_r_request_valid(gpu_fb_r_memory_request_valid),
    .gpu_fb_r_write(gpu_fb_r_memory_write),
    .gpu_fb_r_address(gpu_fb_r_memory_address),
    .gpu_fb_r_line_count_minus_1(gpu_fb_r_memory_line_count_minus_1),
    .gpu_fb_r_write_data(gpu_fb_r_memory_write_data)
);
endmodule

// One irrevocable descriptor, one registered address boundary. The GPU master
// owns its payload until the real terminal, independently of this slot.
module CpuV3GpuMemoryRequestSlot(
 input clk,reset,in_valid,in_write,input[21:0]in_address,input[1:0]in_count,
 output in_ready,output reg out_valid=0,output reg out_write=0,
 output reg[21:0]out_address=0,output reg[1:0]out_count=0,input out_ready
);
 assign in_ready=!out_valid&&!reset;
 always @(posedge clk)begin
  if(reset)out_valid<=0;
  else if(in_valid&&in_ready)begin
   out_valid<=1;out_write<=in_write;out_address<=in_address;out_count<=in_count;
  end else if(out_valid&&out_ready)out_valid<=0;
 end
endmodule
