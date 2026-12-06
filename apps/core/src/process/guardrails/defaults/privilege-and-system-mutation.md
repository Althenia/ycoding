---
id: privilege-and-system-mutation
enabled: true
decision: ask
actions:
  - shell
resources:
  - "sudo *"
  - "* sudo *"
  - "doas *"
  - "* doas *"
  - "pkexec *"
  - "* pkexec *"
  - "su *"
  - "* su *"
  - "chmod -R 777*"
  - "* chmod -R 777*"
  - "chmod 777*"
  - "* chmod 777*"
  - "chown -R *"
  - "* chown -R *"
  - "dd if=*of=/dev/*"
  - "* dd if=*of=/dev/*"
  - "mkfs*"
  - "* mkfs*"
  - "fdisk *"
  - "* fdisk *"
  - "diskutil erase*"
  - "* diskutil erase*"
  - "shutdown *"
  - "* shutdown *"
  - "reboot*"
  - "* reboot*"
  - "kill -9 -1*"
  - "* kill -9 -1*"
  - "killall *"
  - "* killall *"
reason: Privileged or system-level mutation
priority: 0
---
YCoding created this default rule. Patterns match the shell command text, not a shell interpreter.
Set `enabled: false` to turn it off; a deleted default file is recreated on the next start.
