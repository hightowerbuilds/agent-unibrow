"""Replay counter-only benchmark samples. Failing a target leaves the stage open."""
import argparse
import gzip
import json
import math
import statistics
from pathlib import Path


def percentile(values):
    return sorted(values)[math.ceil(.95 * len(values)) - 1]


def summarize(rows):
    first, last = rows[0], rows[-1]
    native = 'meters' in first
    scale = first['viewport'][2]
    timings = []
    sizes = set()
    for n, row in enumerate(rows):
        expected_size = [552, 626] if (n - 4) % 60 < 30 else [632, 706]
        if row['viewport'] != [*expected_size, scale]:
            raise ValueError(f'Unexpected pane dimensions at {n}')
        sizes.add(tuple(expected_size))
        if not n:
            continue
        old = rows[n - 1]
        pane = (n - 1) % 2
        if row['counts'] != [(n + 1)//2, n//2]:
            raise ValueError(f'Incorrect text at {n}')
        if row['seconds'] <= old['seconds'] or row['chart_frames'] <= old['chart_frames']:
            raise ValueError(f'Clock or chart stopped at {n}')
        if not 0 <= row['dropped'] - old['dropped'] < row['total'] - old['total']:
            raise ValueError(f'Playback stalled at {n}')
        if native:
            if row['tabs'] != first['tabs'] or row['active'] != row['tabs'][pane]:
                raise ValueError(f'Unexpected tab at {n}')
            for before, after in zip(old['meters'], row['meters'], strict=True):
                if after['drawn'] <= before['drawn'] or after['missed'] < before['missed']:
                    raise ValueError(f'Paint stalled or reset at {n}')
            timings.append(row['meters'][pane]['latency_us'])
        else:
            if row['active'] != pane:
                raise ValueError(f'Unexpected frame at {n}')
            timings.append(row['double_raf_us'])
        if not isinstance(timings[-1], int) or timings[-1] <= 0:
            raise ValueError(f'Invalid timing at {n}')

    if not timings:
        raise ValueError('No inputs')
    gpu = [s['gpu0_pct'] for s in rows if s.get('gpu0_pct') is not None]
    report = dict(scale=scale / 100, seconds=last['seconds'], verified_inputs=len(timings),
                  video_frames=last['total'] - first['total'],
                  dropped_video_frames=last['dropped'] - first['dropped'],
                  chart_draws=last['chart_frames'] - first['chart_frames'],
                  cpu_pct=round(100 * (last['cpu_s'] - first['cpu_s']) / last['seconds'], 2),
                  peak_rss_mib=max(s['rss_mib'] for s in rows),
                  gpu0_pct=round(statistics.mean(gpu), 2) if gpu else None)
    if not native:
        report['double_raf_p95_ms'] = percentile(timings) / 1000
        return report

    report['input_to_paint_p95_ms'] = percentile(timings) / 1000
    report['panes'] = {}
    failures = []
    if last['seconds'] < 600 or len(timings) < 600 or len(sizes) < 2:
        failures.append('duration or resize')
    if report['input_to_paint_p95_ms'] >= 50:
        failures.append('latency')
    if 100 * report['dropped_video_frames'] >= report['video_frames']:
        failures.append('video playback')
    for i, name in enumerate(['video', 'chart']):
        a, b = first['meters'][i], last['meters'][i]
        drawn = b['drawn'] - a['drawn']
        skipped = b['missed'] - a['missed']
        if 100 * skipped >= drawn + skipped:
            failures.append(name + ' paint loss')
        report['panes'][name] = dict(drawn=drawn, skipped=skipped,
                                     skipped_pct=round(100 * skipped / (drawn + skipped), 3))
    report['missed_targets'] = failures
    return report


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('samples', nargs='+', type=Path)
    args = parser.parse_args()
    for path in args.samples:
        with (gzip.open if path.suffix == '.gz' else open)(path, 'rt') as stream:
            print(path.name, json.dumps(summarize([json.loads(line) for line in stream])))
