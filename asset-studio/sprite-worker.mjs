import {splitGrid,normalizeFrames} from './sprite-pixels.mjs';
self.onmessage=event=>{
  try {
    const {method,value}=event.data;
    const result=method==='split'?splitGrid(value.image,value.columns,value.rows,value.count):normalizeFrames(value.frames,value.options);
    const frames=method==='split'?result:result.frames;
    self.postMessage({result},frames.map(frame=>frame.data.buffer));
  } catch(error) { self.postMessage({error:error instanceof Error?error.message:String(error)}); }
};
