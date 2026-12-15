"""Export the three completed recordings without launching another lap."""
from pathlib import Path
import copy
import hashlib
import json
import re
import subprocess

root = Path(__file__).parent
binary = Path('/home/dot/.cache/pengvin-s27-title-target/profiling/pengvin')
campaign = json.loads((root / 'campaign.json').read_text())
assert hashlib.file_digest(binary.open('rb'), 'sha256').hexdigest() == campaign['binary_sha256']
baseline = None
records = []
for label in ('on1', 'off', 'on2'):
    launch = json.loads((root / f'{label}-launch.json').read_text())
    assert launch['status'] == 'finished' and launch['exit_code'] == 0, label
    events = [json.loads(line) for line in (root / f'{label}-stdout.log').read_text().splitlines() if line.startswith('{')]
    assert any(event.get('event') == 'bench' and event.get('result') == 'done' for event in events), label
    ended = next(event for event in events if event.get('event') == 'ended')
    record = json.loads(Path(ended['record']).read_text())
    assert campaign['commit'].startswith(record['commit']), (label, record['commit'])
    assert record['settings']['display']['fast_shaders'] == (label != 'off')
    settings = copy.deepcopy(record['settings'])
    del settings['display']['fast_shaders']
    if baseline is None:
        baseline = settings
    assert settings == baseline, f'{label}: settings differ beyond fast_shaders'
    lines = Path(record['log']).read_text().splitlines()
    starts = [line for line in lines if 'bench route: downtown: start' in line]
    ends = [line for line in lines if 'bench route: downtown: lap done' in line]
    assert len(starts) == len(ends) == 1, label
    start = int(re.search(r'presents=(\d+)', starts[0])[1])
    end = int(re.search(r'presents=(\d+)', ends[0])[1])
    assert end > start
    recording = Path(record['profiling'])
    assert recording.is_file() and recording.stat().st_size > 0
    records.append({'label': label, 'recording': str(recording), 'start_present': start,
                    'end_present': end, 'first_frame': start + 1, 'last_frame': end,
                    'start_log': starts[0], 'end_log': ends[0]})
(root / 'route-bounds.json').write_text(json.dumps(records, indent=2) + '\n')
for record in records:
    label = record['label']
    bounds = f"{record['first_frame']}..{record['last_frame']}"
    commands = {
        'gpu': ['gpu', '--by', 'shader', '--frames', bounds, '-n', '10000'],
        'show': ['show', '--frames', bounds],
        'tables': ['tables'],
    }
    for name, args in commands.items():
        output = root / f'{label}-{name}.{"txt" if name == "tables" else "json"}'
        if output.exists():
            if name != 'tables':
                json.loads(output.read_text())
            print(f'{label}: retained existing {name} export', flush=True)
            continue
        with output.open('x') as out, (root / f'{label}-{name}.stderr').open('x') as err:
            subprocess.run([str(binary), 'profiling', '--run', record['recording'], '--json', *args], stdout=out, stderr=err, check=True)
        if name != 'tables':
            json.loads(output.read_text())
        print(f'{label}: {name} exported', flush=True)
for record in records:
    label = record["label"]
    output = root / f"{label}-s27.json"
    with output.open("x") as out:
        subprocess.run(["/home/dot/.cache/pengvin-fast-ab-gfx11-target/profiling/examples/s27_saved_laps", record["recording"], str(record["first_frame"]), str(record["last_frame"])], stdout=out, check=True)
    result = json.loads(output.read_text())
    assert result["route_frames"] == record["last_frame"] - record["first_frame"] + 1
    for row in result["rows"]:
        if row["id"] in ("dfd3007e", "60c14790"):
            assert row["calls_per_frame_histogram"] == {"1": result["route_frames"]}, row
            assert row["reversed"] == 0, row
    print(label, "S27 and consumer extracted", flush=True)
