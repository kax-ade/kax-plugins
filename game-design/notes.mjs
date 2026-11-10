export const SUGGESTED_CHAPTERS = ['Overview','Gameplay','Content','Things','Values','Art','Sound','Interface','Decisions'];
const MAX_CHAPTER = 64 * 1024;
function invalid(message) { throw new Error(message); }
/** A chapter is a level-two ATX heading outside fenced code. Offsets retain every untouched byte. */
function scan(text) {
  const found=[];let offset=0,fence;
  for (const line of text.match(/[^\n]*(?:\n|$)/g) ?? []) {
    if (!line) continue;
    const content=line.replace(/\r?\n$/,'');
    const marker=/^ {0,3}(`{3,}|~{3,})(.*)$/.exec(content);
    if (fence) {
      if (marker && marker[1][0]===fence.character && marker[1].length>=fence.length && !marker[2].trim()) fence=undefined;
    } else if (marker && !(marker[1][0]==='`' && marker[2].includes('`'))) {
      fence={character:marker[1][0],length:marker[1].length};
    } else {
      const heading=/^ {0,3}##[ \t]+(.+?)[ \t]*$/.exec(content);
      if (heading) {
        const title=heading[1].replace(/[ \t]+#+[ \t]*$/,'').trim();
        if (title) found.push({title,start:offset,bodyStart:offset+line.length});
      }
    }
    offset+=line.length;
  }
  return {found,fence};
}
export function chapters(text) {
  const {found}=scan(text);
  return found.map((chapter,index)=>({ ...chapter, end:found[index+1]?.start ?? text.length, text:text.slice(chapter.bodyStart,found[index+1]?.start ?? text.length), duplicate:found.filter(other=>other.title===chapter.title).length>1 }));
}
export function replaceChapter(text,input) {
  if (!input || typeof input.title!=='string' || !input.title || input.title.length>160 || /[\r\n\0]/.test(input.title)) invalid('Choose a valid chapter.');
  if (typeof input.text!=='string' || input.text.includes('\0') || Buffer.byteLength(input.text)>MAX_CHAPTER) invalid('The chapter is too large or contains invalid text.');
  if (chapters(input.text).length) invalid('Use smaller headings inside a chapter; a level-two heading starts another chapter.');
  if (scan(input.text).fence) invalid('Close the code fence before saving this chapter.');
  const matches=chapters(text).filter(chapter=>chapter.title===input.title);
  if (matches.length>1) invalid('This chapter has duplicate headings. Resolve the ambiguous document in a text editor first.');
  const current=matches[0];
  if ((current?.text ?? null)!==input.expected) invalid('This chapter changed on disk. Keep your draft and compare it with the latest text.');
  const eol=text.includes('\r\n')?'\r\n':'\n';
  let body=input.text;
  if (current) {
    if (body===current.text) return text;
    if (current.end<text.length && body && !body.endsWith('\n')) body+=eol;
    const prefix=text.slice(0,current.bodyStart);
    return prefix+(prefix.endsWith('\n')?'':eol)+body+text.slice(current.end);
  }
  if (!SUGGESTED_CHAPTERS.includes(input.title)) invalid('Choose a suggested chapter to add.');
  if (scan(text).fence) invalid('Close the existing code fence before adding a chapter.');
  const separator=!text?'':text.endsWith(eol+eol)?'':text.endsWith(eol)?eol:eol+eol;
  return `${text}${separator}## ${input.title}${eol}${body}${body.endsWith('\n')?'':eol}`;
}
