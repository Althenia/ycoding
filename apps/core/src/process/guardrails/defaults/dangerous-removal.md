---
id: dangerous-removal
enabled: true
decision: ask
actions:
  - shell
resources:
  - "rm -rf $*"
  - "* rm -rf $*"
  - "rm -fr $*"
  - "* rm -fr $*"
  - "rm -rf /*"
  - "* rm -rf /*"
  - "rm -fr /*"
  - "* rm -fr /*"
  - "rm -rf ~/*"
  - "* rm -rf ~/*"
  - "rm -fr ~/*"
  - "* rm -fr ~/*"
  - "rm -rf ..*"
  - "* rm -rf ..*"
  - "rm -fr ..*"
  - "* rm -fr ..*"
  - "rm -r -f *"
  - "* rm -r -f *"
  - "rm --recursive --force*"
  - "* rm --recursive --force*"
  - "find *-delete*"
  - "* find *-delete*"
  - "find *-exec rm*"
  - "* find *-exec rm*"
  - "xargs*rm*"
  - "* xargs*rm*"
reason: Broad or variable recursive deletion
priority: 0
---
YCoding created this default rule. Patterns match the shell command text, not a shell interpreter.
Set `enabled: false` to turn it off; a deleted default file is recreated on the next start.
