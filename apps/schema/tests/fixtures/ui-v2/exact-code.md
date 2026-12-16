```rust
fn main() {
    println!("hi");
}
```
Example of the view format:
````md
```ycoding-ui
{"v":2,"op":"create","id":"paint","kind":"tool","title":"Paint for one room","fallback":"A 4 × 2.5 m wall needs 10 m² per coat; two coats at 10 m²/L need 2.00 L, one 2.5 L can.","inputs":[{"id":"width","type":"slider","label":"Wall width","min":0.5,"max":20,"step":0.1,"default":4,"unit":"m"},{"id":"height","type":"slider","label":"Wall height","min":1,"max":5,"step":0.1,"default":2.5,"unit":"m"},{"id":"coats","type":"segmented","label":"Coats","options":[{"value":1,"label":"One"},{"value":2,"label":"Two"},{"value":3,"label":"Three"}],"default":2},{"id":"ceiling","type":"toggle","label":"Include a 12 m² ceiling","default":false},{"id":"coverage","type":"slider","label":"Coverage","min":5,"max":15,"step":0.5,"default":10,"unit":"m²/L"}],"nodes":[{"id":"area","label":"Area","unit":"m²","round":1,"expr":{"op":"add","args":[{"op":"mul","args":[{"ref":"width"},{"ref":"height"}]},{"op":"if","args":[{"ref":"ceiling"},12,0]}]}},{"id":"litres","label":"Paint","unit":"L","round":2,"expr":{"op":"div","args":[{"op":"mul","args":[{"ref":"area"},{"ref":"coats"}]},{"ref":"coverage"}]}},{"id":"cans","label":"2.5 L cans","round":0,"expr":{"op":"ceil","args":[{"op":"div","args":[{"ref":"litres"},2.5]}]}}],"views":[{"id":"result","type":"values","items":["cans","litres","area"]},{"id":"plan","type":"steps","steps":[{"id":"measure","title":"Measure","text":"Width × height for each wall."},{"id":"buy","title":"Buy","text":"Round up to whole cans."}]},{"id":"brands","type":"table","columns":["Finish","Coverage"],"rows":[["Matt","10 m²/L"],["Silk","12 m²/L"],["Primer",""]]}]}
```
````
