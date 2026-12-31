#!/usr/bin/env python3
"""Build a self-contained Unibrow directory without touching user profiles."""
import argparse
import json
import os
from pathlib import Path
import shutil
import struct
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
    if not name.startswith('cef_binary_158.0.7+'):
        raise SystemExit(f'Need CEF 158.0.7, found {name}. Use --stock-cef for stock CEF.')
    print(name)


def build_env(stock):
    # Match the local runtime selected by the development and nightly runners.
    env = os.environ.copy()
    local = ROOT/'.cef/nightly-codecs'
    if stock:
        env.pop('CEF_PATH', None)
    elif env.get('CEF_PATH') or local.is_symlink() or local.is_dir():
        cef = Path(env.get('CEF_PATH') or local).resolve()
        validate(cef)
        env['CEF_PATH'] = str(cef)
    return env


def build(stock):
    for tool in ('cargo', 'c++', 'pkg-config', 'ldd', 'strip'):
        if not shutil.which(tool):
            raise SystemExit(f'Missing build tool {tool}. See docs/DESKTOP.md')
    env = build_env(stock)
    result = subprocess.run(['cargo', 'build', '-p', 'shell', '--locked', '--message-format=json-render-diagnostics'],
                            text=True, stdout=subprocess.PIPE, check=True, cwd=ROOT, env=env)
    events = [json.loads(line) for line in result.stdout.splitlines()]
    binary = next(Path(e['executable']) for e in events if e.get('executable') and e['target']['name']=='agent-unibrow')
    cef = next(Path(path) for e in events if e['reason']=='build-script-executed'
               for key, path in e['env'] if key=='UNIBROW_CEF_DIR')
    validate(cef)
    if env.get('CEF_PATH') and not cef.samefile(env['CEF_PATH']):
        raise SystemExit(f"Cargo used {cef} instead of {env['CEF_PATH']}. Check the CEF build cache.")
    return binary, cef


def copy_cef_license(cef, runtime):
    # The standard downloader flattens Resources and Release, omitting
    # the top-level CEF license. Read just that file from its cached tarball.
    if (runtime/'LICENSE.txt').is_file():
        return
    if (cef/'licenses/LICENSE-CEF').is_file():
        shutil.copy2(cef/'licenses/LICENSE-CEF', runtime/'LICENSE.txt')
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


def copy_cef_credits(cef, runtime):
    # Arch embeds chrome://credits in the matching Chromium resource pack.
    if (runtime/'CREDITS.html').is_file():
        return
    header = cef/'include/cef_pack_resources.h'
    if not header.is_file() or not shutil.which('brotli'):
        raise SystemExit('Supply CREDITS.html or install brotli and the matching CEF headers.')
    key = next((int(line.split()[2]) for line in header.read_text().splitlines()
                if line.startswith('#define IDR_ABOUT_UI_CREDITS_HTML ')), None)
    # DataPack v5 has a 12-byte header and (id, offset) pairs with a sentinel.
    data = (cef/'resources.pak').read_bytes()
    version, count = struct.unpack_from('<I4xH', data)
    if version == 5 and len(data) >= 12 + 6 * (count + 1):
        for i in range(count):
            entry, start, _, end = struct.unpack_from('<HIHI', data, 12 + i * 6)
            if entry != key:
                continue
            resource = data[start:end]
            if resource.startswith(b'\x1e\x9b'):
                # Chromium prefixes Brotli with a marker and a six-byte size.
                html = subprocess.check_output(['brotli', '-dc'], input=resource[8:])
                if len(html) == int.from_bytes(resource[2:8], 'little') and b'<title>Credits</title>' in html:
                    (runtime/'CREDITS.html').write_bytes(html)
                    return
            break
    raise SystemExit('Cannot extract matching credits. Supply CREDITS.html in the CEF directory.')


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


def package(dest, stock):
    if dest.exists():
        raise SystemExit(f'{dest} already exists. Choose a new empty location.')
    binary, cef = build(stock)
    dest.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=dest.parent) as staging:
        out = Path(staging)/'unibrow'
        out.mkdir()
        subprocess.run(['strip', '--strip-debug', '-o', out/binary.name, binary], check=True)
        runtime = out/"unibrow-cef"
        runtime.mkdir()
        # A codec-enabled build can bring a library the system may lack.
        bundled = [path.name for path in cef.glob('libsimdutf.so.*')]
        for name in (*REQUIRED, *OPTIONAL, *bundled, 'locales'):
            src = cef/name
            if name.startswith('locales/') or not src.exists():
                continue
            if src.is_dir():
                shutil.copytree(src, runtime/name)
            else:
                shutil.copy2(src, runtime/name)
        copy_cef_license(cef, runtime)
        copy_cef_credits(cef, runtime)
        for name in ('LICENSE-APACHE', 'LICENSE-MIT'):
            shutil.copy2(ROOT/name, out/name)
        # The fonts inside the program ask for their license to come along.
        for font in ('Lato', 'JetBrainsMono'):
            shutil.copy2(ROOT/'crates/shell/fonts'/f'{font}-OFL.txt', out/f'LICENSE-{font}-OFL.txt')
        check(out)
        out.rename(dest)



if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--check', action='store_true')
    mode.add_argument('--stock-cef', action='store_true',
                      help='Build with stock CEF even when CEF_PATH or .cef/nightly-codecs is set')
    args = parser.parse_args()
    dest = args.directory.resolve()
    if args.check:
        check(dest)
    else:
        package(dest, args.stock_cef)
    print(f"Ready to run {dest/'agent-unibrow'}")
