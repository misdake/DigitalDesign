// T and the unchanged V bounds prologue address the private rows directly.
// Two input BSRAM banks serve DMA; a private16x36 RAM16 pool serves T.
module rs_static_scratchpad #(parameter COMPACT=1)(input clk,reset,dma_we,input[9:0]dma_addr,
 input[63:0]dma_data,input le,re,work_re,work_we,input[8:0]la,ra,input[3:0]work_ra,work_wa,input[35:0]work_data,
 input store_we,input[9:0]store_index,input[31:0]store_data,
`ifdef GPU_V2_COMMAND_PORTS
 output[35:0]source_rq,
`endif
 output[35:0]lq,rq);
 wire[35:0]dl={{4{dma_data[31]}},dma_data[31:0]};
 wire[35:0]dr={{4{dma_data[63]}},dma_data[63:32]};
 wire[35:0]source_q,work_q;
 reg read_work;reg[3:0]work_address;
// DMA responses cannot wait. The frontend holds a GP store on a DMA
 // edge, so both banks share one write address and retain their existing ports.
 wire[8:0]write_address=dma_we?dma_addr[8:0]:store_index[9:1];
 wire[35:0]store_word={{4{store_data[31]}},store_data};
 iz_ram36 left_input(clk,reset,1'b1,dma_we||(store_we&&!store_index[0]),write_address,
  dma_we?dl:store_word,le,la,lq);
 iz_ram36 right_input(clk,reset,1'b1,dma_we||(store_we&&store_index[0]),write_address,
  dma_we?dr:store_word,re,ra,source_q);
 iz_params_async #(.WIDTH(36)) triangle_work(clk,reset,1'b1,work_we,work_wa,work_data,work_address,work_q);
 always @(posedge clk)begin
  if(reset)begin read_work<=0;work_address<=0;end
  else begin
   if(re||work_re)read_work<=work_re;
   if(work_re)work_address<=work_ra;
  end
 end
 assign rq=read_work ? work_q : source_q;
 
`ifdef GPU_V2_COMMAND_PORTS
 // Source readers never address the private T workspace. Their Q bypasses
 // its selection; T MAC reads still use the original independently held mux.
 assign source_rq=source_q;
`endif
`ifndef SYNTHESIS
 reg[15:0]known;
 initial if(!COMPACT)$fatal(1,"静态输入分库只支持compact地址契约");
 always @(posedge clk)begin
  if(reset)known<=0;
  else begin
   if(dma_we&&store_we)$fatal(1,"GP and DMA share the input write port");
   if(store_we&&((!store_index[0]&&le&&la==store_index[9:1])||
                (store_index[0]&&re&&ra==store_index[9:1])))$fatal(1,"GP store/read collision");
   if(re&&work_re)$fatal(1,"right operand requested from both memories");
   if(work_re&&!known[work_ra])$fatal(1,"uninitialized work slot");
   if(work_re&&work_we&&work_ra==work_wa)$fatal(1,"work slot collision");
   if(work_we)known[work_wa]<=1;
   if(dma_we&&dma_addr[9])$fatal(1,"DMA超出compact输入页");
  end
 end
`endif
endmodule
