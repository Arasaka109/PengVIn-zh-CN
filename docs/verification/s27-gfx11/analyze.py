from pathlib import Path
from collections import defaultdict
from statistics import median
import json, gzip
root=Path(__file__).parent
rows=[]
paths = sorted(root.glob("timing-*.log")) or sorted(root.glob("timing-*.log.gz"))
for path in paths:
    groups=defaultdict(list)
    text=gzip.decompress(path.read_bytes()).decode() if path.suffix==".gz" else path.read_text()
    assert "SUMMARY:" in text and "312/312 passed" in text and "43/43 exact" in text, path
    for line in text.splitlines():
        if not line.startswith("sample,"): continue
        _,shape,start,order,block,*values=line.split(",")
        ts=list(map(float,values))
        assert len(ts)==4 and all(t>0 for t in ts)
        outer=(ts[0]+ts[3])/2; inner=(ts[1]+ts[2])/2
        a,b=(inner,outer) if order=="BAAB" else (outer,inner)
        groups[(shape,int(start),order)].append((int(block),a,b,ts))
    assert len(groups)==30,path
    for (shape,start,order),samples in groups.items():
        assert sorted(s[0] for s in samples)==list(range(32))
        a=median(s[1] for s in samples);b=median(s[2] for s in samples)
        rows.append(dict(process=path.name.removesuffix(".gz"),shape=shape,start=start,order=order,control_us=a,candidate_us=b,reduction_percent=100*(1-b/a),wins=sum(s[2]<s[1] for s in samples),blocks=len(samples),samples=samples))
assert len(rows)==120
summary=[]
for shape in sorted({r["shape"] for r in rows}):
    selected=[r for r in rows if r["shape"]==shape]
    aa=max(abs(r["reduction_percent"]) for r in selected if r["order"]=="AAAA")
    ab=[r for r in selected if r["order"]!="AAAA"]
    summary.append(dict(shape=shape,control_us=[min(r["control_us"] for r in ab),max(r["control_us"] for r in ab)],candidate_us=[min(r["candidate_us"] for r in ab),max(r["candidate_us"] for r in ab)],reduction_percent=[min(r["reduction_percent"] for r in ab),max(r["reduction_percent"] for r in ab)],aa_max_abs_percent=aa,above_noise=sum(r["reduction_percent"]>aa for r in ab),comparisons=len(ab),wins=sum(r["wins"] for r in ab),blocks=sum(r["blocks"] for r in ab)))
result=dict(processes=4,raw_intervals=sum(len(r["samples"])*4 for r in rows),scope="isolated synthetic replay; no title/frame-time attribution",summary=summary,rows=rows)
(root/"timing-results.json").write_text(json.dumps(result,indent=2)+"\n")
print(json.dumps({k:v for k,v in result.items() if k!="rows"},indent=2))
