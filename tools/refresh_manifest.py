"""Refresh developer checkout manifest using the release source allowlist."""
import importlib.util,json,pathlib,tempfile
ROOT=pathlib.Path(__file__).resolve().parents[1]
spec=importlib.util.spec_from_file_location('atomic_builder',ROOT/'tools/build_bundle.py');b=importlib.util.module_from_spec(spec);spec.loader.exec_module(b)
def refresh():
 with tempfile.TemporaryDirectory(prefix='atomic-manifest-') as name:
  out=pathlib.Path(name)/'source';b.build(ROOT/'src',out)
  # The developer checkout must contain exactly the normalized bytes recorded.
  manifest=json.loads((out/'manifest.json').read_text())
  for item in manifest['files']:
   p=ROOT/item['path']
   if p.read_bytes()!=(out/item['path']).read_bytes():p.write_bytes((out/item['path']).read_bytes())
  (ROOT/'manifest.json').write_bytes((out/'manifest.json').read_bytes())
 return len(manifest['files'])
if __name__=='__main__':print('Manifest source files:',refresh())
