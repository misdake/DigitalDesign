// Test-only SPI-mode SDHC peer. Independent from the Rust performance peer.
// No contents are synthesized into the FPGA.
module sd_card_model(
    input wire cs_n,sck,mosi,
    output reg miso=1
);
    reg idle=1,app=0,crc_enabled=0;
    integer fault_mode=0,unused;
    reg use_image=0;
    reg[2047:0] image_file;
    reg[7:0] image[0:49151];
    initial begin
        unused=$value$plusargs("fault=%d",fault_mode);
        if($value$plusargs("image=%s",image_file))begin use_image=1;$readmemh(image_file,image);end
    end
    integer attempts=0,packet_count=0,bit_count=0;
    integer head=0,tail=0,command_count=0,read_count=0;
    reg[7:0] packet[0:5];
    reg[7:0] queue[0:4095];
    reg[7:0] input_shift=0,output_shift=8'hff;
    reg[31:0] last_lba=0;
    reg[127:0] csd=128'h400e00325b590000ffff7f800a400001;
    reg[7:0] written[0:511];
    reg[7:0] pending[0:511];
    integer wi;
    reg[31:0] write_lba,stored_lba;
    reg stored=0;
    integer write_index=-1;
    reg[15:0] write_crc;
    reg[7:0] crc_hi;
    function [15:0] crc_byte(input [15:0] prev,input [7:0] value);
        integer bitno;
        begin
            crc_byte=prev;
            for(bitno=7;bitno>=0;bitno=bitno-1)
                crc_byte={crc_byte[14:0],1'b0}^((crc_byte[15]^value[bitno])?16'h1021:16'd0);
        end
    endfunction
    function [7:0] image_byte(input[31:0] lba,input integer offset);
        if(stored && lba==stored_lba)image_byte=written[offset];
        else if(use_image)image_byte=image[lba*512+offset];
        else image_byte=(lba*73)^((lba>>16)*157)^(offset*29)^(offset>>3)^8'ha5;
    endfunction
    function[6:0] command_crc(input unused_crc);
        integer b,i;reg[6:0] crc;reg feedback;
        begin
            crc=0;
            for(b=0;b<5;b=b+1)for(i=7;i>=0;i=i-1)begin
                feedback=crc[6]^packet[b][i];
                crc={crc[5:0],1'b0};if(feedback)crc=crc^7'h09;
            end
            command_crc=crc;
        end
    endfunction
    task put(input[7:0] value);
        begin if(tail>=4096)$fatal(1,"card response bound");queue[tail]=value;tail=tail+1;end
    endtask
    task execute_command;
        reg[5:0] command;reg[31:0] arg;reg[15:0] crc;
        reg[7:0] data;integer i,b;
        begin
            command=packet[0][5:0];arg={packet[1],packet[2],packet[3],packet[4]};
            if(packet[5]!=={command_crc(0),1'b1})$fatal(1,"bad command CRC7 cmd=%0d",command);
            command_count=command_count+1;
            $display("CARD cmd=%0d arg=%h",command,arg);
            // A fresh command is only issued after consuming the old response.
            head=0;tail=0;put(255);put(255);
            case(command)
                0:begin idle=1;app=0;attempts=0;crc_enabled=0;put(1);end
                8:begin if(arg!==32'h1aa)$fatal(1,"CMD8 arg");put(1);put(0);put(0);put(1);put(fault_mode==2 ? 8'hab : 8'haa);end
                55:begin app=1;put({7'b0,idle});end
                41:begin
                    if(!app || arg!==32'h40000000)$fatal(1,"ACMD41");
                    app=0;attempts=attempts+1;idle=(attempts<(fault_mode==4 ? 100 : 2));put({7'b0,idle});
                end
                58:begin put({7'b0,idle});put(fault_mode==3 ? 8'h80 : 8'hc0);
                    put(fault_mode==9 ? 8'h10 : 8'hff);put(fault_mode==9 ? 0 : 8'h80);put(0);end
                59:begin if(arg!==1)$fatal(1,"CMD59");crc_enabled=1;put(0);end
                9:begin
                    put(0);put(255);put(254);crc=0;
                    for(i=0;i<16;i=i+1)begin
                        data=csd[127-i*8-:8];put(data);crc=crc_byte(crc,data);
                    end
                    put(crc[15:8]);put(crc[7:0]);
                end
                24:begin
                    if(idle || !crc_enabled)$fatal(1,"write before ready");
                    write_index=0;write_lba=arg;put(0);
                end
                13:begin put(0);put(fault_mode==12 ? 8'h04 : 0);end
                17:begin
                    if(idle || !crc_enabled)$fatal(1,"read before ready/CRC enabled");
                    if(fault_mode==7 || (use_image && arg>=96))put(8'h20);
                    else begin
                        put(0);
                        if(fault_mode!=5)begin
                            for(i=0;i<8;i=i+1)put(255);
                            if(fault_mode==6)put(8'h0b);
                            else begin
                                put(254);crc=0;
                                for(i=0;i<512;i=i+1)begin
                                    data=image_byte(arg,i);put(data);
                                    for(b=7;b>=0;b=b-1)begin
                                        if(crc[15]^data[b])crc={crc[14:0],1'b0}^16'h1021;
                                        else crc={crc[14:0],1'b0};
                                    end
                                end
                                if(fault_mode==8)crc=crc^1;
                                put(crc[15:8]);put(crc[7:0]);last_lba=arg;read_count=read_count+1;
                            end
                        end
                    end
                end
                default:$fatal(1,"unexpected command %0d",command);
            endcase
        end
    endtask
    always @(posedge cs_n)begin
        write_index=-1;
        packet_count=0;bit_count=0;head=0;tail=0;output_shift=255;input_shift=0;miso=1;
    end
    always @(negedge cs_n)begin
        packet_count=0;bit_count=0;head=0;tail=0;output_shift=255;input_shift=0;miso=1;
    end
    always @(posedge sck)if(!cs_n && fault_mode!=1)begin
        input_shift={input_shift[6:0],mosi};bit_count=bit_count+1;
        if(bit_count==8)begin
            bit_count=0;
            if(write_index==0)begin
                if(input_shift==254)begin write_index=1;write_crc=0;end
                else if(input_shift!=255)$fatal(1,"bad write token");
            end else if(write_index>0)begin
                if(write_index<=512)begin
                    pending[write_index-1]=input_shift;
                    write_crc=crc_byte(write_crc,input_shift);
                end else if(write_index==513)crc_hi=input_shift;
                else begin
                    if({crc_hi,input_shift}!==write_crc)$fatal(1,"bad write CRC16");
                    if(fault_mode==10)put(8'h0b);
                    else begin
                        stored=1;stored_lba=write_lba;
                        for(wi=0;wi<512;wi=wi+1)written[wi]=pending[wi];
                        put(5);put(0);put(0);
                        if(fault_mode==11)repeat(256)put(0);
                        put(255);
                    end
                end
                write_index=(write_index==514)?-1:write_index+1;
            end else if(packet_count!=0 || input_shift[7:6]==2'b01)begin
                packet[packet_count]=input_shift;packet_count=packet_count+1;
                if(packet_count==6)begin execute_command();packet_count=0;end
            end
        end
    end
    always @(negedge sck)if(!cs_n && fault_mode!=1)begin
        if(bit_count==0)begin
            if(head<tail)begin output_shift=queue[head];head=head+1;end
            else output_shift=255;
        end else output_shift={output_shift[6:0],1'b1};
        miso=output_shift[7];
    end
endmodule
