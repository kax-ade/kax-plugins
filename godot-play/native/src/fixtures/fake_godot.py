#!/usr/bin/env python3
import json, os, pathlib, socket, subprocess, sys, time
if "--fixture-warmup" in sys.argv:
    sys.exit(0)
base = pathlib.Path(__file__).parent
if '--help' in sys.argv:
    build = 'debug export template' if (base / 'template-help').exists() else 'editor'
    print(f'Godot Engine command line interface (this build = {build})')
    print('  --editor  Start the editor')
    sys.exit(0)
if '--version' in sys.argv:
    (base / 'probed').write_text('yes')
    while (base / 'slow-probe').exists() and not (base / 'release-probe').exists():
        time.sleep(0.01)
    print('4.7.stable.official.fixture')
    sys.exit(0)
if '--import' in sys.argv:
    (base / 'import.pid').write_text(str(os.getpid()))
    if (base / 'hang-import').exists():
        time.sleep(300)
    print('Imported fake project', flush=True)
    sys.exit(0)
(base / 'game.pid').write_text(str(os.getpid()))
child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(300)', str(base)])
(base / 'descendant.pid').write_text(str(child.pid))
if (base / 'exit-before-connect').exists():
    os._exit(int((base / 'exit-before-connect').read_text()))
address = sys.argv[sys.argv.index('--remote-debug') + 1].removeprefix('tcp://')
host, port = address.rsplit(':', 1)
connection = socket.create_connection((host, int(port)))
connection.sendall((base / 'context.bin').read_bytes())
if (base / 'surface-flood.bin').exists():
    connection.sendall((base / 'surface-flood.bin').read_bytes())
print('Fake game connected', flush=True)
connection.settimeout(0.02)
while True:
    if (base / 'exit-connected').exists():
        os._exit(int((base / 'exit-connected').read_text()))
    try:
        if not connection.recv(65536):
            break
    except socket.timeout:
        pass
