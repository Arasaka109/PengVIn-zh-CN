import argparse, gzip, hashlib, json, re
from collections import defaultdict
from fractions import Fraction
from pathlib import Path
from statistics import median

p = argparse.ArgumentParser()
p.add_argument('logs', nargs='+', type=Path)
p.add_argument('--out', required=True, type=Path)
p.add_argument('--coverage', required=True, choices=['high','mixed','small'])
p.add_argument('--absolute', action='store_true', help='Include batch size, PS invocations and paired GPU time saved per draw; timestamps also include rendering setup')
a = p.parse_args()
pattern = re.compile(r'^TICKS (\S+) (\d+) (\d+) (\S+) (\S+) (ABBA|BAAB) ([\d.]+) (\d+) (\d+) (\d+) (\d+)$')
pairs = {('stock0','stock0'), ('stock0','candidate0'), ('stock0','stock1'), ('stock0','candidate1'), ('candidate1','candidate1'), ('candidate0','candidate1'), ('stock1','candidate1'), ('candidate0','candidate0'), ('stock1','stock1')}
scenes = {'high': {'large','large_all'}, 'mixed': {'medium','half'}, 'small': {'small'}}[a.coverage]
controls = {'stock0': [('stock0','stock0'),('stock0','stock1')], 'stock1': [('stock1','stock1'),('stock0','stock1')], 'candidate0': [('candidate0','candidate0'),('candidate0','candidate1')], 'candidate1': [('candidate1','candidate1'),('candidate0','candidate1')]}
comparisons = [('stock0','candidate0'),('stock0','candidate1'),('stock1','candidate1')]
reports = []
log_info = []
for path in a.logs:
    stored = path.read_bytes()
    original = gzip.decompress(stored) if path.suffix == ".gz" else stored
    content = original.decode()
    data = defaultdict(lambda: defaultdict(list))
    absolute = defaultdict(lambda: defaultdict(list))
    batches = defaultdict(set)
    count = 0
    for line in content.splitlines():
        match = pattern.fullmatch(line)
        if not match:
            continue
        name, draws, block, first, second, order, period, *ticks = match.groups()
        assert name in scenes and (first,second) in pairs
        assert int(draws)>0 and Fraction(period)>0
        ticks = list(map(int,ticks))
        assert all(t>0 for t in ticks)
        at = ticks[0]+ticks[3] if order=='ABBA' else ticks[1]+ticks[2]
        bt = sum(ticks)-at
        data[(name,first,second,order)][int(block)].append(Fraction(100*(at-bt),at))
        if a.absolute:
            absolute[(name,first,second,order)][int(block)].append(Fraction((at-bt), 2*int(draws)*1000)*Fraction(period))
            batches[name].add(int(draws))
        count += 1
    assert set(k[0] for k in data)==scenes
    assert len(data)==len(scenes)*len(pairs)*2
    for key, blocks in data.items():
        assert set(blocks)==set(range(1,17)), (path,key)
        assert all(len(v)==8 for v in blocks.values()), (path,key)
    markers = re.findall(r'^TIMING_PARITY (\S+) exact=true input_unchanged=true$', content, re.M)
    assert len(markers)==len(scenes) and set(markers)==scenes
    assert 'CREATION reverse=' in content
    invocations = {}
    if a.absolute:
        for name in scenes:
            assert len(batches[name]) == 1
            counters = re.findall(r'^COUNTERS '+re.escape(name)+r' (\S+) tri=\d+ clipped=\d+ ps=(\d+) ms=\d+$', content, re.M)
            assert len(counters) == 4 and {arm for arm,_ in counters} == set(controls)
            counts = {int(count) for _,count in counters}
            assert len(counts) == 1
            invocations[name] = counts.pop()
    def stats(name,pair,order,aggregate):
        blocks = data[(name,*pair,order)]
        values = [median(v) for v in blocks.values()] if aggregate=='block' else [x for v in blocks.values() for x in v]
        center=median(values)
        mad=median(abs(x-center) for x in values)
        return center,mad
    for name in sorted(scenes):
        for order in ['ABBA','BAAB']:
            for pair in comparisons:
                for aggregate in ['raw','block']:
                    center,mad=stats(name,pair,order,aggregate)
                    bounds=[]
                    for arm in pair:
                        for control in controls[arm]:
                            cm,cd=stats(name,control,order,aggregate)
                            bounds.append(abs(cm)+3*cd)
                    floor=max(bounds)
                    lower=center-3*mad
                    reports.append({'log':path.name,'scene':name,'order':order,'pair':list(pair),'aggregate':aggregate,'reduction_percent':float(center),'mad_percent':float(mad),'lower_bound_percent':float(lower),'aa_bound_percent':float(floor),'clears_noise':lower>floor})
                    if a.absolute:
                        blocks = absolute[(name,*pair,order)]
                        values = [median(v) for v in blocks.values()] if aggregate=='block' else [x for v in blocks.values() for x in v]
                        batch = next(iter(batches[name]))
                        saved = median(values)
                        reports[-1].update(batch_size=batch, ps_invocations_per_draw=invocations[name], median_saved_us_per_draw=float(saved), median_saved_us_per_batch=float(saved*batch))
    log_info.append({'name':path.name,'sha256':hashlib.sha256(original).hexdigest(),'quartets':count,'duration_samples':4*count,'pre_post_and_frozen':len(markers),'reverse_creation':'CREATION reverse=true' in content})
summary={}
for name in sorted(scenes):
    rows=[r for r in reports if r['scene']==name]
    summary[name]={'clears':sum(r['clears_noise'] for r in rows),'comparisons':len(rows),'median_reduction_range_percent':[min(r['reduction_percent'] for r in rows),max(r['reduction_percent'] for r in rows)]}
    if a.absolute:
        assert len({r['batch_size'] for r in rows}) == 1
        assert len({r['ps_invocations_per_draw'] for r in rows}) == 1
        summary[name].update(batch_size=rows[0]['batch_size'], ps_invocations_per_draw=rows[0]['ps_invocations_per_draw'], median_saved_us_per_draw_range=[min(r['median_saved_us_per_draw'] for r in rows),max(r['median_saved_us_per_draw'] for r in rows)])
result={'logs':log_info,'rule':'Paired median minus 3 MAD must exceed the maximum matching same-arm absolute median plus 3 MAD, on raw and block medians, each order and process; exact rational tick ratios. Includes independent identical-pipeline controls.','scenes':summary,'reports':reports,'limitation':'Synthetic linked replay only; no title route or frame-time claim.'}
a.out.write_text(json.dumps(result,indent=2)+'\n')
print(json.dumps({'logs':log_info,'scenes':summary},indent=2))
