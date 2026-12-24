// Two logical DMA jobs, independent request/return cursors, no payload storage.
// Private factory scope: command peers are monitored; generic peers are checked.
`ifdef GPU_V2_COMMAND_TRANSPORT
 `define GPU_V2_DMA_ERROR 1'b0
 `define GPU_V2_DMA_BAD 1'b0
 `define GPU_V2_DMA_CLEAR begin end
 `ifdef SYNTHESIS
  `define GPU_V2_DMA_FAULT begin end
 `else
  `define GPU_V2_DMA_FAULT begin if(!reset&&((1)!=0))$fatal(1,"GPU contract: fault");end
 `endif
`else
 `define GPU_V2_DMA_ERROR response_error
 `define GPU_V2_DMA_BAD response_bad
 `define GPU_V2_DMA_CLEAR fault<=0;
 `define GPU_V2_DMA_FAULT fault<=1;
`endif
module gpu_command_dma(
 input clk,reset,ce,stop,
 input cache_valid,output cache_ready,input[21:0]cache_source,input cache_bank,
 output reg cache_done,output reg cache_done_bank,
 input work_valid,output work_ready,input work_mesh,input[21:0]work_source,
 input[6:0]work_destination,input[1:0]work_size,input[2:0]work_blocks,input work_slot,
 output work_busy,output reg work_done,output reg mesh_begin,mesh_done,output mesh_slot,
 output reg local_done,output reg[8:0]local_span,
`ifdef GPU_V2_CONTROL_UPLOAD
 output program_we,
`endif
 output dma_we,output[8:0]dma_addr,output[63:0]dma_data,
 output request_valid,input request_ready,output[21:0]request_address,output[1:0]request_count,
 input response_valid,response_last,response_error,response_bad,input[63:0]response_data,
 output idle,mesh_loading,output reg mesh_begin_slot,mesh_done_slot,output reg fault
);

 // Two logical jobs; issuing their last request does not retire their storage.
 reg[17:0]js[0:1];reg[6:0]jd[0:1];reg[1:0]jz[0:1];reg[2:0]jl[0:1];
 reg jm[0:1],jpage[0:1];reg[1:0]put=0,issued=0,retired=0;
 wire[1:0]jobs=put-retired;
 // Only the issuing mesh advances. Freeze both descriptors until retirement.
 // Step 0 is the header; steps 1..8 address payload blocks 0..7.
 reg[3:0]step=0;
 wire[2:0]block_index=step[2:0]-1'b1;
 wire head=issued[0];
 wire[17:0]base=js[head];
 wire[15:0]page=base[17:2]+{12'd0,step};
 reg offer=0,offer_cache=0,offer_last=0;reg[17:0]oa;reg[8:0]od;reg[1:0]oc;
 // Only return metadata is queued. Every 64-bit word writes its final RAM row.
 reg[6:0]next_destination;reg rk[0:1],rl[0:1];reg[1:0]rp=0,rh=0;reg[8:0]cursor=0;
 wire[1:0]returns=rp-rh;
 localparam IDLE=0,REQUEST=1,RESPONSE=2;
 wire[1:0]state=returns!=0?RESPONSE:offer?REQUEST:IDLE;
 wire terminal=response_valid&&(response_last||`GPU_V2_DMA_ERROR);
 wire take=offer&&request_ready;
 wire pop=returns!=0&&terminal;
 wire build=!offer&&returns<2&&!stop&&!fault;
 wire accept_work=ce&&work_valid&&work_ready;
 assign work_ready=jobs<2&&!stop&&!fault;
 assign work_busy=jobs!=0;
 assign mesh_slot=jpage[retired[0]];
 assign mesh_loading=jobs!=0&&jm[retired[0]]&&
  (jobs==1||(jm[!retired[0]]&&jpage[!retired[0]]==jpage[retired[0]]));
 assign cache_ready=build&&cache_valid;
 assign request_valid=offer&&!reset;assign request_address={oa,4'd0};assign request_count=oc;
`ifdef GPU_V2_CONTROL_UPLOAD
 wire return_we=returns!=0&&response_valid&&!`GPU_V2_DMA_ERROR&&!`GPU_V2_DMA_BAD&&!fault&&!stop;
 // Retired, not issued, names the job owning this beat. CP fetches can
 // interleave with both jobs and never target the program store.
 wire program_return=!rk[rh[0]]&&!jm[retired[0]]&&jz[retired[0]]==3;
 assign program_we=return_we&&program_return;
 assign dma_we=return_we&&!program_return;
`else
 assign dma_we=returns!=0&&response_valid&&!`GPU_V2_DMA_ERROR&&!`GPU_V2_DMA_BAD&&!fault&&!stop;
`endif
 assign dma_addr=cursor;assign dma_data=response_data;
 assign idle=!offer&&returns==0&&jobs==0;
 always @(posedge clk)begin
  if(reset)begin
   step<=0;put<=0;issued<=0;retired<=0;rp<=0;rh<=0;offer<=0;cursor<=0;`GPU_V2_DMA_CLEAR
   work_done<=0;mesh_begin<=0;mesh_done<=0;mesh_begin_slot<=0;mesh_done_slot<=0;
   local_done<=0;local_span<=0;cache_done<=0;cache_done_bank<=0;
   js[0]<=0;js[1]<=0;jd[0]<=0;jd[1]<=0;jm[0]<=0;jm[1]<=0;jpage[0]<=0;jpage[1]<=0;
  end else begin
   work_done<=0;mesh_begin<=0;mesh_done<=0;local_done<=0;cache_done<=0;
   if(accept_work)begin
    js[put[0]]<=work_source[21:4];jd[put[0]]<=work_destination;
    jm[put[0]]<=work_mesh;jpage[put[0]]<=work_slot;
    jz[put[0]]<=work_size;jl[put[0]]<=work_blocks;put<=put+1'b1;
    if(work_mesh)begin mesh_begin<=1;mesh_begin_slot<=work_slot;end
   end
   if(build)begin
    if(cache_valid)begin
     offer<=1;offer_cache<=1;offer_last<=0;oa<=cache_source[21:4];oc<=3;
     od<=cache_source[0]?9'd464:{4'b1111,cache_bank,4'd0};
    end else if(issued!=put)begin
     offer<=1;offer_cache<=0;oa<={page,base[1:0]};
     if(jm[head])begin
      od<=step==0?{6'b100000,jpage[head],2'b00}:{1'b0,jpage[head],block_index,4'b0000};
      oc<=step==0?2'd0:2'd3;
      offer_last<=step!=0&&block_index==jl[head];
     end else begin
      od<={jd[head],2'd0};
      oc<={jz[head][1],|jz[head]};
      offer_last<=1;
     end
    end
   end
   if(take)begin
    offer<=0;if(returns!=0)next_destination<=od[8:2];rk[rp[0]]<=offer_cache;rl[rp[0]]<=offer_last;rp<=rp+1'b1;
    if(!offer_cache)begin
     if(offer_last)begin issued<=issued+1'b1;step<=0;end
     else step<=step+1'b1;
    end
   end
`ifdef GPU_V2_CONTROL_UPLOAD
   if(return_we)cursor<=cursor+1'b1;
`else
   if(dma_we)cursor<=cursor+1'b1;
`endif
   if(take&&returns==0)cursor<=od;
   if(response_valid&&returns!=0)begin
    if(`GPU_V2_DMA_BAD||`GPU_V2_DMA_ERROR)`GPU_V2_DMA_FAULT
    if(terminal)begin
     rh<=rh+1'b1;
     if(returns>1)cursor<={next_destination,2'd0};else if(take)cursor<=od;
     if(!stop&&!fault&&!`GPU_V2_DMA_BAD&&!`GPU_V2_DMA_ERROR)begin
      if(rk[rh[0]])begin cache_done<=1;cache_done_bank<=cursor[4];end
      else if(rl[rh[0]])begin
       work_done<=1;retired<=retired+1'b1;
       if(jm[retired[0]])begin mesh_done<=1;mesh_done_slot<=jpage[retired[0]];end
       else if(jz[retired[0]]!=3)begin
        local_done<=1;local_span<={jd[retired[0]],jz[retired[0]]};
       end
      end
     end
    end
   end
   if((stop||fault)&&!offer&&returns==0)begin retired<=put;issued<=put;step<=0;end
  end
 end
`ifndef SYNTHESIS
 always @(posedge clk)if(!reset)begin
  if(take&&od[1:0]!=0)$fatal(1,"DMA destination alignment proof");
  if(jobs>2||returns>2)$fatal(1,"DMA queue capacity");
`ifdef GPU_V2_CONTROL_UPLOAD
  if(accept_work&&!work_mesh&&work_size==3)begin
   if((|work_source[5:0])||(|work_destination[1:0])||work_slot)$fatal(1,"unaligned control block");
  end else
`endif
  if(accept_work&&((|work_source[3:0])||(!work_mesh&&
   ((work_size==1&&work_source[4])||(work_size==2&&(|work_source[5:4]))||work_size==3))))
   $fatal(1,"CP copy source is not size aligned");
  if(cache_valid&&cache_ready&&(|cache_source[5:1]))$fatal(1,"CP command page is not 128-byte aligned");
 end
`endif
`ifdef GPU_V2_COMMAND_TRANSPORT
`ifndef SYNTHESIS
 always @(posedge clk)if(!reset&&((state==RESPONSE&&response_valid)&&(response_error)))$fatal(1,"GPU contract: response_error");
 always @(posedge clk)if(!reset&&((state==RESPONSE&&response_valid)&&(response_bad)))$fatal(1,"GPU contract: response_bad");
`endif
 always @(posedge clk)fault<=0;
`endif
endmodule
`undef GPU_V2_DMA_ERROR
`undef GPU_V2_DMA_BAD
`undef GPU_V2_DMA_CLEAR
`undef GPU_V2_DMA_FAULT
