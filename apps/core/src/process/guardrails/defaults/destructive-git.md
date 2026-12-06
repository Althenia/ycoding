---
id: destructive-git
enabled: true
decision: ask
actions:
  - shell
resources:
  - "git reset --hard*"
  - "* git reset --hard*"
  - "git clean -f*"
  - "* git clean -f*"
  - "git clean -df*"
  - "* git clean -df*"
  - "git clean -xf*"
  - "* git clean -xf*"
  - "git clean -xdf*"
  - "* git clean -xdf*"
  - "git clean -dxf*"
  - "* git clean -dxf*"
  - "git checkout -- .*"
  - "* git checkout -- .*"
  - "git restore --worktree*"
  - "* git restore --worktree*"
  - "git restore *--worktree*"
  - "* git restore *--worktree*"
  - "git branch -D*"
  - "* git branch -D*"
reason: Destructive Git operation
priority: 0
---
YCoding created this default rule. Patterns match the shell command text, not a shell interpreter:
aliases, scripts, `git -C <dir>` forms and other spellings are not recognized.
Set `enabled: false` to turn it off; a deleted default file is recreated on the next start.
