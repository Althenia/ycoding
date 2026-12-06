---
id: dangerous-sed
enabled: true
decision: ask
actions:
  - shell
resources:
  - "sed -i*"
  - "sed * -i*"
  - "* sed -i*"
  - "* sed * -i*"
reason: In-place sed file mutation
priority: 0
---
YCoding created this default rule. Patterns match the shell command text, not a shell interpreter.
Set `enabled: false` to turn it off; a deleted default file is recreated on the next start.
