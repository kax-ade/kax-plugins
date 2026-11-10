export const MAX_UPLOAD = 512 * 1024;
export const MAX_IMAGE = 4 * 1024 * 1024;
/** Header bounds are checked before the browser decodes any image. No server decoder runs. */
export function imageInfo(bytes, limit = MAX_UPLOAD) {
  if (!Buffer.isBuffer(bytes) || !bytes.length || bytes.length > limit) throw new Error('Choose a PNG, JPEG or WebP image up to 512 KiB.');
  let width, height, mime, extension;
  if (bytes.length >= 33 && bytes.subarray(0, 8).equals(Buffer.from([137,80,78,71,13,10,26,10])) && bytes.toString('ascii',12,16)==='IHDR' && bytes.readUInt32BE(8)===13) {
    width=bytes.readUInt32BE(16);height=bytes.readUInt32BE(20);mime='image/png';extension='png';
  } else if (bytes.length>=12 && bytes[0]===255 && bytes[1]===216) {
    let i=2;
    while(i+3<bytes.length) {
      if(bytes[i++]!==255) break;
      while(bytes[i]===255)i++;
      const marker=bytes[i++];
      if(marker===217 || marker===218)break;
      if(marker===1 || marker>=208 && marker<=215)continue;
      if(i+2>bytes.length)break;
      const length=bytes.readUInt16BE(i);
      if(length<2 || i+length>bytes.length)break;
      if([192,193,194,195,197,198,199,201,202,203,205,206,207].includes(marker) && length>=8) {
        height=bytes.readUInt16BE(i+3);width=bytes.readUInt16BE(i+5);mime='image/jpeg';extension='jpg';break;
      }
      i+=length;
    }
  } else if(bytes.length>=25 && bytes.toString('ascii',0,4)==='RIFF' && bytes.toString('ascii',8,12)==='WEBP' && bytes.readUInt32LE(4)+8===bytes.length) {
    const type=bytes.toString('ascii',12,16);
    if(type==='VP8X' && bytes.length>=30) {
      // Animated files can have many decoded frames despite a small canvas. Keep this editor static.
      if(bytes[20]&2) throw new Error('Choose a static image. Animated WebP is not supported.');
      width=bytes.readUIntLE(24,3)+1;height=bytes.readUIntLE(27,3)+1;
    } else if(type==='VP8L' && bytes[20]===47) {
      const bits=bytes.readUInt32LE(21);width=(bits&16383)+1;height=((bits>>>14)&16383)+1;
    } else if(type==='VP8 ' && bytes.length>=30 && bytes[23]===157 && bytes[24]===1 && bytes[25]===42) {
      width=bytes.readUInt16LE(26)&16383;height=bytes.readUInt16LE(28)&16383;
    }
    mime='image/webp';extension='webp';
  }
  if(!width || !height || width>4096 || height>4096 || width*height>16_000_000 || !mime) throw new Error('Use a valid PNG, JPEG or static WebP, at most 4096 pixels per side and 16 million pixels.');
  if(mime==='image/png') {
    for(let offset=8;offset<bytes.length;) {
      if(bytes.length-offset<12)throw new Error('Use a complete PNG image.');
      const length=bytes.readUInt32BE(offset);
      if(length>bytes.length-offset-12)throw new Error('Use a complete PNG image.');
      if(bytes.toString('ascii',offset+4,offset+8)==='acTL')throw new Error('Choose a static image. Animated PNG is not supported.');
      offset+=12+length;
    }
  }
  return {width,height,mime,extension};
}
