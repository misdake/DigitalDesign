"""Export a verified Tank Racer snapshot with portable source locations."""
import argparse
import json
from pathlib import Path
import re
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / 'tools'))
from application_artifact import Artifact, canonical, digest


def slashes(value):
    return re.sub(r'[\\/]+', '/', value).removeprefix('/?/')


def prefix(path, suffix):
    if not path.endswith(suffix):
        raise ValueError(f'Expected Tank Racer path ending in {suffix}')
    return path[:-len(suffix)]


def path_rewriter(artifact):
    manifest = artifact.manifest
    entry, = (name for name, value in manifest['source_map'].items()
              if value['origin'] and value['origin']['location']['path'].endswith(
                  'applications/tankracer/driving/main.rs'))
    relative = manifest['source_map'][entry]['origin']['location']['path']
    repository = prefix(slashes(entry), '/' + relative)
    reference, = (prefix(slashes(row['origin']['path']), '/Cargo.toml')
                  for row in manifest['declared_inputs']
                  if row['origin']['kind'] == 'external'
                  and slashes(row['origin']['path']).endswith('/Cargo.toml'))
    asset_source = artifact.files['boot_resources.rs'].decode('utf-8')
    first_asset = re.search(r'include_bytes!\(("(?:\\.|[^"\\])*")\)', asset_source)
    if first_asset is None:
        raise ValueError('Snapshot has no generated Tank Racer resource paths')
    generated, marker, _ = slashes(json.loads(first_asset[1])).partition('/tankracer-driving-assets/')
    if not marker:
        raise ValueError('Snapshot does not contain raw Tank Racer resource paths')
    roots = {generated: '.', repository: 'repository', reference: 'reference'}
    patterns = [
        r'[\\/]+'.join(map(re.escape, root.split('/')))
        for root in sorted(roots, key=len, reverse=True)
    ]
    pattern = re.compile(r'(?:[\\/]{2,}\?[\\/]+)?(?P<root>' + '|'.join(patterns)
                         + r')[\\/]+(?P<suffix>[^\s"\x27<>]+)')
    return lambda value: pattern.sub(
        lambda match: roots[slashes(match['root'])] + '/' + slashes(match['suffix']), value)


def rewrite_json(value, replace):
    if isinstance(value, dict):
        return {replace(key): rewrite_json(item, replace) for key, item in value.items()}
    if isinstance(value, list):
        return [rewrite_json(item, replace) for item in value]
    return replace(value) if isinstance(value, str) else value


def export_snapshot(source, output):
    artifact = Artifact(source)
    if output.exists() or output.is_relative_to(artifact.root):
        raise ValueError('Choose a fresh directory outside the source snapshot')
    replace = path_rewriter(artifact)
    files = {}
    renamed, hashes = {}, {}
    for name, data in artifact.files.items():
        original_hash = digest(data)
        if name.endswith('.json'):
            value = json.loads(data)
            updated = rewrite_json(value, replace)
            if value != updated:
                data = json.dumps(updated, indent=2, ensure_ascii=False).encode('utf-8') + b'\n'
        elif name.endswith(('.asm', '.dbg', '.rs')) or name.startswith('application.inputs/'):
            try:
                source_text = data.decode('utf-8')
            except UnicodeDecodeError:
                pass
            else:
                data = replace(source_text).encode('utf-8')
        new_hash = digest(data)
        if new_hash != original_hash:
            hashes[original_hash] = new_hash
            if name.startswith('application.inputs/'):
                renamed[name] = 'application.inputs/' + new_hash
        key = renamed.get(name, name)
        if key in files and files[key] != data:
            raise ValueError(f'Conflicting snapshot member: {key}')
        files[key] = data

    manifest = rewrite_json(artifact.manifest, replace)
    for entry in manifest['declared_inputs']:
        if re.match(r'^(?:[a-zA-Z]:)?[\\/]', entry['origin']['path']):
            raise ValueError('Unmapped absolute build input: ' + entry['origin']['path'])
        entry['file'] = renamed.get(entry['file'], entry['file'])
    for entry in manifest['source_map'].values():
        entry['file'] = renamed.get(entry['file'], entry['file'])
        entry['sha256'] = digest(files[entry['file']])
        origin = entry['origin']
        if origin:
            sha = origin['input_sha256']
            origin['input_sha256'] = hashes.get(sha, sha)
    for resource in manifest['resources']:
        if resource.get('file') in renamed:
            raise ValueError('Portable export would alter a boot resource')
    manifest['files'] = {name: {'bytes': len(data), 'sha256': digest(data)} for name, data in files.items()}
    del manifest['artifact_id']
    manifest['artifact_id'] = digest(canonical(manifest))

    with tempfile.TemporaryDirectory(prefix='.portable-', dir=output.parent) as temp:
        staged = Path(temp) / 'snapshot'
        for name, data in files.items():
            path = staged / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        (staged / 'application.build.json').write_bytes(
            json.dumps(manifest, indent=2, sort_keys=True, ensure_ascii=False).encode('utf-8') + b'\n')
        portable = Artifact(staged)
        if portable.files[manifest['package']] != artifact.files[manifest['package']]:
            raise ValueError('Portable export changed the boot image')
        staged.rename(output)
    return manifest['artifact_id']


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('source', type=Path)
    parser.add_argument('output', type=Path)
    args = parser.parse_args()
    print(export_snapshot(args.source, args.output.resolve()))


if __name__ == '__main__':
    main()
