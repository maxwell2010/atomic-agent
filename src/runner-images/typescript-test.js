'use strict';
const fs = require('node:fs');
const path = require('node:path');
const {compile,run} = require('/runner/typescript-run.js');
try {
  const root=compile(), tests=[];
  function walk(dir) {
    for (const name of fs.readdirSync(dir).sort()) {
      if (name === 'node_modules') continue;
      const file=path.join(dir,name), st=fs.lstatSync(file);
      if (st.isDirectory()) walk(file);
      else if (st.isFile() && /\.test\.js$/.test(name)) tests.push(file);
    }
  }
  walk(root);
  if (!tests.length) throw new Error('No compiled *.test.js tests found; name tests *.test.ts');
  run('/usr/local/bin/node',['--test',...tests]);
} catch (e) {console.error(e.message);process.exit(1);}
