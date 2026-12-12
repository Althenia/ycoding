---
id: force-push
enabled: true
decision: ask
actions:
  - shell
resources:
  - "git push --force*"
  - "* git push --force*"
  - "git push -f*"
  - "* git push -f*"
  - "git push*--force*"
  - "* git push*--force*"
  - "git push* -f*"
  - "* git push* -f*"
reason: Force push
priority: 0
---
YCoding created this default rule. Patterns match the shell command text, not a shell interpreter;
`--force-with-lease` matches too, and a `+refspec` push is not recognized.
Set `enabled: false` to turn it off; a deleted default file is recreated on the next start.
