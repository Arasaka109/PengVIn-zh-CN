"""Run one assigned lap without overwriting earlier evidence or retrying it."""
from pathlib import Path
from datetime import datetime, timezone
import json
import subprocess
import sys
import time

root = Path(__file__).parent
binary = Path('/home/dot/.cache/pengvin-s27-title-target/profiling/pengvin')
label = sys.argv[1]
settings = {'warmup': (False, False), 'on1': (True, True), 'off': (False, True), 'on2': (True, True)}
enabled, recorded = settings[label]
manifest = root / f'{label}-launch.json'
if manifest.exists():
    raise SystemExit(f'Refusing to overwrite or repeat {label}; inspect its existing result first.')
command = [
    '/usr/bin/gamescope', '--backend', 'headless', '--expose-wayland',
    '-W', '2560', '-H', '1440', '-w', '2560', '-h', '1440', '-r', '240', '--',
    str(binary), 'run', '--config', str(root / 'config.toml'), '--bench', 'downtown',
    '--set', f'display.fast_shaders={str(enabled).lower()}', '--json',
]
if recorded:
    command.append('--profiling')
data = {'label': label, 'recorded': recorded, 'command': command,
        'started': datetime.now(timezone.utc).isoformat(), 'status': 'running'}
with manifest.open('x') as out:
    json.dump(data, out, indent=2)
    out.write('\n')
started = time.monotonic()
with (root / f'{label}-stdout.log').open('x') as stdout, (root / f'{label}-stderr.log').open('x') as stderr:
    process = subprocess.run(command, stdout=stdout, stderr=stderr)
data.update(status='finished', exit_code=process.returncode,
            finished=datetime.now(timezone.utc).isoformat(), elapsed_seconds=time.monotonic()-started)
manifest.write_text(json.dumps(data, indent=2)+'\n')
print(json.dumps(data), flush=True)
raise SystemExit(process.returncode)
