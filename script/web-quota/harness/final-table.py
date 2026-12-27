import json, pathlib, sys

out = pathlib.Path(sys.argv[1])
runs = {path.parent.name: json.loads(path.read_text()) for path in sorted(out.glob('*/windows.json'))}
required = {'before-a': ['nobrowser','idle','background'], 'before-s': ['streaming','streamingbackground'], 'before-c': ['active'], 'before-drops': ['drops'], 'before-delay': ['delay']}
required.update({k.replace('before-', 'after-'): v for k,v in required.items()})
required.update({'after-cutshort': ['cut'], 'after-break': ['break'], 'after-midcut': ['midcut'], 'after-isolation': ['isolation']})
problems = []
for name, expected in required.items():
    actual = [w['step'] for w in runs.get(name, [])]
    if expected != actual:
        problems.append(f'{name} expected {expected}; saw {actual}')
print((out / 'sources').read_text())
print('The 600-second counters exclude setup and post-stream recovery; recovery evidence below includes observation after those windows. Browser counts are from the primary page. HTTP/alarm invocations and inbound application messages at 20:1 give the DO request equivalents, not an invoice. Outgoing messages are free. Local emulation does not measure production GB-s.')
print('\n| State | Run | s | Browser HTTP / WS out / in | Worker | DO HTTP / alarms | WS in page + computer | WS out to page + computer | DO request equivalents | D1 statements / reads / writes | Object reads / writes | Socket closes |')
print('| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |')
paired = {}
for state in ['nobrowser', 'idle', 'background', 'active', 'streaming', 'streamingbackground', 'drops', 'cut', 'break', 'midcut', 'delay', 'isolation']:
    for name, windows in sorted(runs.items(), key=lambda item: item[0].startswith('after')):
        for w in (w for w in windows if w['step'] == state):
            if state in ['nobrowser','idle','background','active','streaming','streamingbackground','drops']:
                paired.setdefault(state, {})[name.split('-')[0]] = w['billed']
                if w['seconds'] != 600:
                    problems.append(f'{name} {state}: observed {w["seconds"]} s instead of 600')
            if w.get('d1RowsRead') is None or w.get('d1RowsWritten') is None:
                problems.append(f'{name} {state}: D1 row counts missing')
            if w.get('relaySent') != w.get('toPage', 0) + w.get('toComputer', 0):
                problems.append(f'{name} {state}: outgoing not attributed')
            if w['clientMessages'] + w['agentMessages'] != round((w['billed'] - w['fetches'] - w['alarms']) * 20):
                problems.append(f'{name} {state}: incoming not attributed')
            print(f"| {state} | {name} | {w['seconds']:.2f} | {w['pageHttp']} / {w['pageSent']:,} / {w['pageReceived']:,} | {w['worker']:,} | {w['fetches']} / {w['alarms']} | {w['clientMessages']:,} + {w['agentMessages']:,} | {w.get('toPage')} + {w.get('toComputer')} | {w['billed']:,.2f} | {w.get('d1Results')} / {w.get('d1RowsRead')} / {w.get('d1RowsWritten')} | {w['rowsRead']} / {w['rowsWritten']} | {w['closes']} |")
for state, costs in paired.items():
    if 'after' in costs and 'before' in costs and costs['after'] >= costs['before']:
        problems.append(f'{state}: not reduced: {costs["before"]} to {costs["after"]}')
for name, windows in runs.items():
    for w in windows:
        if w['step'] == 'drops':
            print(f"\n{name}: {w['gate']}, {len(w['drops'])} drops, first new word over 5 s: {w['over5s']}, complete through newest over 5 s or not observed: {w.get('completeOver5s')}, final {w['final']} of {w['expected']}")
            print('| Drop | At second | Closed / reopened | Socket error | Seconds to new words | Seconds from return | Words missing then | Seconds to all in order |')
            print('| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |')
            for d in w['drops']:
                print(f"| {d['drop']} | {d['atSecond']:.2f} | {d.get('closed')} / {d.get('reopened')} | {d.get('socketError', 'not recorded')} | {d['secondsFromDrop']} | {d['secondsFromReturn']} | {d['missingThen']} | {d.get('completeSeconds')} |")
            if name.startswith('after') and (w['gate'] != 'pass' or w['expected'] != 18000 or len(w['drops']) != 19):
                problems.append('Final drops or text did not pass')
        if w['step'] == 'isolation':
            data = {k:v for k,v in w.items() if k.startswith(('other','secondAccount','relayTo','relayMarked'))}
            print(f'\n{name} two synthetic accounts: {json.dumps(data)}')
            if not (w['secondAccountIdentified'] and w['otherPageSawItsOwn'] and w['otherPageReceivedFrames'] and w['relayMarkedFramesToOthers'] and w['relayToSecondPage']['frames'] and w['relayToSecondComputer']['frames']) or any([w['otherPageFramesWithFirstAccount'],w['otherPageTextWithFirstAccount'],w['otherDeviceListHasFirst'],w['otherComputerSessions'],w['relayToSecondPage']['ofTheFirstAccount'],w['relayToSecondComputer']['ofTheFirstAccount'],w['relayMarkedFramesUnattributed']]):
                problems.append('Isolation evidence incomplete or data crossed accounts')
        if name.startswith('after'):
            if w['step'] == 'active' and (w['sends'] != 10 or len(w['deliveries']) != 10 or not all(d and d['exact'] for d in w['deliveries']) or w['missed']):
                problems.append('Final active use: fewer than 10 exact on-time replies')
            if w['step'].startswith('streaming') and not w.get('streamFinal', {}).get('exact'):
                problems.append(f"Final {w['step']} reply not exact")
            if w['step'] == 'midcut' and (any(not s.get('secondsToAll') or s['secondsToAll'] > 5 for s in (w['afterReload'],w['secondWindow'],w['afterComputerReturn'])) or w['atEnd']['shown'] != 1800 or w['atEnd']['holes'] or w['atEnd']['repeated'] or not w['atEnd']['ordered']):
                problems.append('Return mid-reply missed the 5 s or final text requirement')
            if w['step'] == 'delay' and any(w[k]['missed'] for k in ('firstWord','clickWhileQuiet','clickWhileStreaming')):
                problems.append('One or more delay samples missing')
        for key in ('samples','breaks','afterReload','secondWindow','afterComputerReturn','atEnd','firstWord','clickWhileQuiet','clickWhileStreaming','sends','switches','replyMs','missed','deliveries','lastDeltaShown','onBoundary','streamFinal'):
            if key in w:
                print(f"\n{name} {w['step']} {key}: {json.dumps(w[key])}")
if problems:
    print('\nOpen checks:\n' + '\n'.join('- ' + issue for issue in problems))
    sys.exit(1)
