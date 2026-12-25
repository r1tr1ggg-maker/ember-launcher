import fs from 'node:fs';
import crypto from 'node:crypto';
const base='https://raw.githubusercontent.com/r1tr1ggg-maker/ember-launcher/main/content/';
const info=JSON.parse(fs.readFileSync('content/info.json'));
const all=fs.existsSync('content/files')?fs.readdirSync('content/files',{recursive:true}):[];
const files=all.map(p=>p.replaceAll('\\','/')).filter(p=>fs.statSync('content/files/'+p).isFile()).map(p=>{
  const [minecraft,...rest]=p.split('/'),path=rest.join('/'),data=fs.readFileSync('content/files/'+p);
  return {minecraft,path,scope:{mods:'client_mods',config:'config',resourcepacks:'resourcepacks'}[rest[0]]||'fixes',
    overwrite:rest[0]!=='config'||info.forceConfig===true,size:data.length,
    sha256:crypto.createHash('sha256').update(data).digest('hex'),url:base+'files/'+p.split('/').map(encodeURIComponent).join('/')};
});
fs.writeFileSync('content/manifest.json',JSON.stringify({...info,files},null,2));
