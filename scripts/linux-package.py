#!/usr/bin/env python3
"""Build a self-contained Unibrow directory without touching user profiles."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import tarfile

ROOT = Path(__file__).resolve().parents[1]
REQUIRED = ('libcef.so', 'resources.pak', 'chrome_100_percent.pak', 'chrome_200_percent.pak',
            'icudtl.dat', 'v8_context_snapshot.bin', 'archive.json', 'locales/en-US.pak')
OPTIONAL = ('chrome-sandbox', 'libEGL.so', 'libGLESv2.so', 'libvk_swiftshader.so',
            'libvulkan.so.1', 'vk_swiftshader_icd.json', 'CREDITS.html', 'LICENSE.txt',
            'snapshot_blob.bin', 'licenses')


def validate(directory):
    missing = [name for name in REQUIRED if not (directory/name).is_file()]
    if missing:
        raise SystemExit(f'Incomplete CEF in {directory}. Missing {", ".join(missing)}')
    name = json.loads((directory/'archive.json').read_text())['name']
    if not name.startswith('cef_binary_154.0.34+'):
        raise SystemExit(f'Need CEF 154.0.34, found {name}. Unset CEF_PATH for stock CEF.')
    print(name)


def build():
    for tool in ('cargo', 'c++', 'pkg-config', 'ldd', 'strip'):
        if not shutil.which(tool):
            raise SystemExit(f'Missing build tool {tool}. See docs/DESKTOP.md')
    if os.environ.get('CEF_PATH'):
        validate(Path(os.environ['CEF_PATH']))
    result = subprocess.run(['cargo', 'build', '-p', 'shell', '--locked', '--message-format=json-render-diagnostics'],
                            text=True, stdout=subprocess.PIPE, check=True, cwd=ROOT)
    events = [json.loads(line) for line in result.stdout.splitlines()]
    binary = next(Path(e['executable']) for e in events if e.get('executable') and e['target']['name']=='agent-unibrow')
    cef = next(Path(path) for e in events if e['reason']=='build-script-executed'
               for key, path in e['env'] if key=='UNIBROW_CEF_DIR')
    validate(cef)
    return binary, cef


def copy_cef_license(cef, runtime):
    # The standard downloader flattens Resources and Release, omitting
    # the top-level CEF license. Read just that file from its cached tarball.
    if (runtime/'LICENSE.txt').is_file():
        return
    name = json.loads((cef/'archive.json').read_text())['name']
    archive = cef.parent / Path(name).name
    if archive.is_file():
        with tarfile.open(archive, 'r|bz2') as data:
            for member in data:
                if member.isfile() and Path(member.name).name == 'LICENSE.txt':
                    (runtime/'LICENSE.txt').write_bytes(data.extractfile(member).read())
                    return
    raise SystemExit('Missing CEF LICENSE.txt. Restore the original archive or put its license in CEF_PATH.')


def check(dest):
    validate(dest/"unibrow-cef")
    for name in ('LICENSE.txt', 'CREDITS.html'):
        if not (dest/'unibrow-cef'/name).is_file():
            raise SystemExit(f'Missing CEF {name}')
    output = subprocess.check_output(['ldd', dest/'agent-unibrow'], text=True,
                                     env={k:v for k,v in os.environ.items() if k!='LD_LIBRARY_PATH'})
    missing = [s.strip() for s in output.splitlines() if 'not found' in s]
    if missing or str(dest/'unibrow-cef'/'libcef.so') not in output:
        raise SystemExit('Check runtime libraries and $ORIGIN. ' + ', '.join(missing))
    probe = "import gi; gi.require_foreign('cairo'); gi.require_version('Gtk','3.0'); gi.require_version('Poppler','0.18'); from gi.repository import Gtk, Poppler"
    if subprocess.run(['python3', '-I', '-c', probe], stderr=subprocess.DEVNULL).returncode:
        print("Optional printing unavailable. See docs/DESKTOP.md for GTK, Python GI, Cairo and Poppler.")


def package(dest):
    if dest.exists():
        raise SystemExit(f'{dest} already exists. Choose a new empty location.')
    binary, cef = build()
    dest.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=dest.parent) as staging:
        out = Path(staging)/'unibrow'
        out.mkdir()
        subprocess.run(['strip', '--strip-debug', '-o', out/binary.name, binary], check=True)
        runtime = out/"unibrow-cef"
        runtime.mkdir()
        for name in (*REQUIRED, *OPTIONAL, 'locales'):
            src = cef/name
            if name.startswith('locales/') or not src.exists():
                continue
            if src.is_dir():
                shutil.copytree(src, runtime/name)
            else:
                shutil.copy2(src, runtime/name)
        copy_cef_license(cef, runtime)
        for name in ('LICENSE-APACHE', 'LICENSE-MIT'):
            shutil.copy2(ROOT/name, out/name)
        check(out)
        out.rename(dest)



if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=Path)
    parser.add_argument('--check', action='store_true')
    args = parser.parse_args()
    dest = args.directory.resolve()
    (check if args.check else package)(dest)
    print(f"Ready to run {dest/'agent-unibrow'}")
