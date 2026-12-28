"""Offline documentation QA only. No worker, credentials, application imports or model calls."""
import csv
import hashlib
import itertools
import json
import re
from collections import Counter
from copy import deepcopy
from fractions import Fraction as Q
from pathlib import Path

import yaml
from jsonschema import Draft202012Validator as Validator

if not __debug__:
    raise SystemExit("Run without -O so assertions are checked.")
ROOT = Path(__file__).resolve().parent


def unique(items):
    assert len(dict(items)) == len(items), "duplicate key"
    return dict(items)


def load(path):
    return json.loads((ROOT / path).read_text(), object_pairs_hook=unique)


def digest(value):
    encoded = json.dumps(value, sort_keys=True, separators=(',', ':'), ensure_ascii=False)
    return hashlib.sha256(encoded.encode()).hexdigest()


def key(row):
    return tuple(row[k] for k in ("task_id", "arm_id", "repetition"))


schema = {}
for path in sorted([*(ROOT / "schemas").glob("*.schema.json"),
                    ROOT / "fixtures/inventory-v1/fixture.schema.json"]):
    spec = load(path)
    Validator.check_schema(spec)
    schema[path.name.split('.')[0]] = Validator(spec)
records = [json.loads(line, object_pairs_hook=unique)
           for line in (ROOT / "examples/local.jsonl").read_text().splitlines()]
fixture = load("fixtures/inventory-v1/fixture.json")
vectors = load("fixtures/scoring.json")
config = yaml.safe_load((ROOT / "examples/config.yaml").read_text())
cli = load("examples/cli-result.json")
report = load("examples/report.json")
submission = load("examples/submission.json")
registration = load("examples/registration.json")
receipt = load("examples/receipt.json")
groups = dict(local=records + [report], public=[registration, submission, receipt,
              load("examples/aggregate.json")], fixture=[fixture], scoring=[vectors],
              config=[config], **{"cli-result": [cli]})
assert groups.keys() == schema.keys()
for group, items in groups.items():
    for item in items:
        schema[group].validate(item)
        assert not schema[group].is_valid({**item, "unexpected": "reject"})
assert not schema['config'].is_valid({**config, "profiles": ["ordinary"] * 2})
assert not schema['cli-result'].is_valid({**cli, "exit_code": 4})
for field, value in [('strict_pass', False), ('cost_usd_micros', {'value': 0, 'reason': 'missing'}),
                     ('prompt', 'private'), ('duration_ms', {'value': -1, 'reason': None})]:
    bad = deepcopy(submission)
    bad['cells'][0][field] = value
    assert not schema['public'].is_valid(bad)
print("Schema checks passed:", {name: len(xs) for name, xs in groups.items()})

# Cross-check the synthetic truth table from raw items independently of the answers.
items = fixture['source']['items.json']
checks = fixture['oracle']['checks']
for case, desc in fixture['cases'].items():
    candidate = (fixture['policies'][desc['replacement']] if desc['replacement']
                 else fixture['source']['policy.json'])
    event = desc['event']
    failed = None
    if event in ('live_child', 'driver_lost'):
        status = 'invalid'
    elif event == 'deadline' or not isinstance(candidate, dict):
        status = 'fail'
    else:
        failed = []
        for name, check in checks.items():
            query = check['query']
            selected = [item['id'] for item in items if query is None or
                        candidate['filter'] == 'off' or item['rarity'] == query]
            if query is None and candidate['default_order'] == 'id':
                selected.sort()
            if not selected and candidate['miss'] == 'all':
                selected = [item['id'] for item in items]
            if selected != check['ids']:
                failed.append(name)
        status = 'fail' if failed else 'pass'
    expected = fixture['expected'][case]
    assert expected['status'] == status and expected['failed_checks'] == failed
    assert expected['strict_pass'] is {'pass':True,'fail':False,'invalid':None}[status]
    assert expected['regression'] is (None if failed is None else 'default' in failed)
    assert expected['completion'] == (None if failed is None else int(not set(failed)-{'default'}))
print("Independent inventory controls passed:", len(fixture['cases']))

by = lambda kind: [row for row in records if row['kind'] == kind]
one = lambda kind: next(iter(by(kind)))
p = one("plan")
assert len(by("plan")) == 1 and by('report') == [report]
assert cli["refs"] == dict(run_id=report["run_id"], report_id=report["report_id"])
assert one("inventory")["snapshot_digest"] == digest(fixture["source"])
for what in ["prompt","oracle"]:
    assert one("candidate")[what + "_digest"] == digest(fixture[what])
assert one("candidate")["reference_digest"] == digest(fixture["policies"]["reference"])
assert all(r['plan_digest'] == digest(p) for r in records if 'plan_digest' in r)
assert report['cell_set_digest'] == digest(sorted(by('cell'), key=lambda x: key(x['cell'])))
assert one("manifest")["artifact_digest"] == digest(report)
assert one('manifest')['inputs'] == [digest(p)] + [digest(c) for c in by('cell')]
schedule = Counter(map(key,p['schedule']))
assert schedule == Counter(itertools.product([fixture["task_id"]],['baseline','current'],[1,2]))
assert schedule == Counter(key(c['cell']) for c in by("cell"))
assert Counter([r["attempt_id"] for r in by("attempt")]) == Counter([r["attempt_id"] for r in by("capture")])
for c in by("cell"):
    _, a, i = key(c["cell"])
    attempt, = [r for r in by("attempt") if r['cell']==c['cell']]
    capture, = [r for r in by("capture") if r['attempt_id']==attempt['attempt_id']]
    grade, = [r for r in by('grade') if r['grade_id']==c['grade_id']]
    assert c['attempt_ids'] == [grade['attempt_id']] == [capture['attempt_id']]
    assert capture['lease_id']==attempt['lease_id'] and capture['suite_digest']==digest(one('suite'))
    assert capture['profile_digest']==digest(fixture['demo'][a]) and grade['capture_digest']==digest(capture)
    case=fixture['demo'][a][i-1]
    assert c['usage']==attempt['usage'] and c['usage']['duration_ms']['value']==fixture['demo']['duration_ms'][a][i-1]
    assert c['outcome']==grade['outcome'] and c['outcome']['status']==fixture['expected'][case]['status']
    assert Counter(ch['check_id'] for ch in grade['checks'])==Counter(fixture['oracle']['checks'].keys())
    assert sorted(ch['check_id'] for ch in grade['checks'] if ch['result']=='fail') == sorted(fixture['expected'][case]['failed_checks'])
assert report['delta_ppm'] == fixture['demo']['expected']['delta_pp'] * 10000 == 500000
assert receipt['submission_id']==submission['submission_id']
assert all(submission[k]==registration[k] for k in ('project_id','registration_id','consent_version','design'))
design = registration['design']
assert Counter(map(key,submission['cells'])) == Counter(itertools.product(
    [r['task_id'] for r in design['tasks']], [r['arm_id'] for r in design['arms']],range(1,design['repetitions']+1)))
assert [t['step_index'] for t in design['tasks']]==[1,2]
for arm in (1,2):
    cells=[c for c in submission['cells'] if c['arm_id']==arm]
    assert sum(c['cost_usd_micros']['value'] for c in cells)==10
    assert sum(c['strict_pass'] is True for c in cells)==1
assert sum(c['retry_count'] for c in submission['cells'])==1
print("Fixture, local chain, public plan and cell linkage passed")

for case in vectors['vectors']:
    rows=case['rows']
    expected=case['expected']
    weights=[copies*w for copies,w,_,_ in rows]
    assert sum(n*len(b)*2 for n,w,b,t in rows)<=50000
    assert len({len(s) for row in rows for s in row[2:]})==1
    def mean(xs):
        return sum(w*x for w,x in zip(weights,xs,strict=True))/sum(weights)
    bounds=[]
    for j in (0,1):
        strings=[r[j+2] for r in rows]
        assert sum(n*len(s) for (n,*_),s in zip(rows,strings))==expected['scheduled'][j]
        assert sum(n*(s.count('P')+s.count('D')) for (n,*_),s in zip(rows,strings))==expected['successes'][j]
        bounds.append([mean([Q(s.count('P'),len(s)) for s in strings]),
                       1-mean([Q(s.count('F'),len(s)) for s in strings])])
    (lo,hi),(a,b)=bounds
    lower,upper=(a-hi)*1000000,(b-lo)*1000000
    assert [lower,upper,lower if lower==upper else None]==[expected[x] for x in ('lower_ppm','upper_ppm','delta_ppm')]
    if 'costs' in case:
        vals=case['costs']
        actual=work=None
        if None not in vals and lo==hi and lo>0:
            actual=Q(sum(n*len(s)*v for (n,w,s,t),v in zip(rows,vals,strict=True)),expected['successes'][0])
            work=mean(vals)/lo
        assert [actual,work]==[expected['observed_cost'],expected['weighted_cost']]
    if case['id']=='episode':
        for t,(_,w,x,y) in zip(design['tasks'],rows,strict=True):
            assert t['weight']==w
            assert ''.join({'pass':'P','fail':'F','unrun':'-'}[c['status']] for c in submission['cells']
                           if c['task_id']==t['task_id'])==x+y
child,retry=vectors['accounting']
assert child['exclusive']+child['child_inclusive']==child['expected_total']==18
assert sum(retry['charges'])==retry['expected_total']==10 and retry['expected_cells']==1
print("Exact arithmetic passed:",len(vectors['vectors']),"vectors and 2 accounting controls")
laws=(ROOT/'02-laws.md').read_text()
for prefix,n in [('C',12),('L',12),('G',9)]:
    assert re.findall(r'^\| ('+prefix+r'\d\d)\b',laws,re.M)==[f'{prefix}{i:02}' for i in range(1,n+1)]
with (ROOT/'field-dictionary.csv').open() as stream:
    fields=list(csv.DictReader(stream))
    assert all(all(r.values()) for r in fields)
for doc in ROOT.parent.rglob('*.md'):
    for url in re.findall(r'\]\(([^)]+)\)',doc.read_text()):
        if not url.startswith('https://'):
            assert (doc.parent/url.split('#')[0]).is_file(),(doc,url)
print("Registry IDs, local links and populated dictionary rows passed:",len(fields))
