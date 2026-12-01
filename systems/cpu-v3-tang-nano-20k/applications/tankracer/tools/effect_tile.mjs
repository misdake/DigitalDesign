// The reference renderer's offline tile bake and texture sampler.
// The encoder is supplied by the same renderer profile used for the capture.
export const SPRITE_FACES = [[0, 2, 3], [0, 1, 2]];

export function bakeSpriteTile(source, uv, color, recipe, encoder, finishPixels) {
  const samples = uv.map(point => ({uv: point, color, bounds: [0, 0, 1, 1]}));
  const {pixels} = bakeTile(source, samples, 16, 2, 20, true, false, recipe, false, encoder);
  if (finishPixels) finishPixels(pixels, 20, 20);
  const tile = Buffer.alloc(512);
  for (let y = 0; y < 16; y++) for (let x = 0; x < 16; x++) {
    const p = ((y + 2) * 20 + x + 2) * 4;
    tile.writeUInt16LE((pixels[p] / 17 << 12) | (pixels[p + 1] / 17 << 8)
      | (pixels[p + 2] / 17 << 4) | (pixels[p + 3] / 17), (y * 16 + x) * 2);
  }
  return tile;
}

export function bakeTile(source,samples,tile,pad,pitch,encoding,shaded,selected,hidden,encoder) {
  const {encodeEnergy,encodeHalo,expandEdgeRgb}=encoder;
  const energy=new Uint8Array(pitch*pitch*4);
  for (let y=0;y<pitch;y++) for (let x=0;x<pitch;x++) {
    let u=Math.min(1,Math.max(0,(x-pad)/(tile-1))),v=Math.min(1,Math.max(0,(y-pad)/(tile-1)));
    if (u+v>1) {const sum=u+v;u/=sum;v/=sum;}
    const weights=[1-u-v,u,v],uv=[0,0],color=[0,0,0,0];
    for (let i=0;i<3;i++) {
      for (let c=0;c<2;c++) uv[c]+=weights[i]*samples[i].uv[c];
      for (let c=0;c<4;c++) color[c]+=weights[i]*samples[i].color[c];
    }
    const bounds=samples[2].bounds;
    if (bounds[2]>0 && bounds[3]>0) for (let c=0;c<2;c++) uv[c]=Math.min(bounds[c+2],Math.max(bounds[c],uv[c]));
    const texel=sample(source,uv),at=(y*pitch+x)*4;
    for (let c=0;c<3;c++) {
      const shade=shaded?Math.floor(Math.floor(color[c]*255+.5)*.5)/255:color[c];
      const e=texel[c]*shade*color[3]*(encoding?1:texel[3]/255);
      energy[at+c]=Math.round(Math.min(255,Math.max(0,e)));
    }
    energy[at+3]=Math.round(texel[3]*color[3]);
  }
  if (hidden) energy.fill(0);
  const halo=!!(selected.halo && selected.halo.mode!=='off');
  let pixels,core,alpha=1,coreAlpha=1;
  if (halo) {
    const layers=encodeHalo(energy,selected),two=selected.halo.mode==='two';
    pixels=two?layers.outer:layers.baked;
    alpha=two?(layers.outerScale??1):(layers.bakedScale??1);
    if (two && (layers.coreScale??1)>0) {
      for (let i=3;i<layers.core.length;i+=4) if (layers.core[i]) {core=layers.core;break;}
      if (core) {coreAlpha=layers.coreScale??1;expandEdgeRgb(core,pitch,pitch);}
    }
  } else pixels=encodeEnergy(energy,selected);
  expandEdgeRgb(pixels,pitch,pitch);
  return {pixels,core,alpha,coreAlpha,halo};
}

function sample(source,uv) {
  const x=Math.min(source.width-1,Math.max(0,uv[0]*source.width-.5));
  const y=Math.min(source.height-1,Math.max(0,uv[1]*source.height-.5));
  const x0=Math.floor(x),y0=Math.floor(y),dx=x-x0,dy=y-y0,result=[0,0,0,0];
  for (let j=0;j<2;j++) for (let i=0;i<2;i++) {
    const at=(Math.min(source.height-1,y0+j)*source.width+Math.min(source.width-1,x0+i))*4;
    const weight=(i?dx:1-dx)*(j?dy:1-dy);
    for (let c=0;c<4;c++) result[c]+=source.pixels[at+c]*weight;
  }
  return result;
}
