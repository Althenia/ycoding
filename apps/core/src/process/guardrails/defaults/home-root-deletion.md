---
id: home-root-deletion
enabled: true
decision: deny
actions:
  - shell
resources:
  - "rm -rf / *"
  - "* rm -rf / *"
  - "rm -fr / *"
  - "* rm -fr / *"
  - "rm -rf ~ *"
  - "* rm -rf ~ *"
  - "rm -fr ~ *"
  - "* rm -fr ~ *"
  - "rm -rf ~/ *"
  - "* rm -rf ~/ *"
  - "rm -fr ~/ *"
  - "* rm -fr ~/ *"
  - "rm -rf $HOME *"
  - "* rm -rf $HOME *"
  - "rm -fr $HOME *"
  - "* rm -fr $HOME *"
  - "rm -rf $HOME/ *"
  - "* rm -rf $HOME/ *"
  - "rm -fr $HOME/ *"
  - "* rm -fr $HOME/ *"
reason: Recursive deletion of the filesystem root or the home directory
priority: 0
---
YCoding created this default rule. Each pattern matches its exact target followed by the end of the
command or a space, so deleting a path inside the home directory does not match. Patterns match the
shell command text, not a shell interpreter: other flag spellings, quoting, globs such as `/*`,
variables other than `$HOME`, and scripts are not recognized.
Set `enabled: false` to turn it off; a deleted default file is recreated on the next start.
