---
id: inline-script-execution
enabled: true
decision: ask
actions:
  - shell
resources:
  - "eval *"
  - "* eval *"
  - "sh -c *"
  - "* sh -c *"
  - "bash -c *"
  - "* bash -c *"
  - "zsh -c *"
  - "* zsh -c *"
  - "dash -c *"
  - "* dash -c *"
  - "ksh -c *"
  - "* ksh -c *"
  - "python -c *"
  - "* python -c *"
  - "python3 -c *"
  - "* python3 -c *"
  - "node -e *"
  - "* node -e *"
  - "perl -e *"
  - "* perl -e *"
  - "ruby -e *"
  - "* ruby -e *"
  - "*| sh"
  - "*| sh *"
  - "*| bash"
  - "*| bash *"
  - "*| zsh"
  - "*| zsh *"
reason: Inline or dynamic script execution
priority: 0
---
YCoding created this default rule. Patterns match the shell command text, not a shell interpreter.
Set `enabled: false` to turn it off; a deleted default file is recreated on the next start.
