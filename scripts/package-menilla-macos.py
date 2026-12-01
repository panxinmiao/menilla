#!/usr/bin/env python3
"""Build the native macOS test client and a ZIP containing the signed app."""

import argparse
import json
import plistlib
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]


def output(*command):
    return subprocess.check_output(command, cwd=ROOT, text=True).strip()


def make_icon(resources, work):
    source = ROOT / 'crates/menilla/assets/Menilla.png'
    iconset = work / 'Menilla.iconset'
    iconset.mkdir()
    for points in (16, 32, 128, 256, 512):
        for scale, suffix in ((1, ''), (2, '@2x')):
            size = str(scale * points)
            dest = iconset / f'icon_{points}x{points}{suffix}.png'
            subprocess.run(['sips', '-z', size, size, source, '--out', dest],
                           stdout=subprocess.DEVNULL, check=True)
    subprocess.run(['iconutil', '-c', 'icns', iconset, '-o', resources / 'Menilla.icns'], check=True)


def package(destination):
    subprocess.run(['cargo', 'build', '--release', '--locked', '-p', 'menilla',
                    '--no-default-features'], cwd=ROOT, check=True)
    metadata = json.loads(output('cargo', 'metadata', '--no-deps', '--locked', '--format-version', '1'))
    version = next(p['version'] for p in metadata['packages'] if p['name'] == 'menilla')
    binary = Path(metadata['target_directory']) / 'release/menilla'
    arch = output('lipo', '-archs', binary).replace(' ', '-')
    minimum_os = re.search(r'^\s*minos\s+(\S+)', output('vtool', '-show-build', binary), re.M)[1]
    revision = output('git', 'rev-parse', '--short', 'HEAD')
    build = output('git', 'rev-list', '--count', 'HEAD')
    label = f'Menilla-{version}-{revision}-macOS-{arch}'
    destination.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=destination) as scratch:
        work = Path(scratch)
        release = work / label
        app = release / 'Menilla.app'
        contents = app / 'Contents'
        resources = contents / 'Resources'
        documents = resources / 'TestClient'
        documents.mkdir(parents=True)
        (contents / 'MacOS').mkdir()
        shutil.copy2(binary, contents / 'MacOS/menilla')
        for license_file in ('LICENSE-MIT', 'LICENSE-APACHE'):
            shutil.copyfile(ROOT / license_file, resources / license_file)
        template = (ROOT / 'scripts/test-client/notice.html').read_text(encoding='utf-8')
        for name, title in [('eula', '客户端确认流程测试'), ('tos', '服务说明窗口测试'),
                            ('scan', '运行提示窗口测试'), ('contest', '附加提示窗口测试')]:
            (documents / f'{name}.html').write_text(template.replace('{{NOTICE_TITLE}}', title), encoding='utf-8')
        make_icon(resources, work)
        with (contents / 'Info.plist').open('wb') as stream:
            plistlib.dump({
                'CFBundleInfoDictionaryVersion': '6.0', 'CFBundlePackageType': 'APPL',
                'CFBundleIdentifier': 'org.menilla.testclient', 'CFBundleName': 'Menilla',
                'CFBundleDisplayName': 'Menilla', 'CFBundleExecutable': 'menilla',
                'CFBundleIconFile': 'Menilla.icns', 'CFBundleShortVersionString': version,
                'CFBundleVersion': build, 'LSMinimumSystemVersion': minimum_os,
                'LSApplicationCategoryType': 'public.app-category.role-playing-games',
                'NSHighResolutionCapable': True,
            }, stream)
        subprocess.run(['codesign', '--force', '--sign', '-', app], check=True)
        subprocess.run(['codesign', '--verify', '--strict', app], check=True)
        subprocess.run(['ditto', '-c', '-k', '--keepParent', app, release / f'{label}.zip'], check=True)
        # Each export is complete before it becomes visible next to earlier builds.
        target = destination / label
        if target.exists():
            target = Path(tempfile.mkdtemp(prefix=f'{label}-', dir=destination))
        release.replace(target)
    print(target / 'Menilla.app')
    print(target / f'{label}.zip')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('destination', nargs='?', type=Path, default=ROOT / 'out/macos-test-client')
    args = parser.parse_args()
    if sys.platform != 'darwin':
        parser.error('macOS with Xcode command line tools is required')
    package(args.destination.resolve())
