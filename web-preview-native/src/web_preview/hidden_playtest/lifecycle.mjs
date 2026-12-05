// One cleanup promise owns the bounded launch even when stdin closes mid-spawn.
export function browserCustody(launch, afterClose=async()=>{}) {
 const ready=Promise.resolve().then(launch);
 let cleanup;
 return {ready,close:()=>cleanup??=(async()=>{
  const browser=await ready.catch(()=>undefined);
  await browser?.close().catch(()=>{});
  await afterClose();
 })()};
}
