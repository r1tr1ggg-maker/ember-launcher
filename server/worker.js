// R2: binding DATA. Secrets: PRIVATE_KEY (PKCS8, base64), PUBLIC_KEY (PEM). KV: binding SESSIONS
const J=(o,s=200)=>new Response(JSON.stringify(o),{status:s,headers:{'content-type':'application/json'}});
const hex=b=>[...new Uint8Array(b)].map(x=>x.toString(16).padStart(2,'0')).join('');
const hash=async(a,d)=>hex(await crypto.subtle.digest(a,d));
async function uuid(name){
  const b=new Uint8Array(await crypto.subtle.digest('MD5',new TextEncoder().encode('OfflinePlayer:'+name)));
  b[6]=(b[6]&15)|48;b[8]=(b[8]&63)|128;return hex(b);
}
async function profile(env,origin,id,signed){
  const o=await env.DATA.get('u/'+id);if(!o)return null;
  const u=await o.json(),textures={};
  if(u.skin)textures.SKIN={url:`${origin}/textures/${u.skin}`};
  if(u.cape)textures.CAPE={url:`${origin}/textures/${u.cape}`};
  const value=btoa(JSON.stringify({timestamp:Date.now(),profileId:id,profileName:u.name,textures}));
  const p={name:'textures',value};
  if(signed){
    const key=await crypto.subtle.importKey('pkcs8',Uint8Array.from(atob(env.PRIVATE_KEY),c=>c.charCodeAt(0)),{name:'RSASSA-PKCS1-v1_5',hash:'SHA-1'},false,['sign']);
    p.signature=btoa(String.fromCharCode(...new Uint8Array(await crypto.subtle.sign('RSASSA-PKCS1-v1_5',key,new TextEncoder().encode(value)))));
  }
  return {id,name:u.name,properties:[p]};
}
export default {async fetch(req,env){
  const url=new URL(req.url),p=url.pathname,m=req.method,token=(req.headers.get('authorization')||'').slice(7);
  let x;
  if(p==='/')return J({meta:{serverName:'Ember'},skinDomains:[url.hostname],signaturePublickey:env.PUBLIC_KEY});
  if(m==='POST'&&(x=p.match(/^\/register\/(\w{3,16})$/))){
    if(token.length<32)return J({},401);
    const id=await uuid(x[1]),o=await env.DATA.get('u/'+id),t=await hash('SHA-256',new TextEncoder().encode(token));
    if(o)return (await o.json()).token===t?J({}):J({},409);
    await env.DATA.put('u/'+id,JSON.stringify({name:x[1],token:t}));return J({});
  }
  if(m==='PUT'&&(x=p.match(/^\/texture\/(\w{3,16})\/(skin|cape)$/))){
    const id=await uuid(x[1]),o=await env.DATA.get('u/'+id),u=o&&await o.json();
    if(!u||u.token!==await hash('SHA-256',new TextEncoder().encode(token)))return J({},403);
    if(+req.headers.get('content-length')>65536)return J({},413);
    const b=await req.arrayBuffer(),v=new DataView(b);
    if(b.byteLength<24||b.byteLength>65536||v.getUint32(0)!==0x89504e47)return J({},400);
    const w=v.getUint32(16),h=v.getUint32(20);
    if(w!==64||!(h===32||(x[2]==='skin'&&h===64)))return J({},400);
    u[x[2]]=await hash('SHA-256',b);
    await env.DATA.put('t/'+u[x[2]],b);await env.DATA.put('u/'+id,JSON.stringify(u));return J({});
  }
  if((x=p.match(/^\/textures\/([0-9a-f]{64})$/))){
    const o=await env.DATA.get('t/'+x[1]);
    return o?new Response(o.body,{headers:{'content-type':'image/png'}}):J({},404);
  }
  if((x=p.match(/^\/sessionserver\/session\/minecraft\/profile\/([0-9a-f]{32})$/))){
    const r=await profile(env,url.origin,x[1],url.searchParams.get('unsigned')==='false');
    return r?J(r):new Response(null,{status:204});
  }
  if(m==='POST'&&p==='/sessionserver/session/minecraft/join'){
    const b=await req.json(),o=await env.DATA.get('u/'+b.selectedProfile),u=o&&await o.json();
    if(!u||u.token!==await hash('SHA-256',new TextEncoder().encode(b.accessToken)))return J({},403);
    await env.SESSIONS.put(u.name+':'+b.serverId,b.selectedProfile,{expirationTtl:60});
    return new Response(null,{status:204});
  }
  if(p==='/sessionserver/session/minecraft/hasJoined'){
    const id=await env.SESSIONS.get(url.searchParams.get('username')+':'+url.searchParams.get('serverId'));
    return id?J(await profile(env,url.origin,id,true)):new Response(null,{status:204});
  }
  return J({},404);
}};
