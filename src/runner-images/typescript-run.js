'use strict';
const fs = require('node:fs');
const path = require('node:path');
const {spawnSync} = require('node:child_process');
const ROOT = process.env.ATOMIC_WORKSPACE || '/workspace', OUT = path.join(process.env.ATOMIC_TMP_DIR || '/tmp','ts-out');
function run(bin, args) {
  const result = spawnSync(bin, args, {cwd: ROOT, stdio: 'inherit', shell: false});
  if (result.error) throw result.error;
  if (result.signal) throw new Error(`Process terminated: ${result.signal}`);
  if (result.status !== 0) process.exit(result.status || 1);
}
function sourceFiles() {
  const files = [], manifests = []; let nodes = 0;
  function walk(dir, depth) {
    if (depth > 40) throw new Error('Project nesting limit exceeded');
    for (const name of fs.readdirSync(dir).sort()) {
      if (['node_modules','.git','.atomic-trash'].includes(name)) continue;
      if (++nodes > 20000) throw new Error('Project file count limit exceeded');
      const file = path.join(dir,name), st = fs.lstatSync(file);
      if (st.isSymbolicLink()) throw new Error('Project links are not supported');
      if (st.isDirectory()) walk(file,depth+1);
      else if (st.isFile()) {
        if (file.endsWith('.ts')) files.push(file);
        if (name === 'package.json') manifests.push(file);
      }
    }
  }
  walk(ROOT,0); return {files, manifests};
}
function compile(entry) {
  if (entry && (!entry.endsWith('.ts') || entry.startsWith('/') || entry.includes('\\') || entry.split('/').some(s=>!s || s==='.' || s==='..'))) throw new Error('Relative TypeScript entry required');
  const {files,manifests} = sourceFiles();
  if (!files.length) throw new Error('No TypeScript sources in project');
  const config = path.join(ROOT,'tsconfig.json');
  const project = fs.existsSync(config);
  const args = project ? ['--project', config] : ['--target','ES2022','--module','NodeNext','--moduleResolution','NodeNext',...(entry ? [path.join(ROOT,entry)] : files)];
  args.push('--rootDir',ROOT,'--outDir',OUT,'--noEmit','false','--noEmitOnError','true','--emitDeclarationOnly','false','--incremental','false','--typeRoots',ROOT+'/node_modules/@types,/usr/local/lib/node_modules/@types','--types','node');
  run('/usr/local/bin/tsc',args);
  // Only Node's module-format marker is copied; package scripts are never invoked.
  for (const file of manifests) {
    const meta=JSON.parse(fs.readFileSync(file,'utf8'));
    if (meta.type !== 'module' && meta.type !== 'commonjs') continue;
    const dest=path.join(OUT,path.relative(ROOT,file));
    fs.mkdirSync(path.dirname(dest),{recursive:true});
    fs.writeFileSync(dest,JSON.stringify({type:meta.type}));
  }
  if (fs.existsSync(path.join(ROOT,'node_modules'))) fs.symlinkSync(path.join(ROOT,'node_modules'),path.join(OUT,'node_modules'),'dir');
  return OUT;
}
module.exports = {compile,run};
if (require.main === module) {
  try {
    const entry=process.argv[2];
    if(entry==='--check'){compile();process.exit(0);} if (!entry) throw new Error('TypeScript entry .ts required');
    const out=compile(entry), script=path.join(out,entry.replace(/\.ts$/,'.js'));
    if (!fs.existsSync(script)) throw new Error('Entry was not emitted; check tsconfig files/include/rootDir');
    run('/usr/local/bin/node',[script,...process.argv.slice(3)]);
  } catch (e) {console.error(e.message);process.exit(1);}
}
