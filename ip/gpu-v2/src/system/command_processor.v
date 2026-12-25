// Sequential 32-bit CP; input RAM Q is consumed before yielding to V/T.
module gpu_command_processor(
 input clk,reset,ce,abort,load_count,submit,input[15:0]control_data,
 output submit_ready,output reg busy,output stop,
 input render_idle,render_fault,memory_busy,meshlet_ready,meshlet_done,
 output start,output draw_slot,
 output cp_re,output[8:0]cp_addr,input[63:0]cp_q,input cp_ready,
 output cache_valid,input cache_ready,output[21:0]cache_source,output cache_bank,
 input cache_done,cache_done_bank,
 output work_valid,input work_ready,output work_mesh,output[21:0]work_source,
 output[6:0]work_destination,output[1:0]work_size,output[2:0]work_blocks,output work_slot,
 input work_busy,dma_idle,dma_fault,mesh_loading,mesh_begin,mesh_done,mesh_slot,mesh_begin_slot,mesh_done_slot,
 input local_done,input[8:0]local_span,
 input header_we,header_slot,input[63:0]header_data,
`ifdef GPU_V2_CONTROL_UPLOAD
 output [6:0]draw_entry,
`endif
 output reg[31:0]cfg_far_z,output reg[15:0]texture_base,output reg[3:0]texture_n,output reg[1:0]texture_min_n,
 output reg texture_mip,texture_rgba4444,texture_clamp,texture_fb400240,output reg[1:0]texture_filter,
 output reg signed[7:0]cfg_lod_bias,output reg draw_unlit,
 output reg[13:0]color_base,depth_base,output reg[31:0]mesh_color,output reg world_transform,
 output reg[23:0]specular,
 output reg[2:0]depth_func,output reg depth_write,blend,output texture_invalidate,
 output reg[15:0]context_epoch,output reg[1:0]context_mode,output reg[4:0]context_code,
 output reg signed[15:0]light_x,light_y,light_z,ray_x,ray_y,ray_k,
 output reg[8:0]ambient,directional,output flush_request,input flush_complete,
 input prepared_light_we,prepared_light_select,input[8:0]prepared_light_data,
 output clear_active,clear_request,output[31:0]clear_address,output[15:0]clear_value,
 input clear_ready,clear_complete,clear_ok,
 output ui_start,input ui_done,output[9:0]ui_first,ui_last,
 output store_valid,output[5:0]store_word,output copy_active,copy_request,copy_write,output reg[13:0]copy_address,input copy_ready,copy_complete
);
 localparam NOP=0,DMA_LOCAL=1,DMA_MESHLET=2,DRAW=3,WAIT=4,SET_GLOBAL=5,SET_RENDER=6,FLUSH=7,CLEAR=8,TEX_INVALIDATE=9,SET_TARGET=10,UI_GRID=11,MEMCPY=12,DMA_STORE=13,END=15;
 localparam IDLE=0,FETCH=1,EXEC=2,DRAW_WAIT=3,APPLY_R=4,APPLY_W=5,
  WAITING=7,FLUSHING=8,ENDING=9,FAILED=10,LATCH=11,CLEAR_REQUEST=12,CLEAR_WAIT=13,CLEAR_DONE=14,
  COLOR_R=15,COLOR_W=16,DRAW_START=17,UI_WAIT=18,
  COPY_ADDRESS=19,COPY_REQUEST=20,COPY_WAIT=21,COPY_DONE=22,
  TABLE_LOAD=23,TABLE_READ=24,TABLE_LATCH=25,STORE_R=26,STORE_W=27;
 reg[4:0]state;
 reg failed,all_fence,global_valid,render_valid,stored,target_valid;
 reg[5:0]pc;reg[15:0]fetch_line;reg[9:0]fetch_left;
 // The right-aligned table advances to an overflow bit after its last entry.
 reg segmented;
 reg[5:0]segment_cursor;
 reg[4:0]segment_tail;
`ifndef SYNTHESIS
 reg[16:0]diagnostic_pc,limit;reg count_seen;
`endif
 reg fetch_bank,cache_inflight;reg[1:0]cache_pages,page_valid;
 // Simulation proof only. Hardware relies on ordered retirement and the
 // driver's ownership contract, never a per-slot hardware scoreboard.
`ifndef SYNTHESIS
 reg[115:66] local_valid;
 // DMA_MESHLET encodes the last payload sector. A previous, longer upload
 // to this page must not make out-of-range embedded constants look valid.
 reg[2:0] last_sector[0:1];
 always @(posedge clk)if(!reset&&ce&&work_valid&&work_ready&&work_mesh)
  last_sector[work_slot]<=work_blocks;
 wire[6:0] first_slot=local_span[8:2];
 always @(posedge clk)begin
  if(reset||(submit&&submit_ready))local_valid<=0;
  else if(local_done)case(local_span[1:0])
   0:local_valid[first_slot]<=1;
   1:local_valid[first_slot+:2]<=3;
   2:local_valid[first_slot+:4]<=15;
  endcase
  else if(ce&&start&&meshlet_ready&&world_transform)local_valid[91:88]<=0;
 end
`endif
 reg[9:0]page_uniform;
 reg[1:0]object_index;
 reg[31:0]command;
 reg[1:0]clear_flight;reg clear_offer;
 wire[31:0]read_word=((state==LATCH&&pc[0])||(state==TABLE_LATCH&&segment_cursor[0]))?
  cp_q[63:32]:cp_q[31:0];
 wire descriptor_latched=ce&&!stop&&state==TABLE_LATCH;
 wire[8:0]page_count_minus_one=descriptor_latched?{3'd0,read_word[31:26]}:control_data[13:5];
 // The last page request toggles fetch_bank. The preceding page may still
 // execute, so a matching slot alone cannot retire the slice.
 wire segment_end=segmented&&fetch_left==0&&pc[5]!=fetch_bank&&pc[4:0]==segment_tail;
 wire[3:0]opcode=command[31:28];
`ifdef GPU_V2_CONTROL_UPLOAD
 // The command is held through DRAW_WAIT. Only the resume address
 // needs local staging on the return path from the Matrix program.
 reg [5:0] resume_entry;
 always @(posedge clk)if(ce&&state==COLOR_W)resume_entry<=command[8:3];
 assign draw_entry={command[9],resume_entry};
`endif
 wire[1:0]wait_mask=command[1:0];
 wire apply_render=opcode==SET_RENDER;
 wire extended_state=command[7];
 wire[1:0]render_index=object_index-{1'b0,extended_state};
 wire[6:0]destination=command[9:3];wire[1:0]size=command[2:1];
 // Check only the low address window that can cross the physical limit.
 // Size codes describe one, two or four 32-byte blocks.
 wire local_source_overflow=(&command[27:12])&&
  ((size==1&&(&command[11:10]))||(size==2&&(|command[11:10])));
 wire local_aligned=(size==0)||(size==1&&!command[10])||(size==2&&command[11:10]==0);
 // Shared scratch is one range of 32-byte slots, independent of content.
 wire local_legal=!command[0]&&size!=3&&local_aligned&&!local_source_overflow&&
  destination>=66&&({1'b0,destination}+(8'd1<<size))<=116;
 wire[4:0]mesh_tail={1'b0,command[15:12]}+{2'b0,command[3:1]}+5'd1;
 wire mesh_legal=command[11:4]==0&&(!(&command[27:16])||!mesh_tail[4]);
 wire object_slot=command[6:0]>=66&&command[6:0]<116;
 wire object_legal=object_slot&&command[27:8]==0&&
  (!extended_state||opcode==SET_GLOBAL||apply_render)&&
  !(opcode==SET_GLOBAL&&!extended_state&&command[6:0]==115);
 assign stop=abort||failed;
 assign submit_ready=!busy&&!failed&&!abort;
 assign cache_valid=busy&&!stop&&state!=ENDING&&state!=UI_WAIT&&
  !(opcode==UI_GRID&&(state==EXEC||state==APPLY_R||state==APPLY_W))&&fetch_left!=0&&!cache_inflight&&!cache_pages[fetch_bank];
 wire cache_table=state==TABLE_LOAD;
 assign cache_source={fetch_line,5'd0,cache_table};assign cache_bank=fetch_bank;
 assign cp_re=!stop&&((state==FETCH&&cache_pages[pc[5]])||state==APPLY_R||state==COLOR_R||state==TABLE_READ||state==STORE_R);
 // Resolve the mesh-relative block at DMA time, before the color read.
`ifdef GPU_V2_CONTROL_UPLOAD
 wire[4:0] header_block={header_data[20],header_data[20]?header_data[19]:header_slot,header_data[18:16]};
`else
 wire[4:0] header_block={3'b101,header_data[17:16]};
`endif
 wire[4:0] draw_block=command[0]?page_uniform[9:5]:page_uniform[4:0];
 assign cp_addr=state==STORE_R?command[8:0]:state==COLOR_R?{draw_block,command[1]?4'b1111:4'b1011}:
  state==APPLY_R?{command[6:0],object_index}:
  state==TABLE_READ?{5'b11101,segment_cursor[4:1]}:{4'b1111,pc[5],pc[4:1]};
 // DRAW_WAIT retires geometry before another command executes. WAIT(3)
 // fences prior work. A program DMA keeps draw_inputs false until retirement.
 assign work_valid=state==EXEC&&!stop&&(opcode==DMA_LOCAL||opcode==DMA_MESHLET);
 assign work_mesh=opcode==DMA_MESHLET;
 assign work_source=work_mesh?{command[27:12],6'd0}:{command[27:10],4'd0};
 assign work_destination=destination;assign work_size=size;assign work_blocks=command[3:1];assign work_slot=command[0];
 wire draw_bindings=global_valid&&render_valid;
 wire draw_inputs=page_valid[command[0]]&&(!work_busy||(mesh_loading&&mesh_slot!=command[0]));
 assign start=state==DRAW_START&&draw_inputs&&!stop;
 assign draw_slot=command[0];
 assign texture_invalidate=ce&&!stop&&state==EXEC&&opcode==TEX_INVALIDATE;
 assign flush_request=state==FLUSHING&&!stop;
 // CLEAR names the current plane and carries its repeated value directly.
 // Reuse reserved instruction bits as the sole 0..1499 sector cursor.
 assign clear_active=state==CLEAR_REQUEST||state==CLEAR_WAIT;
 assign clear_request=clear_offer;
 wire[10:0]clear_sector=command[27:17];
 wire[6:0]clear_page=(command[16]?depth_base[13:7]:color_base[13:7])+{5'd0,clear_sector[10:9]};
 assign clear_address={9'd0,clear_page,clear_sector[8:0],7'd0};
 assign clear_value=command[15:0];
 assign ui_start=ce&&!stop&&state==APPLY_W&&opcode==UI_GRID;
 // The instruction remains resident throughout UI_WAIT; no extra range FFs.
 assign ui_first=command[27]?command[16:7]:10'd0;
 assign ui_last=command[27]?command[26:17]:10'd749;
 // Q retains the descriptor; reserved instruction bits hold the sole cursor.
 // Stream one aligned scratch block through the existing UI line, then
 // publish it as the write half of MEMCPY. No descriptor or payload FIFO.
 assign store_valid=ce&&!stop&&state==STORE_W;
 assign store_word=command[5:0];
 assign copy_active=state==STORE_R||state==STORE_W||state==COPY_ADDRESS||state==COPY_REQUEST||state==COPY_WAIT;
 assign copy_request=!stop&&state==COPY_REQUEST;
 assign copy_write=object_index[1];
 wire[10:0]copy_block=clear_sector;
 wire[13:0]copy_base=copy_write?cp_q[27:14]:cp_q[13:0];
 wire[14:0]copy_source_end={1'b0,cp_q[13:0]}+{4'd0,cp_q[38:28]}+15'd1;
 wire[14:0]copy_destination_end={1'b0,cp_q[27:14]}+{4'd0,cp_q[38:28]}+15'd1;
 wire waits_done=(!wait_mask[0]||!work_busy)&&(!wait_mask[1]||render_idle);
 reg object_bad;
 always @*begin
  object_bad=0;
  if(opcode==SET_TARGET)object_bad=cp_q[63:28]!=0||(|cp_q[6:0])||(|cp_q[20:14])||cp_q[13:0]>15984||cp_q[27:14]>15984||
   !(({1'b0,cp_q[13:0]}+15'd400<={1'b0,cp_q[27:14]})||({1'b0,cp_q[27:14]}+15'd400<={1'b0,cp_q[13:0]}));
  else if(opcode==MEMCPY)object_bad=cp_q[63:39]!=0||copy_source_end>16384||copy_destination_end>16384||
   !((copy_source_end<={1'b0,cp_q[27:14]})||(copy_destination_end<={1'b0,cp_q[13:0]}));
  else if(apply_render)case(render_index)
   0:object_bad=cp_q[63:56]!=0||(cp_q[23]&&(cp_q[19:16]!=9||cp_q[20]||cp_q[22:21]>1||cp_q[31:24]!=0||cp_q[8:0]!=0||cp_q[15:0]>16'd63488)); // Fixed view ABI; ordinary POT fields retain their contract.
   1:object_bad=extended_state?
    (cp_q[31:16]!=0||cp_q[7:6]!=0||cp_q[63:32]!=0):
    (cp_q[31:6]!=0||cp_q[63:40]!=0);
   2:object_bad=cp_q[47:39]!=0||cp_q[38:34]>16;
   default:object_bad=1;
  endcase else case(object_index)
   0:object_bad=cp_q[31:0]==0||cp_q[31:0]>=200*65536;
   1:begin end
   2:object_bad=(cp_q[31:0]&32'hfe00fe00)!=0||cp_q[8:0]>256||cp_q[24:16]>256||cp_q[47:39]!=0||cp_q[38:34]>16;
   default:object_bad=cp_q!=0;
  endcase
 end
 task fail;begin
  failed<=1;if(!clear_active&&(!copy_active||state==STORE_R||state==STORE_W))state<=FAILED;fetch_left<=0;
 end endtask
 // This edge-local flag shares the PC and page updates across all opcodes.
 reg retire_instruction;
 task advance;begin retire_instruction=1;end endtask
 always @(posedge clk)begin
  retire_instruction=0;
  if(reset)begin
   state<=IDLE;command<=0;clear_flight<=0;clear_offer<=0;failed<=0;busy<=0;
   all_fence<=0;global_valid<=0;render_valid<=0;stored<=0;target_valid<=0;pc<=0;
   segmented<=0;segment_cursor<=0;segment_tail<=0;
`ifndef SYNTHESIS
   diagnostic_pc<=0;limit<=0;count_seen<=0;
`endif
   color_base<=0;depth_base<=0;mesh_color<=32'hffffffff;world_transform<=0;
   fetch_line<=0;fetch_left<=0;fetch_bank<=0;cache_inflight<=0;cache_pages<=0;page_valid<=0;
   page_uniform<=0;object_index<=0;
   cfg_far_z<=0;texture_base<=0;texture_n<=0;texture_min_n<=0;texture_mip<=0;texture_rgba4444<=0;texture_clamp<=0;texture_fb400240<=0;texture_filter<=0;cfg_lod_bias<=0;
   draw_unlit<=0;specular<=0;depth_func<=0;depth_write<=0;blend<=0;
   context_epoch<=0;context_mode<=0;context_code<=0;light_x<=0;light_y<=0;light_z<=0;
   ray_x<=0;ray_y<=0;ray_k<=0;ambient<=0;directional<=0;
  end else begin
   // Device writes are wall-clock events: a one-cycle SEND survives CE0.
   if(load_count&&submit_ready)begin
    segmented<=control_data[15];
    segment_cursor<={1'b0,~control_data[4:0]};
`ifndef SYNTHESIS
    limit<={1'b0,control_data[13:0],2'b00}+17'd4;count_seen<=1;
`endif
   end
   if(cache_valid&&cache_ready)begin
    cache_inflight<=1;fetch_line<=fetch_line+1'b1;fetch_left<=fetch_left-1'b1;
    if(!cache_table)fetch_bank<=!fetch_bank;
   end
   if((load_count&&submit_ready)||descriptor_latched)
    fetch_left<={1'b0,page_count_minus_one}+10'd1;
   if(cache_done)begin
    cache_inflight<=0;
    if(cache_table)state<=TABLE_READ;
    else cache_pages[cache_done_bank]<=1;
   end
   if(mesh_begin)page_valid[mesh_begin_slot]<=0;
   if(mesh_done)page_valid[mesh_done_slot]<=1;
   if(header_we)begin
    if(header_slot)page_uniform[9:5]<=header_block;
    else page_uniform[4:0]<=header_block;
   end
   if(busy&&state==ENDING&&render_idle&&dma_idle&&!memory_busy)begin busy<=0;state<=IDLE;end
   if(submit&&submit_ready)begin
     busy<=1;pc<=0;
`ifndef SYNTHESIS
     diagnostic_pc<=0;count_seen<=0;
`endif
     fetch_line<=control_data;
     fetch_bank<=0;cache_inflight<=0;cache_pages<=0;page_valid<=0;
     all_fence<=0;global_valid<=0;render_valid<=0;stored<=0;target_valid<=0;
     state<=segmented?TABLE_LOAD:FETCH;
    end
   else if(ce&&!stop)case(state)
    FETCH:if(cache_pages[pc[5]]&&cp_ready)state<=LATCH;
    TABLE_READ:if(cp_ready)state<=TABLE_LATCH;
    TABLE_LATCH:begin
     fetch_line<=read_word[15:0];
     pc<={fetch_bank,read_word[20:16]};segment_tail<=read_word[25:21];
     segment_cursor<=segment_cursor+1'b1;state<=FETCH;
`ifndef SYNTHESIS
     diagnostic_pc<={10'd0,read_word[20:16],2'b00};
     limit<={4'd0,read_word[31:26],read_word[25:21],2'b00}+17'd4;
`endif
    end
    LATCH:begin command<=read_word;state<=EXEC;end
    EXEC:case(opcode)
     NOP:advance();
     DMA_LOCAL,DMA_MESHLET:if(work_ready)advance();
     DRAW:if(draw_inputs)state<=COLOR_R;
     WAIT:state<=WAITING;
     SET_GLOBAL,SET_RENDER,SET_TARGET:begin object_index<={1'b0,apply_render&&extended_state};state<=APPLY_R;end
     DMA_STORE:if(dma_idle)begin copy_address<=command[22:9];object_index<=2;state<=STORE_R;end
     UI_GRID,MEMCPY:if(dma_idle)begin object_index<=0;state<=APPLY_R;end
     CLEAR:begin clear_flight<=0;clear_offer<=0;state<=CLEAR_REQUEST;end
     FLUSH:state<=FLUSHING;
     TEX_INVALIDATE:advance();
     END:if(segmented&&!segment_end)fail();
     else if(segmented&&!segment_cursor[5])advance();
     else begin fetch_left<=0;state<=ENDING;end
     default:advance();
    endcase
    STORE_R:if(cp_ready)state<=STORE_W;
    STORE_W:begin
     command[5:0]<=command[5:0]+1'b1;
     state<=(&command[5:0])?COPY_REQUEST:STORE_R;
    end
    COLOR_R:if(cp_ready)state<=COLOR_W;
    COLOR_W:begin mesh_color<=cp_q[31:0];world_transform<=command[1];state<=DRAW_START;end
    DRAW_START:if(start&&meshlet_ready)begin
     all_fence<=0;stored<=0;state<=DRAW_WAIT;
    end
    DRAW_WAIT:if(meshlet_done)advance();
    WAITING:if(waits_done)begin if(wait_mask[1])all_fence<=1;advance();end
    APPLY_R:if(cp_ready)state<=APPLY_W;
    APPLY_W:if(opcode==MEMCPY)state<=COPY_ADDRESS;
    else if(opcode==UI_GRID)begin page_valid<=0;state<=UI_WAIT;end
    else if(opcode==SET_TARGET)begin
     color_base<={cp_q[13:7],7'd0};depth_base<={cp_q[27:21],7'd0};target_valid<=1;stored<=0;advance();
    end else begin
     if(apply_render)case(render_index)
      0:begin texture_base<=cp_q[15:0];texture_n<=cp_q[19:16];texture_min_n<=cp_q[27:26];texture_mip<=cp_q[20];texture_rgba4444<=cp_q[24];texture_clamp<=cp_q[25];texture_fb400240<=cp_q[23];texture_filter<=cp_q[22:21];
       specular<=cp_q[55:32];end
      1:begin depth_func<=cp_q[2:0];depth_write<=cp_q[3];blend<=cp_q[4];draw_unlit<=cp_q[5];
       if(extended_state)begin cfg_lod_bias<=cp_q[15:8];end
       else cfg_lod_bias<=cp_q[39:32];end
      2:begin context_mode<=cp_q[33:32];context_code<=cp_q[38:34];context_epoch<=cp_q[63:48];end
      default:begin end
     endcase else case(object_index)
      0:begin cfg_far_z<=cp_q[31:0];light_x<=cp_q[47:32];light_y<=cp_q[63:48];end
      1:begin light_z<=cp_q[15:0];ray_x<=cp_q[31:16];ray_y<=cp_q[47:32];ray_k<=cp_q[63:48];end
      2:begin ambient<=cp_q[8:0];directional<=cp_q[24:16];context_mode<=cp_q[33:32];context_code<=cp_q[38:34];context_epoch<=cp_q[63:48];end
      default:begin end
     endcase
     if(object_index==(apply_render?(extended_state?2'd3:2'd1):(extended_state?2'd1:2'd2)))begin
      if(apply_render)render_valid<=1;else global_valid<=1;advance();
     end else begin object_index<=object_index+1'b1;state<=APPLY_R;end
    end
    FLUSHING:if(flush_complete)begin stored<=1;advance();end
    CLEAR_DONE:advance();
    COPY_DONE:advance();
    UI_WAIT:if(ui_done)advance();
    default:begin end
   endcase
   if(retire_instruction)begin
    if(pc[4:0]==31||segment_end)cache_pages[pc[5]]<=0;
    pc<=pc+1'b1;state<=segment_end?TABLE_READ:FETCH;
    if(segment_end&&segment_cursor[5])fail(); // The final slice must execute END.
`ifndef SYNTHESIS
    diagnostic_pc<=diagnostic_pc+17'd4;
`endif
   end
   // Accepted physical work follows wall time, including CE0 and failure.
   // A presented request is never withdrawn by abort; stop after its terminal.
   if(state==CLEAR_REQUEST&&!clear_offer&&clear_flight<2&&!stop)clear_offer<=1;
   if(clear_offer&&clear_ready)begin
    clear_offer<=0;
    if(clear_sector==1599||stop)state<=CLEAR_WAIT;
    else command[27:17]<=clear_sector+1'b1;
   end
   case({clear_offer&&clear_ready,clear_active&&clear_complete})
    2'b10:clear_flight<=clear_flight+1'b1;
    2'b01:clear_flight<=clear_flight-1'b1;
   endcase
   if(clear_active&&stop&&!clear_offer)state<=CLEAR_WAIT;
   if(state==CLEAR_WAIT&&!clear_offer&&(clear_flight==0||(clear_flight==1&&clear_complete)))state<=stop?FAILED:CLEAR_DONE;
   // Local maintenance requests are accepted atomically. Once accepted, keep
   // mode/address resident until all physical responses drain, including CE0.
   if(state==COPY_ADDRESS)begin
    if(stop)state<=FAILED;
    else begin copy_address<=copy_base+{3'd0,copy_block};state<=COPY_REQUEST;end
   end
   if(state==COPY_REQUEST&&copy_ready)state<=stop?FAILED:COPY_WAIT;
   if(state==COPY_WAIT&&copy_complete)begin
    if(object_index==0)object_index<=1; // First of two read-half terminals.
    else if(stop)state<=FAILED;
    else if(!object_index[1])begin object_index<=2;state<=COPY_ADDRESS;end
    else if(opcode==DMA_STORE||copy_block==cp_q[38:28])state<=COPY_DONE;
    else begin
     command[27:17]<=clear_sector+1'b1;object_index<=0;state<=COPY_ADDRESS;
    end
   end
   if(busy&&abort)fail();
   if(ce&&!stop&&prepared_light_we)begin
    if(prepared_light_select)directional<=prepared_light_data;else ambient<=prepared_light_data;
   end
  end
 end
`ifndef SYNTHESIS
 always @(posedge clk)if(!reset)begin
  if(load_count&&(!submit_ready||control_data[14]||(control_data[15]&&control_data[13:5]!=0)))
   $fatal(1,"CP count SEND contract");
  if(submit&&(!submit_ready||!count_seen||({1'b0,control_data}+fetch_left)>17'd65536))$fatal(1,"CP base SEND contract");
  if(ce&&!stop&&state==FETCH&&diagnostic_pc>=limit)$fatal(1,"CP missing END");
  if(ce&&!stop&&state==TABLE_LATCH&&
    ((read_word[31:26]==0&&read_word[20:16]>read_word[25:21])||
     ({1'b0,read_word[15:0]}+{11'd0,read_word[31:26]}+17'd1)>17'd65536))
   $fatal(1,"CP segment descriptor contract");
  if(ce&&!stop&&state==EXEC)case(opcode)
   NOP:if(command[27:0]!=0)$fatal(1,"CP NOP encoding");
`ifdef GPU_V2_CONTROL_UPLOAD
   DMA_LOCAL:if(size==3)begin
    if(command[11:10]!=0||destination[1:0]!=0||command[0]||!all_fence)
     $fatal(1,"CP program DMA alignment or missing render fence");
   end else if(!local_legal)$fatal(1,"CP local DMA contract");
`else
   DMA_LOCAL:if(!local_legal)$fatal(1,"CP local DMA contract");
`endif
   DMA_MESHLET:if(!mesh_legal)$fatal(1,"CP mesh DMA contract");
`ifdef GPU_V2_CONTROL_UPLOAD
   DRAW:if(command[27:10]!=0||(command[9]&&!command[1])||(!command[8]&&command[7:3]!=0)||
    command[2]||!draw_bindings||!target_valid)$fatal(1,"CP DRAW contract");
`else
   DRAW:if(command[27:3]!=0||command[2]||!draw_bindings||!target_valid)$fatal(1,"CP DRAW contract");
`endif
   WAIT:if(command[27:2]!=0)$fatal(1,"CP WAIT encoding");
   SET_GLOBAL,SET_RENDER:if(!object_legal||!all_fence||!render_idle||work_busy)$fatal(1,"CP state command contract");
   CLEAR:if(command[27:17]!=0||!target_valid||!all_fence||!render_idle||work_busy)$fatal(1,"CP plane CLEAR contract");
   SET_TARGET:if(!object_legal||!all_fence||!stored||!render_idle||work_busy)$fatal(1,"CP target drain contract");
   UI_GRID:if(!object_slot||ui_first>ui_last||ui_last>=750||
    (!command[27]&&command[26:7]!=0)||!all_fence||!stored||!render_idle||work_busy||!target_valid)$fatal(1,"CP UI drain contract");
   DMA_STORE:if(command[27:23]!=0||command[5:0]!=0||command[8:6]==7||!all_fence||!stored||!render_idle||work_busy)$fatal(1,"CP DMA_STORE contract");
   MEMCPY:if(!object_legal||!all_fence||!stored||!render_idle||work_busy)$fatal(1,"CP MEMCPY drain contract");
   FLUSH,TEX_INVALIDATE:if(command[27:0]!=0||!all_fence||!render_idle||work_busy)$fatal(1,"CP drain contract");
   END:if(command[27:0]!=0||diagnostic_pc+17'd4!=limit||
     ((!segmented||segment_cursor[5])&&(!stored||!all_fence||work_busy)))
    $fatal(1,"CP END contract");
   default:$fatal(1,"CP opcode contract");
  endcase
  if(ce&&!stop&&state==APPLY_W&&opcode!=UI_GRID&&object_bad)$fatal(1,"CP state data contract");
  if(ui_start&&cp_q[63:23]!=0)$fatal(1,"CP UI descriptor");
  if(ce&&!stop&&state==COLOR_W&&!command[1]&&cp_q[63:32]!=0)$fatal(1,"CP mesh color encoding");
  if(ce&&!stop&&state==COLOR_R&&draw_block<16&&draw_block[2:0]>last_sector[command[0]])
   $fatal(1,"embedded constants exceed mesh payload");
  if(ce&&!stop&&state==COLOR_R&&draw_block>=17&&
    local_valid[draw_block*4+:4]!=4'hf)$fatal(1,"missing draw constants");
  if(ce&&!stop&&state==COLOR_W&&command[1]&&
    (local_valid[95:92]!=4'hf||draw_block==22||draw_block==23))$fatal(1,"CP world/view bindings");
  if(clear_active&&clear_complete&&!clear_ok)$fatal(1,"CP CLEAR memory response");
  if(busy&&!abort&&!failed&&(render_fault||dma_fault))$fatal(1,"CP downstream contract");
  if(ce&&start&&meshlet_ready&&work_busy&&(!mesh_loading||mesh_slot==draw_slot))$fatal(1,"DRAW overlaps DMA writer");
 end
 reg[63:0]copy_descriptor;
 always @(posedge clk)begin
  if(ce&&!stop&&state==APPLY_W&&opcode==MEMCPY)copy_descriptor<=cp_q;
  if(!reset&&copy_active&&opcode==MEMCPY&&cp_q!==copy_descriptor)$fatal(1,"CP MEMCPY descriptor Q changed");
 end
`endif
endmodule
