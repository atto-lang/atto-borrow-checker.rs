// Host abstraction only. No compiler, guest or scheduler refinement.
function verify() {
  const assert = (p,m) => { if(!p) throw Error(m); };
  // A site is matched to the canonical MIR by ID, block, ordinal and node.
  // MayWait must map to explicit suspension, with no active incompatible loan.
  function accepts(sites, rows, attested, mutant="none") {
    const byId=new Map();
    for(const row of rows) {
      if(byId.has(row.id)) return false;
      byId.set(row.id,row);
    }
    for(const site of sites) {
      const row=byId.get(site.id);
      if(!row) { if(mutant==="omit") continue; return false; }
      byId.delete(site.id);
      if(row.block!==site.block||row.ordinal!==site.ordinal||row.node!==site.node) return false;
      if(row.effect==="unknown"&&mutant!=="unknown") return false;
      if(mutant!=="lowering" && (row.effect==="wait")!==site.suspend) return false;
      if(site.suspend&&site.loan&&mutant!=="loan") return false;
    }
    return byId.size===0&&(attested||mutant==="attest");
  }
  let checked=0,accepted=0;
  const mutants={omit:0,unknown:0,lowering:0,loan:0,attest:0};
  for(let flags=0;flags<16;flags++) {
    const sites=[0,1].map(i=>({id:i+1,block:i,ordinal:0,node:101+i,suspend:!!(flags&(1<<i)),loan:!!(flags&(4<<i))}));
    for(const e0 of ["none","wait","unknown","missing"])for(const e1 of ["none","wait","unknown","missing"]) {
      const rows=[e0,e1].flatMap((effect,i)=>effect==="missing"?[]:[{...sites[i],effect}]);
      for(const attested of [false,true]) {
        const expected=attested&&[e0,e1].every((effect,i)=>effect===(sites[i].suspend?"wait":"none")&&!(sites[i].suspend&&sites[i].loan));
        const got=accepts(sites,rows,attested);
        assert(got===expected,"census mismatch");
        assert(accepts(sites,rows.slice().reverse(),attested)===got,"row order");
        checked+=2;if(got)accepted++;
        for(const mutant of Object.keys(mutants))if(!got&&accepts(sites,rows,attested,mutant))mutants[mutant]++;
      }
    }
  }
  for(const count of Object.values(mutants))assert(count>0,"surviving mutant");
  const site={id:1,block:1,ordinal:0,node:2,suspend:false,loan:false};
  const row={...site,effect:"none"};
  for(const bad of [[row,row],[{...row,id:2}],[{...row,block:2}],[{...row,ordinal:1}],[{...row,node:3}],[row,{...row,id:2}]]) {
    assert(!accepts([site],bad,true),"identity mutation");checked++;
  }
  return {scope:"ABSTRACT_WAIT_CENSUS_ONLY",checked,accepted,mutants};
}
console.log(JSON.stringify(verify()));
