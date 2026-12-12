---
id: remote-code-and-exfiltration
enabled: true
decision: ask
actions:
  - shell
resources:
  - "curl *| *sh*"
  - "* curl *| *sh*"
  - "curl *| *bash*"
  - "* curl *| *bash*"
  - "curl *| *python*"
  - "* curl *| *python*"
  - "wget *| *sh*"
  - "* wget *| *sh*"
  - "wget *| *bash*"
  - "* wget *| *bash*"
  - "curl *-d @*"
  - "* curl *-d @*"
  - "curl *--data*@*"
  - "* curl *--data*@*"
  - "curl *-F *@*"
  - "* curl *-F *@*"
  - "curl *-T *"
  - "* curl *-T *"
  - "scp *"
  - "* scp *"
  - "rsync *:*"
  - "* rsync *:*"
  - "nc *"
  - "* nc *"
  - "ncat *"
  - "* ncat *"
reason: Remote script execution or outbound data transfer
priority: 0
---
YCoding created this default rule. Patterns match the shell command text, not a shell interpreter.
Set `enabled: false` to turn it off; a deleted default file is recreated on the next start.
