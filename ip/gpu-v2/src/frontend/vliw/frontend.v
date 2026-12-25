// The command factory selects trusted inputs explicitly; standalone exports stay checked.
`ifdef GPU_V2_TRUSTED_FRONTEND
`define FRONTEND_CLEAR_ERROR begin end
`ifndef SYNTHESIS
`define FRONTEND_WRITE_ERROR(value) begin if(!reset&&((value)!=0))$fatal(1,"GPU contract: error");end
`else
`define FRONTEND_WRITE_ERROR(value) begin end
`endif
`else
`define FRONTEND_CLEAR_ERROR error<=0;
`define FRONTEND_WRITE_ERROR(value) error<=value;
`endif
`ifdef GPU_V2_TRUSTED_FRONTEND
`define FRONTEND_CAPACITY_INVALID 1'b0
`else
`define FRONTEND_CAPACITY_INVALID vertex_count+published_vertices>64
`endif
// Original V/T arithmetic calendar; normals travel once as packed S12F10.
// 同一ROM、RF与双DSP，V/T分时；所有状态变更均采样旧值。
module shared_frontend #(parameter RESULT_COMPACT=0,parameter SP_COMPACT=0,parameter SOURCE_READ=0,parameter BOUNDS_CULL=0,
 parameter TRIANGLE_SLOT_BITS=4,parameter WORLD_PREPARE=0)(
`ifdef GPU_V2_COMMAND_PORTS
 input[31:0]mesh_color,
 output prepared_light_we,prepared_light_select,output[8:0]prepared_light_data,
`endif

 input clk,reset,ce,start_v,start_t,meshlet_reset,
 input [6:0] vertex_count,input [5:0] uniform_base,input [8:0] config_base,
 input world_transform,
 input [9:0] vertex_base,input [31:0] triangle_descriptor,input cull_negative,
`ifdef GPU_V2_CONTROL_UPLOAD
 input program_we,input [6:0]draw_entry,
`endif
 input dma_we,input [9:0] dma_addr,input [63:0] dma_data,input output_ready,
 input packet_ready,word_ready,
 output reg busy,done_v,done_t,output reg [2:0] error,
 output reg [6:0] published_vertices,
 output wire packet_valid,output wire [31:0] descriptor,
 output wire word_valid,output reg [4:0] word_index,output reg [53:0] word_data,
 output wire dma_ready,output wire emit_valid,output wire [9:0] emit_addr,output wire [35:0] emit_data,
 input source_re,input [9:0] source_addr,output [63:0] source_data,
 output source_ready,triangle_ready,meshlet_ready,drained
);
 wire[8:0]t32_next,t32_paddr;wire t32_pos_re,t32_re,t32_we,t32_rfwe,t32_mul,t32_accwe,t32_out,t32_publish,t32_done,t32_negative,t32_constant,t32_clear,t32_capture;
 wire[3:0]t32_ra,t32_wa,t32_rfaa,t32_rfba,t32_rfwa,t32_row;
 wire[31:0]t32_rfwd,t32_a;wire[35:0]t32_wd,t32_b;
 wire[53:0]t32_accwd,t32_data,t32_c;
 reg [8:0] pc;reg [6:0] remaining;reg [5:0] ub;reg [8:0] cb;
 reg [10:0] vp;reg [9:0] op;reg [5:0] vid;reg [2:0] vfield;reg triangle_mode;
 reg [17:0] refs;reg cull;reg [31:0] building_desc;

 // Shared eligibility flag. Test and flow control work at any vertex PC.
 reg bounds_safe;
 localparam TRIANGLE_SLOTS=1<<TRIANGLE_SLOT_BITS;
 reg [TRIANGLE_SLOT_BITS:0] produced,consumed;
 wire[TRIANGLE_SLOT_BITS-1:0]write_slot=produced[TRIANGLE_SLOT_BITS-1:0];
 wire[TRIANGLE_SLOT_BITS-1:0]read_slot=consumed[TRIANGLE_SLOT_BITS-1:0];
 wire[TRIANGLE_SLOT_BITS:0]count=produced-consumed;
 wire queue_empty=produced==consumed;
 wire queue_full=(produced[TRIANGLE_SLOT_BITS]!=consumed[TRIANGLE_SLOT_BITS])&&write_slot==read_slot;
 reg vertex_epoch;wire export_epoch;
`ifdef GPU_V2_COMMAND_PORTS
 reg[31:0]epoch_color[0:1];
 wire[31:0]export_color=epoch_color[export_epoch];
`endif

 // At most two consecutive meshlets own attributes. FIFO order makes the
 // alternate epoch free once the head reaches this epoch, or the FIFO empties.
 assign meshlet_ready=!busy&&!reset&&(queue_empty||export_epoch==vertex_epoch);
 // 位置与导出数据分bank：两个独立同步Q，导出背压不会保持位置口。
 localparam Q_EMPTY=1'b0,Q_DATA=1'b1;
 reg result_owner;reg [4:0] response_index,fetch_index;
 reg export_valid;reg [1:0] import_state;
 wire [35:0] pq,export_q;wire [17:0] export_hi;
 wire import_active=import_state!=0;
 assign packet_valid=!queue_empty && import_state==0 && !reset;
 assign word_valid=export_valid && !reset;
 wire packet_take=ce&&packet_valid&&packet_ready;
 wire word_take=ce&&word_valid&&word_ready;
 wire release_slot=word_take&&word_index==15;
`ifdef GPU_V2_TRUSTED_FRONTEND
 wire refs_valid=1'b1;
`else
 wire refs_valid=triangle_descriptor[5:0]<published_vertices && triangle_descriptor[11:6]<published_vertices && triangle_descriptor[17:12]<published_vertices;
`endif
 wire [10:0] vertex_last_word={vertex_base,1'b0}+{4'd0,vertex_count}+{3'd0,vertex_count,1'b0};
`ifdef GPU_V2_TRUSTED_FRONTEND
 wire compact_invalid=1'b0;
`else
 wire compact_invalid=SP_COMPACT&&(uniform_base[5]||config_base[8]||vertex_base[9]||vertex_last_word>1024);
`endif
`ifdef GPU_V2_CONTROL_UPLOAD
 wire [8:0] default_entry=BOUNDS_CULL?9'd256:9'd0;
 wire [8:0] prelude_entry={draw_entry[6],8'hc0};
 wire [8:0] vertex_resume=draw_entry[5]?{draw_entry[4:0],4'd0}:default_entry;
`else
 wire [8:0] prelude_entry=9'd192;
 wire [8:0] vertex_resume=BOUNDS_CULL?9'd256:9'd0;
`endif
 wire [8:0] vertex_start=WORLD_PREPARE&&world_transform?prelude_entry:vertex_resume;
 wire launch_v=ce&&start_v&&!busy&&!reset;
 wire launch_t=ce&&start_t&&!busy&&!start_v&&!queue_full&&!reset;
 wire launch=launch_v||(launch_t&&refs_valid);
 assign source_ready=SOURCE_READ&&!busy&&!reset&&!start_v&&!start_t&&(!SP_COMPACT||!source_addr[9]);
 assign triangle_ready=!busy&&!reset&&!queue_full;
 assign drained=!busy&&queue_empty&&!import_active&&!reset;
 wire source_take=ce&&source_re&&source_ready;
 reg [53:0]acc;wire [35:0]lq,rq;
`ifdef GPU_V2_CONTROL_UPLOAD
 // Static wire aliases only. The existing V and T enables select the consumer.
 wire [63:0] instruction;
 wire [71:0] control={instruction[60],instruction[63],7'b0,instruction[62:61],1'b0,instruction[59:0]};
 wire [71:0] triangle_control={1'b0,instruction[63],instruction[49:43],instruction[62:0]};
`else
 wire [71:0] control;
`endif
 `include "control_fields.vh"
 wire t32_active=triangle_mode;
 wire vertex_emit=!t32_active&&emit!=0&&!(vfield==3&&emit==1);
 wire core_base=ce&&busy&&!reset&&(!vertex_emit||triangle_mode||output_ready);

 wire output_room=!export_valid||word_ready;
 wire q_can_retire=result_owner==Q_EMPTY||
   (result_owner==Q_DATA&&output_room);
 // Memory responses cannot be backpressured. An arriving DMA word keeps its
 // write port; only a colliding geometry store waits with its old ACC intact.
 // Both the vertex program and its optional prelude store the previous ACC.
 reg [8:0] addr;
 wire [8:0] index_addr={addr[8],addr[8]?addr[7]:cb[1],addr[6:0]};
 wire [9:0] store_index={index_addr,control[34]};
 wire vertex_store=!triangle_mode&&control[59];
 wire step=core_base&&!(vertex_store&&dma_we);
 wire store_write=step&&vertex_store;
 wire core_read=step&&t32_pos_re;
 wire export_read=ce&&!reset&&(import_state==1||packet_take)&&q_can_retire;
 wire resume_v=!triangle_mode&&flow==6;
`ifdef GPU_V2_COMMAND_PORTS
 // A publishing store also forwards the rounded Q8 window to the light latch.
 assign prepared_light_we=store_write&&control[71];
 assign prepared_light_select=control[34];
 assign prepared_light_data=acc[32:24];
`endif
 assign dma_ready=!reset&&!(SP_COMPACT&&dma_addr[9]);
 wire publish=step&&t32_publish;
 rp_triangle_descriptors #(.AB(TRIANGLE_SLOT_BITS)) descriptors(.clk(clk),.we(ce&&!reset&&publish),
  .wa(write_slot),.wd({vertex_epoch,building_desc[31:19],t32_negative,building_desc[17:0]}),
  .ra(read_slot),.q({export_epoch,descriptor}));
 wire raw_bound_front=!acc[47]&&(|acc[46:16]);
 wire bound_left=acc[53]&&!(&acc[52:32]);
 wire bound_right=!acc[53]&&((|acc[52:33])||(acc[32]&&(|acc[31:0])));
 wire reject_predicate=(cfg_idx==0&&!raw_bound_front)||(cfg_idx==1&&bound_left)||(cfg_idx==2&&bound_right);
 reg [8:0] next_pc;
 always @*begin
 next_pc=pc+1'b1;
 case(flow)
  1,3,7:next_pc=target;
  2:if(remaining==1)next_pc=target;
  4:next_pc=pc;
`ifdef GPU_V2_CONTROL_UPLOAD
  5:if(control[71]?reject_predicate:draw_entry[0])next_pc=target;
`endif


  default:begin end
 endcase
 if(resume_v)next_pc=vertex_resume;
 if(t32_active)next_pc=t32_next;
 end
 shared_control_rom #(.SP_COMPACT(SP_COMPACT)) rom(
`ifdef GPU_V2_CONTROL_UPLOAD
 .program_we(program_we),.program_addr(dma_addr[8:0]),.program_data(dma_data),.q(instruction),
 .clk(clk),.reset(reset),.en(launch||step),.addr(launch?(launch_v?vertex_start:9'd128):next_pc));
`else
 .clk(clk),.reset(reset),.en(launch||step),.addr(launch?(launch_v?vertex_start:9'd128):next_pc),.q(control));
`endif
 wire[5:0]read_uniform=control[61]?{1'b0,target[4:0]}:ub;
 // All SP addresses are 64-bit rows. Only the mesh window follows the draw.
 wire [8:0] cfg_addr={cb[7:0],cfg_off[1]};
`ifdef GPU_V2_CONTROL_UPLOAD
 wire [8:0] cfg_or_table=control[62]?index_addr:cfg_addr;
`else
 wire [8:0] cfg_or_table=cfg_addr;
`endif
 wire [8:0] uniform_addr={read_uniform[4:0],u_off[4:1]};
 // A held operand leaves selector zero free for the shared CP read.
 function [8:0] sp_row(input [1:0] sel,input [8:0] cp,uniform_row,vertex_row,table_row);
  case(sel)
   0:sp_row=cp;
   1:sp_row=uniform_row;
   2:sp_row=vertex_row;
   3:sp_row=table_row;
  endcase
 endfunction
`ifdef GPU_V2_COMMAND_PORTS
 wire[35:0]source_rq;
 assign source_data={source_rq[31:0],lq[31:0]};
`else
 assign source_data={rq[31:0],lq[31:0]};
`endif
 wire [8:0] sp_la=sp_row(source_take?2'b0:l_src,source_addr[8:0],uniform_addr,vp[9:1],cfg_or_table);
 wire [8:0] sp_ra=sp_row(source_take?2'b0:r_src,source_addr[8:0],uniform_addr,vp[9:1],cfg_or_table);
 // Private work RAM shares the held right operand, never a BSRAM address.
 wire work_read=step&&(t32_active?t32_re:work_en);
 wire [3:0] work_ra=work_addr[3:0];
 wire [3:0] work_wa=t32_active?t32_wa:work_addr[3:0];
 rs_static_scratchpad #(.COMPACT(SP_COMPACT)) sp(
`ifdef GPU_V2_COMMAND_PORTS
 .source_rq(source_rq),
`endif
 .clk(clk),.reset(reset),.dma_we(dma_we&&dma_ready),.dma_addr(dma_addr),.dma_data(dma_data),
 .store_we(store_write),.store_index(store_index),.store_data(acc[47:16]),
 .le(source_take||(step&&!t32_active&&l_src!=0)),.re(source_take||(step&&!t32_active&&!work_en&&r_src!=0)),
 .work_re(work_read),.work_ra(work_ra),.work_we(step&&(t32_active?t32_we:work_we)),.la(sp_la),.ra(sp_ra),.work_wa(work_wa),.work_data(t32_active?t32_wd:emit_data),.lq(lq),.rq(rq));
 wire [35:0] left=swap?rq:lq;wire [35:0] right=swap?lq:rq;
 reg [31:0] origin_x,origin_y,origin_z;reg [4:0] quant_shift;reg normal18;
 reg [31:0] unpacked;reg [2:0] unpack_kind;reg [1:0] phase;reg [31:0] origin;
 wire [9:0] component=unpacked[9:0];
 always @*case(phase)0:origin=origin_x;1:origin=origin_y;default:origin=origin_z;endcase
 wire [31:0] normal={{15{component[9]}},component,7'd0};
 // Signed 20/25/30-bit fit checks. Compare overlapping sign runs.
 wire range20=&unpacked[31:19]||!(|unpacked[31:19]);
 wire range25=&unpacked[31:24]||!(|unpacked[31:24]);
 wire range30=&unpacked[31:29]||!(|unpacked[31:29]);
 wire outside=(control[43]&&!range20)||(control[44]&&!range25)||(control[45]&&!range30);
 wire negate=unpack_kind==5;
 wire [31:0] operand=unpack_kind==2?normal:unpacked;
 wire [31:0] sum_l=unpack_kind==1?origin:(operand^{32{negate}});
 wire [31:0] sum_r=unpack_kind==1?({22'd0,component}<<quant_shift):32'd0;
 wire [31:0] unp_value=sum_l+sum_r+{31'd0,negate};
 wire [31:0] acc_wb=acc[47:16];
`ifdef GPU_V2_CONTROL_UPLOAD
 wire [3:0] literal_lo=control[46:43];
`else
 wire [3:0] literal_lo=triangle_mode?control[66:63]:control[46:43];
`endif
 wire [31:0] mac_value,pack_value;
 wire [31:0] literal={{22{control[51]}},control[16:15],control[58:55],literal_lo};
 wire [31:0] rf_write=rf_wsrc==1?unp_value:rf_wsrc==3?literal:acc_wb;
 shared_rf rf(.clk(clk),.we(step&&rf_wsrc!=0),.wa(rf_dst),.wd(rf_write),.aa(rf_mac),.ba(rf_pack),.aq(mac_value),.bq(pack_value));
 // Pack 5/7 use port B without disturbing the output pack register.
 wire [8:0] addr_base=pack_op[1]?pack_value[24:16]:pack_value[8:0];
 always @(posedge clk)if(step&&!triangle_mode&&pack_op[2]&&pack_op[0])
  addr<=addr_base+{5'd0,work_addr[3:0]};
 // ACC 01 and 11 start a dot, with 11 seeding half a Q8 ulp.
 wire [53:0] acc_next;
 wire [53:0] acc_input=acc_op[0]?{30'd0,acc_op[1],23'd0}:acc;
 shared_mac mac(.clk(clk),.reset(reset),.en(ce&&step&&(t32_active?t32_mul:mul_en)),.a(t32_constant?t32_a:mac_value),.b(t32_active?t32_b:right),.c(t32_active?t32_c:acc_input),.y(acc_next));
 wire [17:0] normal16_pack={{2{pack_value[17]}},pack_value[17:2]};
 wire [17:0] packed_normal=normal18?pack_value[17:0]:normal16_pack;
 // Preserve the original normal16 low-two-bit discard before S12F10 RNE.
 function [11:0] normal12;
  input [17:0] raw;input mode;
  reg [17:0] value;reg signed [12:0] rounded;
  begin
   if(mode)value=raw;else value={raw[15:0],2'b0};
   rounded=$signed({value[17],value[17:6]});
   if(value[5]&&((|value[4:0])||value[6]))rounded=rounded+13'sd1;
   if(rounded>13'sd2047)normal12=12'h7ff;
   else if(rounded< -13'sd2048)normal12=12'h800;
   else normal12=rounded[11:0];
  end
 endfunction
 wire [11:0] packed_normal12=normal12(packed_normal,normal18);
 reg [53:0] packed_buffer;

 shared_t32_core t32(.clk(clk),.reset(reset),.ce(ce&&(step||launch_t)),.start(launch_t),.active(t32_active&&busy),.pc(pc),
`ifdef GPU_V2_CONTROL_UPLOAD
  .ins(triangle_control),
`else
  .ins(control),
`endif
  .cull(cull),.refs(refs),.pq(pq),.work_q(rq),.rf_b(pack_value),.unpacked(unpacked),
  .acc(acc),.mac_y(acc_next),
  .next_pc(t32_next),.pos_re(t32_pos_re),.pos_addr(t32_paddr),
  .rf_aa(t32_rfaa),.rf_ba(t32_rfba),.rf_we(t32_rfwe),.rf_wa(t32_rfwa),.rf_wd(t32_rfwd),
  .work_re(t32_re),.work_we(t32_we),.work_ra(t32_ra),.work_wa(t32_wa),.work_wd(t32_wd),
  .mac_en(t32_mul),.mac_constant(t32_constant),.mac_clear(t32_clear),.acc_capture(t32_capture),.mac_a(t32_a),.mac_b(t32_b),.mac_c(t32_c),
  .acc_we(t32_accwe),.acc_wd(t32_accwd),
  .coefficient_we(t32_out),.coefficient_row(t32_row),.coefficient_data(t32_data),
  .publish(t32_publish),.done(t32_done),.negative(t32_negative));

 assign emit_valid=busy&&vertex_emit&&!triangle_mode&&!reset;
 assign emit_addr=op;
 assign emit_data=packed_buffer[35:0];
 wire vwrite=step&&!triangle_mode&&vertex_emit;
 // The exported upper half is exactly {1,attribute,epoch,vertex}.
 // Position writes need no epoch and never pass through the export address mux.
 wire[8:0]coefficient_wa={t32_row,write_slot};
 wire[8:0]export_wa=triangle_mode?coefficient_wa:{1'b1,vfield[2],vertex_epoch,vid};
 // The descriptor head stays immutable through item15 acceptance. Read its
 // indexed vertex directly; no copied/rotating refs or component state exists.
 reg[5:0]attribute_ref;
 always @*case(fetch_index[3:1])
  5:attribute_ref=descriptor[5:0];
  6:attribute_ref=descriptor[11:6];
  default:attribute_ref=descriptor[17:12];
 endcase
 wire[8:0]export_addr=fetch_index<10 ?
  {fetch_index[3:0],read_slot} : {1'b1,fetch_index[0],export_epoch,attribute_ref};
 rp_results_split results(.clk(clk),.reset(reset),.ce(ce),
  .position_we(vwrite&&vfield<3),.export_we((vwrite&&vfield>=3)||(step&&t32_out)),
  .position_wa({vfield[1:0],vid}),.export_wa(export_wa),.position_data(emit_data),.export_data(t32_active?t32_data[35:0]:emit_data),.position_re(core_read),.position_ra(t32_paddr),
  .export_re(export_read),.export_ra(export_addr),.position_q(pq),.export_q(export_q));
 // Coefficient high words have the same item address and synchronous read edge.
 iz_ram18 coefficient_high(clk,reset,ce,step&&t32_out,coefficient_wa,t32_data[53:36],
  export_read&&fetch_index<10,export_addr,export_hi);
 always @(posedge clk)begin
 if(reset)begin
 busy<=0;done_v<=0;done_t<=0;bounds_safe<=0;
 `FRONTEND_CLEAR_ERROR published_vertices<=0;pc<=0;remaining<=0;ub<=0;cb<=0;vp<=0;op<=0;vid<=0;vfield<=0;triangle_mode<=0;
 refs<=0;cull<=0;building_desc<=0;
 produced<=0;consumed<=0;vertex_epoch<=0;import_state<=0;word_index<=0;word_data<=0;
 result_owner<=Q_EMPTY;response_index<=0;fetch_index<=0;export_valid<=0;
 origin_x<=0;origin_y<=0;origin_z<=0;quant_shift<=0;normal18<=0;unpacked<=0;unpack_kind<=0;phase<=0;acc<=0;packed_buffer<=0;
 end else if(ce)begin
 if(SP_COMPACT&&dma_we&&dma_addr[9])`FRONTEND_WRITE_ERROR(4)
 done_v<=0;done_t<=0;
 if(step)begin
  if(t32_active&&t32_accwe)acc<=t32_accwd;
  else if(acc_op!=0)acc<=acc_next;
 end
 if(publish)produced<=produced+1'b1;
 if(packet_take)import_state<=1;
 if(word_take)begin
 export_valid<=0;
 if(word_index==15)begin import_state<=0;consumed<=consumed+1'b1;fetch_index<=0;end
 end
 if(q_can_retire)result_owner<=Q_EMPTY;
 if(result_owner==Q_DATA&&output_room)begin

`ifdef GPU_V2_COMMAND_PORTS
word_data<=response_index<10 ? {export_hi,export_q} :
 response_index==10?{export_color[17:0],export_q}:
 response_index==11?{4'd0,export_color[31:18],export_q}:{18'd0,export_q};
`else
word_data<=response_index<10 ? {export_hi,export_q} : {18'd0,export_q};
`endif

 word_index<=response_index;export_valid<=1;
 end
 // 位置Q与导出Q各自消费旧态并发起下一读，不存在跨消费者所有权。
 if(export_read)begin
 response_index<=fetch_index;
 result_owner<=Q_DATA;
 if(fetch_index==15)import_state<=2;else fetch_index<=fetch_index+1'b1;
 end
 // The meshlet controller only pulses this after admission and header checks.
 // Export can only free epochs during that interval; rechecking FIFO readiness
 // here would put its complete predicate into the count/epoch reset fanout.

`ifdef GPU_V2_COMMAND_PORTS
if(meshlet_reset)begin epoch_color[!vertex_epoch]<=mesh_color;published_vertices<=0;
`else
if(meshlet_reset)begin published_vertices<=0;
`endif
`FRONTEND_CLEAR_ERROR if(!BOUNDS_CULL)vertex_epoch<=!vertex_epoch;end
 if(launch_v)begin
 `FRONTEND_CLEAR_ERROR triangle_mode<=0;
 if(compact_invalid)begin busy<=0;done_v<=1;`FRONTEND_WRITE_ERROR(4) end
 else if(`FRONTEND_CAPACITY_INVALID)begin busy<=0;done_v<=1;`FRONTEND_WRITE_ERROR(3) end
 else begin
 busy<=vertex_count!=0;done_v<=vertex_count==0;pc<=vertex_start;bounds_safe<=1;remaining<=vertex_count;ub<=uniform_base;cb<=config_base;

 vp<={vertex_base,1'b0};op<=0;vid<=published_vertices[5:0];vfield<=0;

 end
 end else if(launch_t)begin
 `FRONTEND_CLEAR_ERROR triangle_mode<=1;
 if(!refs_valid)begin done_t<=1;`FRONTEND_WRITE_ERROR(2) end
 else begin busy<=1;pc<=128;refs<=triangle_descriptor[17:0];cull<=cull_negative;
 building_desc<=triangle_descriptor;end
 end else if(step&&t32_active)begin
 pc<=next_pc;
 if(up_push==4||up_push==5)begin unpacked<=pq[31:0];unpack_kind<=up_push;end

 if(t32_done)begin busy<=0;done_t<=1;end
 end else if(step)begin
 pc<=next_pc;
 if(resume_v)ub<={1'b0,target[4:0]};
 if(BOUNDS_CULL)begin
 if(flow==0&&control[51]&&rf_wsrc!=3)bounds_safe<=bounds_safe&&quant_shift<=14&&!outside;
 if(flow==7)begin
 if(bounds_safe&&reject_predicate)begin busy<=0;done_v<=1;end
 else if(control[70])vertex_epoch<=!vertex_epoch;
 end
 end
 if(!triangle_mode)begin
 if(flow==3)remaining<=remaining-1'b1;
 if(flow==4)begin busy<=0;done_v<=1;end
 if(l_src==2||r_src==2)vp<=vp+1'b1;
 if(vertex_emit)begin

 op<=op+1'b1;
 if(vfield==4)begin vfield<=0;vid<=vid+1'b1;published_vertices<=published_vertices+1'b1;end else vfield<=vfield+1'b1;
 end
 end
 if(rf_wsrc==1)phase<=phase==2||unpack_kind>=3?2'd0:phase+1'b1;
 if(rf_wsrc==1&&unpack_kind<3)unpacked<={10'd0,unpacked[31:10]};
 if(up_push!=0)begin
 unpacked<=up_push==4?pq[31:0]:left[31:0];
 if(control[71])unpacked[9:0]<={10{left[31]==control[70]}};
 unpack_kind<=up_push;
 phase<=triangle_mode?2'd0:cfg_idx;

 end
 if(cfg_we)case(cfg_idx)0:origin_x<=left[31:0];1:origin_y<=left[31:0];2:origin_z<=left[31:0];3:begin quant_shift<=left[4:0];normal18<=left[8];end endcase
 case(pack_op)
 1:packed_buffer<={22'd0,pack_value};
 2:packed_buffer<={42'd0,packed_normal12};
 3:packed_buffer[23:12]<=packed_normal12;
 4:packed_buffer[35:24]<=packed_normal12;
 6:packed_buffer<={{22{pack_value[31]}},pack_value};
 default:begin end
 endcase
 end
 end
 end
`ifndef SYNTHESIS
 reg sim_output_held;reg [58:0] sim_output;
 reg [4:0] sim_export_reads;
 always @(posedge clk)begin
  if(reset)begin sim_output_held<=0;sim_output<=0;sim_export_reads<=0;end
  else begin
   if(sim_output_held&&(!word_valid||{word_index,word_data}!==sim_output))
    $fatal(1,"T output changed before acceptance");
   sim_output_held<=word_valid&&(!ce||!word_ready);
   if(word_valid)sim_output<={word_index,word_data};
   if(ce)begin
    if(packet_take)sim_export_reads<=export_read?1:0;
    else if(export_read)sim_export_reads<=sim_export_reads+1'b1;
    if(release_slot&&sim_export_reads!=16)$fatal(1,"T release before sixteen paid reads");
    if(vwrite&&vfield==3&&emit!=2)$fatal(1,"N36 written outside final normal slot");
    if(vwrite&&vfield==4&&emit!=1)$fatal(1,"attribute written outside final vertex slot");
   end
  end
 end
 initial if(!RESULT_COMPACT||!SP_COMPACT)$fatal(1,"独立结果口候选仅支持选定compact布局");
 initial if(TRIANGLE_SLOT_BITS<1||TRIANGLE_SLOT_BITS>4)$fatal(1,"Pingpong supports T queue depths 2..16");
 always @(posedge clk)if(ce&&!reset)begin
  if(count>TRIANGLE_SLOTS)$fatal(1,"T result queue overflow");
  if(step&&triangle_mode&&t32_out&&coefficient_wa[8])
   $fatal(1,"T coefficient write overlaps V attributes");
  if(meshlet_reset&&!meshlet_ready)$fatal(1,"attribute epoch reused before final indexed export");
  if(vwrite&&vfield>=3&&!queue_empty&&export_epoch==vertex_epoch)
   $fatal(1,"V writes an attribute epoch still owned by queued T");
  if(export_read&&!q_can_retire)$fatal(1,"导出Q被未消费的后继读覆盖");
 end
`endif
`ifdef GPU_V2_TRUSTED_FRONTEND
`ifndef SYNTHESIS
 always @(posedge clk)if(!reset&&((launch_v)&&(SP_COMPACT&&(uniform_base[5]||config_base[8]||vertex_base[9]||vertex_last_word>1024))))$fatal(1,"GPU contract: compact_invalid");
 always @(posedge clk)if(!reset&&((launch_t)&&(!(triangle_descriptor[5:0]<published_vertices && triangle_descriptor[11:6]<published_vertices && triangle_descriptor[17:12]<published_vertices))))$fatal(1,"GPU contract: refs_valid");
 always @(posedge clk)if(!reset&&(launch_v&&(vertex_count+published_vertices>64)))$fatal(1,"GPU contract: vertex capacity");
`endif
 always @(posedge clk)error<=0;
`endif
endmodule
`undef FRONTEND_CLEAR_ERROR
`undef FRONTEND_WRITE_ERROR
`undef FRONTEND_CAPACITY_INVALID


