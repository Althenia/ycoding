---
id: shell-substitution-and-redirection
enabled: true
decision: ask
actions:
  - shell
resources:
  - "*<(*"
  - "* >(*"
  - "*/dev/tcp/*"
  - "*/dev/udp/*"
  - "* &"
  - "* & *"
reason: Process substitution, network device redirection, or background execution
priority: 0
---
YCoding created this default rule. Patterns match the shell command text, not a shell interpreter.
Set `enabled: false` to turn it off; a deleted default file is recreated on the next start.
