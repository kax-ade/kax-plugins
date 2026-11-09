/** Refuse ambiguous/lossy input before JSON.parse can round an unknown integer or discard a key. */
function decimal(token) {
  const match=/^(-?)(\d+)(?:\.(\d+))?(?:[eE]([+-]?\d+))?$/.exec(token);
  let digits=(match[2]+(match[3]??'')).replace(/^0+/, '');
  if(!digits)return '0';
  let exponent=Number(match[4]??0)-(match[3]?.length??0);
  if(!Number.isSafeInteger(exponent))return undefined;
  const trailing=/0+$/.exec(digits)?.[0].length??0;
  exponent+=trailing;digits=digits.slice(0,digits.length-trailing);
  return `${match[1]}${digits}e${exponent}`;
}
export function parseJSON(text, max = 256 * 1024) {
  if(typeof text!=='string' || new TextEncoder().encode(text).byteLength>max || text.includes('\0'))throw new Error('JSON is too large or contains invalid text.');
  let i=0,nodes=0;
  const space=()=>{while(/\s/.test(text[i]??'') && i<text.length)i++;};
  const fail=()=>{throw new Error('Use valid JSON with unique keys, finite numbers and safe integers.');};
  function string(){const start=i++;while(i<text.length){const char=text[i++];if(char==='"'){try{return JSON.parse(text.slice(start,i));}catch{fail();}}if(char==='\\')i++;}fail();}
  function value(depth){
    if(depth>32 || ++nodes>20000)throw new Error('JSON is too deeply nested or has too many values.');
    space();const char=text[i];
    if(char==='"'){string();return;}
    if(char==='{' || char==='['){
      i++;space();const object=char==='{',end=object?'}':']',keys=new Set();
      if(text[i]===end){i++;return;}
      for(;;){
        space();if(object){if(text[i]!=='"')fail();const key=string();if(keys.has(key))fail();keys.add(key);space();if(text[i++]!==':')fail();}
        value(depth+1);space();if(text[i]===end){i++;return;}if(text[i++]!==',')fail();
      }
    }
    for(const literal of ['true','false','null'])if(text.startsWith(literal,i)){i+=literal.length;return;}
    const match=/-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?/.exec(text.slice(i));
    if(!match || match.index!==0)fail();
    const number=Number(match[0]);if(!Number.isFinite(number) || Number.isInteger(number) && !Number.isSafeInteger(number) || decimal(match[0])!==decimal(String(number)))fail();i+=match[0].length;
  }
  value(0);space();if(i!==text.length)fail();try{return JSON.parse(text);}catch{fail();}
}
export function object(value) {return value!==null && typeof value==='object' && !Array.isArray(value);}
