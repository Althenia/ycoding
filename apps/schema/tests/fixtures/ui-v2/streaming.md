A gear pair trades speed for torque — here are the parts. ✓
```ycoding-ui
{"v":2,"op":"create","id":"gearbox","kind":"assembly","title":"Gear pair","fallback":"Two meshing gears.","scene":{"units":"mm","parts":[{"id":"drive","label":"Drive gear","shape":{"type":"cylinder","radius":20,"height":5}},{"id":"driven","label":"Driven gear","shape":{"type":"cylinder","radius":40,"height":5},"position":[60,0,0],"explode":[20,0,0]}]},"views":[{"id":"model","type":"scene"}]}
```
The driven gear has twice the teeth, so it turns at half speed.
```ycoding-ui
{"v":2,"op":"create","id":"ratio","kind":"simulator","title":"Output speed","fallback":"Output speed is input speed × 20 / 40.","inputs":[{"id":"rpm","type":"slider","label":"Input speed","min":0,"max":3000,"step":10,"default":1200,"unit":"rpm"}],"nodes":[{"id":"out","label":"Output speed","unit":"rpm","round":0,"expr":{"op":"div","args":[{"op":"mul","args":[{"ref":"rpm"},20]},40]}}],"views":[{"id":"out-view","type":"values","items":["out"]}]}
{"v":2,"op":"patch","id":"ratio","base":1,"title":"Output speed (half)","views":[{"id":"story","type":"text","template":"{rpm} in gives {out} out."}]}
```
In short: double the teeth, half the speed.
```ycoding-ui
{"v":2,"op":"finalize","id":"ratio","base":2}
```
日本語 conclusion.