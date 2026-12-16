Checks:
```ycoding-ui
{not json
{"v":2,"op":"create","id":"calc","kind":"tool","title":"Calc","fallback":"Doubles a number.","inputs":[{"id":"x","type":"slider","label":"X","min":0,"max":10,"step":1,"default":2}],"nodes":[{"id":"y","label":"Y","expr":{"op":"mul","args":[{"ref":"x"},2]}}],"views":[{"id":"v","type":"values","items":["y"]}]}
{"v":2,"op":"create","id":"calc","kind":"tool","title":"Calc","fallback":"Doubles a number.","inputs":[{"id":"x","type":"slider","label":"X","min":0,"max":10,"step":1,"default":2}],"nodes":[{"id":"y","label":"Y","expr":{"op":"mul","args":[{"ref":"x"},2]}}],"views":[{"id":"v","type":"values","items":["y"]}]}
{"v":2,"op":"patch","id":"calc","base":7,"title":"Late"}
{"v":2,"op":"patch","id":"ghost","base":1,"title":"Nope"}
{"v":2,"op":"launch","id":"calc"}
{"v":3,"op":"create","id":"future"}
{"v":2,"op":"create","id":"loop","kind":"tool","title":"Calc","fallback":"Doubles a number.","inputs":[{"id":"x","type":"slider","label":"X","min":0,"max":10,"step":1,"default":2}],"nodes":[{"id":"a","label":"A","expr":{"ref":"b"}},{"id":"b","label":"B","expr":{"op":"add","args":[{"ref":"a"},1]}}],"views":[]}
{"v":2,"op":"create","id":"units","kind":"tool","title":"Calc","fallback":"Doubles a number.","inputs":[{"id":"d","type":"slider","label":"D","min":0,"max":1,"step":0.1,"default":0,"unit":"m"},{"id":"t","type":"slider","label":"T","min":0,"max":1,"step":0.1,"default":0,"unit":"s"}],"nodes":[{"id":"bad","label":"Bad","expr":{"op":"add","args":[{"ref":"d"},{"ref":"t"}]}}],"views":[]}
{"v":2,"op":"create","id":"typed","kind":"tool","title":"Calc","fallback":"Doubles a number.","inputs":[{"id":"x","type":"slider","label":"X","min":0,"max":10,"step":1,"default":2}],"nodes":[{"id":"y","label":"Y","expr":{"op":"add","args":[{"ref":"x"},true]}}],"views":[]}
{"v":2,"op":"create","id":"missing","kind":"tool","title":"Calc","fallback":"Doubles a number.","inputs":[{"id":"x","type":"slider","label":"X","min":0,"max":10,"step":1,"default":2}],"nodes":[{"id":"y","label":"Y","expr":{"ref":"nowhere"}}],"views":[]}
{"v":2,"op":"create","id":"big","kind":"tool","title":"Calc","fallback":"Doubles a number.","inputs":[{"id":"i0","type":"toggle","label":"I","default":true},{"id":"i1","type":"toggle","label":"I","default":true},{"id":"i2","type":"toggle","label":"I","default":true},{"id":"i3","type":"toggle","label":"I","default":true},{"id":"i4","type":"toggle","label":"I","default":true},{"id":"i5","type":"toggle","label":"I","default":true},{"id":"i6","type":"toggle","label":"I","default":true},{"id":"i7","type":"toggle","label":"I","default":true},{"id":"i8","type":"toggle","label":"I","default":true},{"id":"i9","type":"toggle","label":"I","default":true},{"id":"i10","type":"toggle","label":"I","default":true},{"id":"i11","type":"toggle","label":"I","default":true},{"id":"i12","type":"toggle","label":"I","default":true},{"id":"i13","type":"toggle","label":"I","default":true},{"id":"i14","type":"toggle","label":"I","default":true},{"id":"i15","type":"toggle","label":"I","default":true},{"id":"i16","type":"toggle","label":"I","default":true},{"id":"i17","type":"toggle","label":"I","default":true},{"id":"i18","type":"toggle","label":"I","default":true},{"id":"i19","type":"toggle","label":"I","default":true},{"id":"i20","type":"toggle","label":"I","default":true},{"id":"i21","type":"toggle","label":"I","default":true},{"id":"i22","type":"toggle","label":"I","default":true},{"id":"i23","type":"toggle","label":"I","default":true},{"id":"i24","type":"toggle","label":"I","default":true}],"nodes":[],"views":[]}
{"v":2,"op":"create","id":"script","kind":"tool","title":"Calc","fallback":"Doubles a number.","inputs":[{"id":"x","type":"slider","label":"X","min":0,"max":10,"step":1,"default":2}],"nodes":[{"id":"y","label":"Y","expr":{"op":"mul","args":[{"ref":"x"},2]}}],"views":[{"id":"v","type":"values","items":["y"]}],"script":"alert(1)"}
{"v":2,"op":"create","id":"url","kind":"tool","title":"Calc","fallback":"Doubles a number.","inputs":[{"id":"x","type":"slider","label":"X","min":0,"max":10,"step":1,"default":2}],"nodes":[{"id":"y","label":"Y","expr":{"op":"mul","args":[{"ref":"x"},2]}}],"views":[{"id":"v","type":"values","items":["y"]}],"scene":{"parts":[{"id":"p","label":"P","shape":{"type":"mesh","artifact":"https://x/y.glb"}}]}}
{"v":2,"op":"create","id":"self","kind":"tool","title":"Calc","fallback":"Doubles a number.","inputs":[{"id":"x","type":"slider","label":"X","min":0,"max":10,"step":1,"default":2}],"nodes":[{"id":"y","label":"Y","expr":{"op":"mul","args":[{"ref":"x"},2]}}],"views":[{"id":"v","type":"values","items":["y"]}],"source":"evidence"}
{"v":2,"op":"patch","id":"calc","base":1,"nodes":[{"id":"y","label":"Y","expr":{"op":"div","args":[{"ref":"x"},{"ref":"zz"}]}}]}
{"v":2,"op":"patch","id":"calc","base":1,"nodes":[{"id":"z","label":"Z","expr":{"op":"sub","args":[{"ref":"y"},1]}}],"views":[{"id":"v","type":"values","items":["y","z"]}]}
{"v":2,"op":"finalize","id":"calc","base":2}
{"v":2,"op":"patch","id":"calc","base":2,"title":"After final"}
{"v":2,"op":"invalidate","id":"calc","base":2,"reason":"The source data was revoked."}
{"v":2,"op":"finalize","id":"calc","base":2}
{"v":1,"id":"old","kind":"code","title":"Legacy","text":"still readable"}
```
```ycoding-ui
```
Prose survives.
```ycoding-ui
{"v":2,"op":"create","id":"cut