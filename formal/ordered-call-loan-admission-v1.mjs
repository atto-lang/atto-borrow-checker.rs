// Exhaustive finite reference model, not production Rust refinement.
function verifyCallLoanAdmission() {
  // Finite abstraction: one owner and two ordered arguments aliasing it.
  // effect: read/write/unknown; explicitMut is the caller's request.
  const effects=["read","write","unknown"], acts=[];
  for(const effect of effects)for(const explicitMut of [false,true])acts.push({kind:"arg",effect,explicitMut});
  acts.push({kind:"invoke"},{kind:"finish"},{kind:"abort"},{kind:"external-write"},{kind:"external-move"});
  const key=s=>JSON.stringify(s);
  const initial=writable=>({phase:"first",a:"none",b:"none",writable,owner:true});
  function step(s,op,mutant="") {
    const deny=()=>({accepted:false,state:s});
    const yes=(p={})=>({accepted:true,state:{...s,...p}});
    const active=[s.a,s.b].filter(x=>x!=="none");
    if(op.kind==="arg"){
      if(!["first","second"].includes(s.phase)||!s.owner||op.effect==="unknown")return deny();
      const mode=op.effect==="write"?"exclusive":"shared";
      if(mode==="exclusive"&&(!s.writable||(!op.explicitMut&&mutant!=="omit-mut")||active.length))return deny();
      if(mode==="shared"&&active.includes("exclusive")&&mutant!=="allow-alias")return deny();
      const slot=s.phase==="first"?"a":"b";
      return yes({[slot]:mode,phase:slot==="a"?"second":"ready",...(mutant==="consume-owner"?{owner:false}:{})});
    }
    if(op.kind==="invoke"&&s.phase==="ready")return yes({phase:"call",...(mutant==="early-release"?{a:"none",b:"none"}:{})});
    if(op.kind==="finish"&&s.phase==="call")return yes({phase:"done",a:"none",b:"none"});
    if(op.kind==="abort"&&["first","second","ready","call"].includes(s.phase))return yes({phase:"aborted",...(mutant==="leak-abort"?{}:{a:"none",b:"none"})});
    if(op.kind==="external-write"&&s.owner&&s.writable&&!active.length&&["first","second","ready"].includes(s.phase))return yes();
    if(op.kind==="external-move"&&s.owner&&!active.length&&s.phase==="first")return yes({owner:false,phase:"aborted"});
    return deny();
  }
  function audit(mutant="") {
    const queue=[initial(false),initial(true)], seen=new Set(queue.map(key));
    let edges=0, admitted=0, rejected=0, witnesses={read:false,write:false,alias:false,abort:false,finish:false};
    const require=(v,msg)=>{if(!v)throw Error(msg)};
    while(queue.length){
      const s=queue.shift();
      for(const op of acts){
        const r=step(s,op,mutant), n=r.state;edges++;
        const active=[s.a,s.b].filter(x=>x!=="none"), after=[n.a,n.b].filter(x=>x!=="none");
        require(!after.includes("exclusive")||after.length===1,"exclusive-alias");
        require(!after.length||n.owner,"borrow-owner-preserved");
        require(!after.includes("exclusive")||n.writable,"writable-authority");
        require(!["done","aborted"].includes(n.phase)||after.length===0,"terminal-drain");
        if(!r.accepted){rejected++;require(key(n)===key(s),"rejected-stutter");}
        else {
          admitted++;
          if(op.kind==="arg"){
            require(n.owner===s.owner,"loan-not-transfer");
            require(op.effect!=="unknown","unknown-effect");
            require(op.effect!=="write"||op.explicitMut,"explicit-mut-required");
            require(s.phase!=="second"||n.a===s.a,"first-loan-retained");
            if(op.effect==="read")witnesses.read=true;
            if(op.effect==="write")witnesses.write=true;
            if(n.a==="shared"&&n.b==="shared")witnesses.alias=true;
          }
          if(op.kind==="invoke")require(n.a===s.a&&n.b===s.b,"call-retains-loans");
          if(op.kind==="external-write"||op.kind==="external-move")require(active.length===0,"external-conflict");
          if(op.kind==="abort"&&active.length)witnesses.abort=true;
          if(op.kind==="finish")witnesses.finish=true;
        }
        if(!seen.has(key(n))){seen.add(key(n));queue.push(n);}
      }
    }
    require(Object.values(witnesses).every(Boolean),"vacuous-model");
    return {states:seen.size,edges,admitted,rejected,witnesses};
  }
  const result=audit();
  const expected={"omit-mut":"explicit-mut-required","allow-alias":"exclusive-alias","consume-owner":"borrow-owner-preserved","early-release":"call-retains-loans","leak-abort":"terminal-drain"};
  const detected={};
  for(const [mutant,reason] of Object.entries(expected)){
    try {audit(mutant);} catch(e){if(e.message!==reason)throw e;detected[mutant]=e.message;}
    if(!detected[mutant])throw Error("undetected mutant "+mutant);
  }
  return {...result,mutants:detected};
}
console.log(JSON.stringify(verifyCallLoanAdmission(),null,2));
