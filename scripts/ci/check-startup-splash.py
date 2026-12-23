#!/usr/bin/env python3
"""Capture the actual GUI's splash and ordinary window on an isolated X server."""
import argparse
import json
import os
from pathlib import Path
import signal
import subprocess
import time
import cv2
import numpy as np


def frame():
    data = subprocess.check_output(['import', '-silent', '-window', 'root', 'png:-'], timeout=8)
    img = cv2.imdecode(np.frombuffer(data, dtype=np.uint8), cv2.IMREAD_COLOR)
    if img is None:
        raise RuntimeError('Unable to capture the X display')
    return img


def templates(art, edition):
    # Reduce the matching cost but search a range of sizes to tolerate DPI and
    # the renderer's aspect-preserving fit. Progress text covers only the very
    # bottom of the Qt image, so retain the edition title/subtitle above it.
    widths = [720] if edition == 'classic' else range(800, 1001, 10)
    for width in widths:
        height = round(width * art.shape[0] / art.shape[1])
        thumb = cv2.resize(art, (round(width / 3), round(height / 3)), interpolation=cv2.INTER_AREA)
        yield thumb[:round(thumb.shape[0] * .88)] if edition == 'classic' else thumb


def match(img, refs):
    thumb = cv2.resize(img, (img.shape[1] // 3, img.shape[0] // 3), interpolation=cv2.INTER_AREA)
    return max((cv2.minMaxLoc(cv2.matchTemplate(thumb, ref, cv2.TM_CCOEFF_NORMED))[1]
                for ref in refs if ref.shape[0] <= thumb.shape[0] and ref.shape[1] <= thumb.shape[1]), default=0.)


def main():
    p = argparse.ArgumentParser()
    p.add_argument('edition', choices=('classic', 'tri7'))
    p.add_argument('binary', type=Path)
    p.add_argument('art', type=Path)
    p.add_argument('output', type=Path)
    a = p.parse_args()
    # Fail closed before starting any wallet: the enclosing runner must have
    # entered a fresh network namespace with only loopback.
    interfaces = json.loads(subprocess.check_output(['ip', '-j', 'link', 'show'], timeout=5))
    if [link['ifname'] for link in interfaces] != ['lo']:
        raise RuntimeError('Refusing to launch wallet outside a loopback-only network namespace')
    art = cv2.imread(str(a.art), cv2.IMREAD_COLOR)
    if art is None or art.shape[1] <= art.shape[0]:
        raise RuntimeError('Invalid startup image')
    refs = list(templates(art, a.edition))
    a.output.mkdir(parents=True, exist_ok=True)
    home = Path(os.environ['HOME'])
    data = home / 'data'
    data.mkdir()
    title = 'Cryptographic Triangles Classic' if a.edition == 'classic' else 'Cryptographic Triangles Tri7'
    args = [str(a.binary.resolve())]
    if a.edition == 'classic':
        # This is a disposable, no-egress GUI diagnostic, not normal network
        # operation. The production Tor boot cannot complete in this namespace.
        # Use the existing explicit recovery options, not a product-code change.
        args += [f'-datadir={data}', '-listen=0', '-connect=0', '-dnsseed=0', '-staking=0',
                 '-notor=1', '-recovery-mode=1', '-i2p=0', '-splash=1']
    else:
        args += ['--wallet', str(data / 'wallet.dat'), '--state-dir', str(data), '--profile-dir', str(home / 'profile'), '--rpc', 'none']
    # Preserve diagnostics in the disposable fixture rather than throwing
    # away the Rust panic / Qt startup error. Never upload wallet files.
    stderr_path = home / 'wallet-stderr.log'
    with stderr_path.open('wb') as stderr:
        proc = subprocess.Popen(args, cwd=home, start_new_session=True,
                                stdout=subprocess.DEVNULL, stderr=stderr)
    try:
        deadline = time.monotonic() + 65
        seen = False
        normal_since = None
        best = 0.
        while time.monotonic() < deadline:
            if proc.poll() is not None:
                raise RuntimeError(f'Wallet quit unexpectedly: {proc.returncode}')
            screenshot = frame()
            score = match(screenshot, refs)
            best = max(best, score)
            if score >= .89:
                if not seen:
                    cv2.imwrite(str(a.output / 'startup.png'), screenshot)
                    print(f'Startup artwork visible, similarity {score:.3f}', flush=True)
                seen = True
                normal_since = None
            elif seen:
                # Confirm a visible wallet window with the exact edition title.
                windows = subprocess.run(['xdotool', 'search', '--onlyvisible', '--name', title], capture_output=True, timeout=4)
                if windows.returncode == 0 and windows.stdout.strip():
                    normal_since = normal_since or time.monotonic()
                    if time.monotonic() - normal_since > 1.5:
                        cv2.imwrite(str(a.output / 'wallet.png'), screenshot)
                        print('Startup artwork transitioned to the visible wallet window.', flush=True)
                        return
                else:
                    normal_since = None
            time.sleep(.05)
        cv2.imwrite(str(a.output / 'last-frame.png'), screenshot)
        raise RuntimeError(f'No verified splash-to-wallet transition; best similarity {best:.3f}')
    except Exception:
        # Only selected diagnostic lines (no state/config/wallet dumps) go to CI.
        if stderr_path.exists():
            for line in stderr_path.read_text(errors='replace').splitlines()[-100:]:
                if any(word in line.lower() for word in ('panic at', 'eframe failed', 'error', 'failed', 'glx', 'xkb')):
                    print(line[:1000], flush=True)
        try:
            cv2.imwrite(str(a.output / 'failure-frame.png'), frame())
        except Exception as capture_error:
            print(f'Failure frame unavailable: {capture_error}', flush=True)
        raise
    finally:
        try:
            os.killpg(proc.pid, signal.SIGTERM)
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.wait()
        except ProcessLookupError:
            pass


if __name__ == '__main__':
    main()
