import { expect, test } from "bun:test"
import path from "node:path"

function python(body: string) {
  const result = Bun.spawnSync(["python3", "-c", `
import runpy, sys
module = runpy.run_path(sys.argv[1])
${body}
`, path.join(import.meta.dir, "runtime-lifecycle-test.py")], { timeout: 10_000 })
  expect(result.exitCode, result.stderr.toString()).toBe(0)
}

test("service and pressure retirement enforce each growth limit independently", () => {
  python(`
check = module.get("check_retirement")
assert check is not None, "service retirement has no resource gate"
limits = dict(descriptors=8, sockets=0, threads=4, children=0, rss=128*1024*1024)
warm = dict(descriptors=43, sockets=2, threads=32, children=0, rss=90000000)
boundary = {key: warm[key] + limit for key, limit in limits.items()}
check(warm, boundary)
for key in limits:
    try:
        check(warm, {**boundary, key: boundary[key] + 1})
    except AssertionError as error:
        assert key in str(error), error
    else:
        raise AssertionError(f"accepted excess {key}")
`)
})

test("settled windows reject sustained RSS, heap and allocation growth, not regression to baseline", () => {
  python(`
check = module.get('check_windows')
assert check, 'a single end point cannot detect sustained growth'
base = dict(rss=1000,live_bytes=800,live_allocations=200,idle_cpu_percent=0.999)
noise = dict(rss=10,live_bytes=8,live_allocations=2)
check([base] * 4, noise)
for metric, band in noise.items():
    def run(offsets):
        check([{**base, metric: base[metric] + v} for v in offsets], noise)
    run([0, 1, 2, band])
    run([0, band * 3, band * 4, 1])
    for offsets in ([0, band, band+1, 2*band], [0, 2*band, 2*band-1, 4*band]):
        try: run(offsets)
        except AssertionError as error: assert metric in str(error), error
        else: raise AssertionError('accepted growth in '+metric)
`)
})

test("idle load at one core percent fails, and missing or non-finite evidence stays unverified", () => {
  python(`
check = module.get('check_windows')
assert check, 'idle CPU is reported but not gated'
noise = dict(rss=10,live_bytes=8,live_allocations=2)
base = dict(rss=1000,live_bytes=800,live_allocations=200,idle_cpu_percent=0.1)
for cpu in (1, 4.6):
    try: check([base, {**base,'idle_cpu_percent':cpu}, base, base], noise)
    except AssertionError as error: assert 'idle_cpu_percent' in str(error)
    else: raise AssertionError('accepted excess CPU')
for metric in base:
    for invalid in (None, float('nan'), float('inf'), -1):
        damaged = {**base, metric:invalid}
        if invalid is None: del damaged[metric]
        try: check([base, damaged, base, base], noise)
        except ValueError as error: assert 'UNVERIFIED' in str(error) and metric in str(error)
        else: raise AssertionError('missing '+metric+' counted as a pass')
for samples, limits in (([base]*3,noise),([base]*4,{})):
    try: check(samples, limits)
    except ValueError as error: assert 'UNVERIFIED' in str(error)
    else: raise AssertionError('incomplete trend was accepted')
`)
})

test("noise uses repeated idle controls, not the increase across churn windows", () => {
  python(`
calibrate = module.get('noise_bounds')
assert calibrate, 'no independent noise calibration'
def trial(offset):
    return [dict(rss=offset+x,live_bytes=offset+2*x,live_allocations=offset+3*x) for x in (0,2,1,3)]
assert calibrate([trial(0), trial(100)]) == dict(rss=3, live_bytes=6, live_allocations=9)
for runs in ([], [trial(0)], [trial(0),trial(1)[:-1]]):
    try: calibrate(runs)
    except ValueError as error: assert 'UNVERIFIED' in str(error)
    else: raise AssertionError('incomplete baseline')
`)
})

test("a silent fixture is reaped at its deadline without losing partial results", () => {
  python(`
import subprocess, os, tempfile, time
run = module.get('run_fixture')
assert run, 'streaming fixture has no watchdog'
with tempfile.TemporaryFile(mode='w+') as log:
    start = time.monotonic()
    try: run([sys.executable, '-c', 'import os,signal;print(os.getpid(),flush=True);signal.pause()'], log, 0.5)
    except subprocess.TimeoutExpired: pass
    else: raise AssertionError('fixture did not time out')
    assert time.monotonic()-start < 5
    log.seek(0)
    pid = int(log.readline())
    try: os.kill(pid,0)
    except ProcessLookupError: pass
    else: raise AssertionError('orphaned fixture')
`)
})

test("mixed soak requires every load on one PID throughout the measured interval", () => {
  python(`
check = module.get('check_mixed')
assert check, 'independent pressure and relay fixtures cannot prove a managed soak'
def row(i):
    return dict(pid=42, epoch='abc', round=i, start=i*5, end=(i+1)*5, streams=1, tools=1, compactions=1,
                commands=1, analytics=1, reads=1, remote=1, slow=1, reconnects=1)
rows = list(map(row,range(720)))
check(rows,42,3600,'abc')
for invalid in (rows[:-1], rows[:300]+rows[302:], [{**rows[0],'pid':43}]+rows[1:],
                [rows[0],{**rows[1],'remote':0}]+rows[2:]):
    try: check(invalid,42,3600,'abc')
    except (AssertionError,ValueError): pass
    else: raise AssertionError('accepted incomplete or cross-process soak')
`)
})

test("monitoring rejects a frozen gauge despite advancing publications and other fresh metrics", () => {
  python(`
check = module['monitoring_coverage']
rows = []
for at in range(0, 181, 30):
    now = 1_000_000 + at * 1000
    metrics = dict.fromkeys(module['MONITOR'], now - at % 60 * 1000)
    rows.append(dict(at=at, generated=now, observed=now, generation=9, dropped=at, metrics=metrics))
check(rows, 0, 181)
for name in ('event_subscribers', 'core_active_tasks', 'core_queued_jobs', 'read_active_tasks',
             'read_queued_jobs', 'blocking_queued_jobs', 'store_active_snapshots'):
    frozen = [dict(row, metrics=row['metrics'] | {name: 1_000_000}) for row in rows]
    try: check(frozen, 0, 181)
    except ValueError as error: assert 'UNVERIFIED' in str(error) and name in str(error)
    else: raise AssertionError('fresh report masked stale ' + name)
`)
})

test("monitoring evidence needs fresh, complete sampling and cannot cross service generations", () => {
  python(`
check = module.get('monitoring_coverage')
assert check, 'missing monitoring evidence can pass'
def row(at):
    return dict(at=at, generated=at * 1000, observed=at * 1000, generation=9,
                metrics=dict.fromkeys(module['MONITOR'], at * 1000))
rows = [row(i) for i in (0,30,60,90)]
check(rows,0,91)
for invalid in ([], rows[2:], rows[:-2], rows[:1]+rows[3:],
                [dict(r, metrics={k:v for k,v in r['metrics'].items() if k != 'event_subscribers'}) for r in rows],
                [*rows[:-1],dict(rows[-1],generation=10)],
                [dict(r,generated=0) for r in rows]):
    try: check(invalid,0,91)
    except ValueError as e: assert 'UNVERIFIED' in str(e)
    else: raise AssertionError('accepted missing or stale monitoring')
`)
})

test("monitoring allows repeated minute gauges and sparse observations but not gaps or pre-warm evidence", () => {
  python(`
check = module['monitoring_coverage']
gauges = module['GAUGES']
sparse = {'session_view_cached_bytes','transcript_resident_bytes','projection_lag',
          'event_subscriber_depth','event_subscriber_lag_micros','store_observer_lag_micros'}
assert module['MONITOR'] - gauges == sparse
def row(at, gauge):
    metrics = dict.fromkeys(gauges, 1_000_000 + gauge * 1000)
    if at == 60: metrics.update(dict.fromkeys(sparse, 1_015_000))
    return dict(at=at, generated=995_000 + at * 1000, observed=1_000_000 + at * 1000,
                generation=9, metrics=metrics)
rows = [row(30,0),row(60,0),row(90,60),row(120,60),row(150,120),row(180,120)]
check(rows,0,181)
def reject(bad, name):
    try: check(bad,0,181)
    except ValueError as error: assert 'UNVERIFIED' in str(error) and name in str(error), error
    else: raise AssertionError('accepted missing monitoring evidence: '+name)
for name in sparse:
    stale = dict(rows[1], metrics=rows[1]['metrics'] | {name: 999_999})
    reject([rows[0],stale,*rows[2:]],name)
for stamp in (1_080_000, 999_999):
    changed = dict(rows[2],metrics=rows[2]['metrics'] | {'core_active_tasks':stamp})
    reject([*rows[:2],changed,*rows[3:]],'core_active_tasks')
reject([*rows[:3],row(120,60) | {'metrics':{}},*rows[4:]],'blocking_queued_jobs')
reject([*rows[:2],dict(rows[2],generated=1_040_000),*rows[3:]],'publication')
`)
})

test("monitoring uses retained source timestamps and reports generation drops independently of gauge coverage", () => {
  python(`
publish = module['monitoring_publication']
check = module['check_gauges']
def sample(name, stamp):
    return dict(metric=name, samples=1, mean=0, lastObservedAtMs=stamp)
def read(rows, previous=None, **changes):
    history = dict(availability='fresh', runtimeGeneration=7, windowStartMs=100_000,
                   generatedAtMs=290_000, droppedSamples=0, rows=rows) | changes
    return publish(dict(live=dict(observedAtMs=300_000), historical=history), 300, previous)
before = read([])
assert before['dropped_delta'] is None
rows = [sample(k,225_000) for k in module['GAUGES']]
name = 'event_subscribers'
current = read([*rows, sample(name,180_000), dict(metric='tui_render')],before,droppedSamples=6806)
assert current['dropped_delta'] == current['dropped'] == 6806
assert current['metrics'][name] == 225_000
check(current)
assert read(rows,current,droppedSamples=6806)['dropped_delta'] == 0
others = [r for r in rows if r['metric'] != name]
for bad in [None, -1, 99_999, 224_999, 290_001, float('nan'), float('inf')]:
    try: check(read([*others,sample(name,bad)]))
    except ValueError as error: assert 'UNVERIFIED' in str(error)
    else: raise AssertionError('accepted invalid or stale source time')
for bad in [dict(metric=name,samples=1,mean=0), dict(sample(name,280_000),samples=0),
            dict(sample(name,280_000),mean=None)]:
    try: check(read([*others,bad],current,droppedSamples=7000))
    except ValueError as error: assert 'UNVERIFIED' in str(error)
    else: raise AssertionError('accepted missing gauge data despite drops')
for changes in [dict(droppedSamples=None),dict(droppedSamples=6805),dict(runtimeGeneration=8,droppedSamples=7000),
                dict(availability='stale',droppedSamples=7000),dict(generatedAtMs=300_001,droppedSamples=7000)]:
    try: read(rows,current,**changes)
    except ValueError as error: assert 'UNVERIFIED' in str(error)
    else: raise AssertionError('accepted inconsistent publication')
`)
})

test("admission uses actual interval activity and platform swap counters", () => {
  python(`
gate = module.get('contention')
assert gate, 'no competing workload gate'
def assess(host=20, owned=0, services=None, jobs=(), swap=False, streak=0, admission=False):
    return gate(host, owned, 10, services or {}, jobs, swap, streak, admission)
assert assess(services={'bun':0.3}, admission=True) == (False, 0)
assert assess(host=20.01, admission=True)[0]
assert assess(host=80, owned=560, streak=2) == (False, 0)
assert assess(host=26, streak=1) == (False, 2)
assert assess(host=26, streak=2)[0]
for busy in [dict(jobs=['rustc']),dict(services={'bun':5}),dict(services={'node':4,'workerd':4,'bun':2}),dict(swap=True)]:
    assert assess(**busy)[0]
parse = module['darwin_swap']
text = 'Mach Virtual Memory Statistics: (page size of 16384 bytes)\\nPageins: 127.\\nPageouts: 41.\\nSwapins: 2.\\nSwapouts: 3.'
assert parse(text,16384) == (32768,49152)
for broken in [text.replace('Swapins','Other'),text+'\\nSwapouts: 4.',text.replace('16384','4096')]:
    try: parse(broken,16384)
    except ValueError: pass
    else: raise AssertionError('accepted bad swap data')
`)
})

test("mixed samples must cover the same generation and satisfy independent latency budgets", () => {
  python(`
summarize = module.get('latencies')
assert summarize, 'missing workload latency gates'
for name, limit in [('read',(10,25)),('fresh',(100,500)),('ack',(50,None)),('local',(1000,None)),('remote_read',(3000,5000)),('remote_live',(3000,5000))]:
    p95,p99 = limit
    good = [p95]*95 + [p99 or p95]*4 + [9999]
    summary = summarize(name,good,100)
    assert summary['p95'] == p95 and summary['max'] == 9999 and summary['n'] == 100
    for bad in [good[:-1],[float('nan')]+good[1:],[p95+1]*100]+([[p95]*98+[p99+1]*2] if p99 else []):
        try: summarize(name,bad,100)
        except (AssertionError,ValueError): pass
        else: raise AssertionError('accepted bad '+name)
check = module['check_mixed']
rows = [dict.fromkeys(module['LOADS'],1) | dict(pid=42, start=i, end=i+1, epoch='abc',round=i) for i in range(2)]
check(rows,42,2,'abc')
for change in [dict(epoch='def'),dict(round=0),dict(start=0.95),dict(start=1.05)]:
    try: check([rows[0], rows[1] | change],42,2,'abc')
    except (AssertionError,ValueError): pass
    else: raise AssertionError('accepted changed epoch, overlap, gap or replay')
`)
})
