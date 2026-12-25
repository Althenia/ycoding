#!/bin/sh
set -eu

listeners() {
  /usr/sbin/lsof -nP -iTCP:18180,18190,18081-18084 -sTCP:LISTEN -F p | sed -n 's/^p//p'
}
for pid in $(listeners); do
  kill "$pid" || :
done
sleep 1
test -z "$(listeners)"
