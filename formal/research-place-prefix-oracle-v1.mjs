// Research draft: Specify conservative place overlap for projected borrows
// Polonius / place-based lifetimes; complements existing closed-loan path oracle and disjoint-field work; no lifetime inference change.
// Scope: host-only finite oracle. NOT guest/compiler/runtime evidence or a general proof.
// Run: node formal/research-place-prefix-oracle-v1.mjs
// Wave 2: stronger finite model and regression assertions; not guest evidence.
// Wave 2: exhaustive finite model and regression assertions; not guest evidence.
(function suite(){
 const check=(x,m)=>{if(!x)throw Error(m)};
 // Root identity means a proven distinct allocation, not a variable or pointer spelling.
 // Only known product fields are disjoint; unknown aliasing, unions and other projections overlap.
function overlap(a,b){
 // Different allocation roots imply disjointness only for inline product paths.
 // A dereference can redirect to the same allocation even from distinct root fields.
 const inline=p=>p&&Number.isSafeInteger(p.root)&&p.root>0&&Array.isArray(p.path)&&p.path.every(x=>x&&x.kind==="field"&&x.layout==="product"&&typeof x.key==="string"&&x.key.length>0);
 if(!inline(a)||!inline(b))return true;
 if(a.root!==b.root)return false;
 for(let i=0;i<Math.min(a.path.length,b.path.length);i++)if(a.path[i].key!==b.path[i].key)return false;
 return true;
}
 const f=(key,layout="product")=>({kind:"field",key,layout}),p=(...path)=>({root:1,path});
 const cases=[[p(),p(f("a")),true],[p(f("a")),p(f("b")),false],[p(f("a")),p(f("a"),f("b")),true],[p({kind:"index",key:0}),p({kind:"index",key:1}),true],[p(f("a")),p(f("b","union")),true],[p(f("a","union")),p(f("b","union")),true],[p(f("a")),{root:null,path:[f("b")]},true],[p(f("a")),{root:2,path:[f("a")]},false]];
 for(const [a,b,w] of cases){check(overlap(a,b)===w,"expected overlap");check(overlap(b,a)===w,"symmetry");}
 const paths=[[],[f("a")],[f("b")],[f("a"),f("a")],[f("a"),f("b")]],leaves=[["a","a"],["a","b"],["b","a"],["b","b"]];
 for(const a of paths)for(const b of paths){const cover=(path,l)=>path.every((x,i)=>x.key===l[i]);check(overlap(p(...a),p(...b))===leaves.some(l=>cover(a,l)&&cover(b,l)),"leaf intersection oracle");}
function aliasRegressions(overlap){
 const check=(x,m)=>{if(!x)throw Error(m)};
 const f=key=>({kind:"field",key,layout:"product"}),d={kind:"deref"},p=(root,...path)=>({root,path});
 const cases=[[p(1,f("a"),d),p(2,f("a"),d),true],[p(1,f("a"),d),p(1,f("b"),d),true],[p(1,f("a")),p(2,f("a"),d),true],[p(undefined,f("a")),p(2,f("a")),true],[p(1,f("a")),p(2,f("a")),false],[p(1,f("a")),p(1,f("b")),false],[p(1,f("a")),p(1,f("a"),f("b")),true],[p(1,{kind:"field",layout:"product"}),p(2,f("b")),true]];
 for(const [a,b,w] of cases){check(overlap(a,b)===w,"alias/unknown regression");check(overlap(b,a)===w,"symmetry");}
 const paths=[[],[f("a")],[f("b")],[f("a"),f("a")],[f("a"),f("b")],[f("b"),f("a")],[f("b"),f("b")]];
 const leaves=[["a","a"],["a","b"],["b","a"],["b","b"]];let count=0;
 for(const r of [1,2])for(const s of [1,2])for(const a of paths)for(const b of paths){const cover=(path,l)=>path.every((x,i)=>x.key===l[i]);const want=r===s&&leaves.some(l=>cover(a,l)&&cover(b,l));check(overlap(p(r,...a),p(s,...b))===want,"inline leaf oracle");count++;}
 return {pairCases:count,regressions:cases.length,scope:"finite inline product paths; conservative opaque projection handling"};
}
 console.log(JSON.stringify(aliasRegressions(overlap)));
})();
console.log("host model assertions passed");
